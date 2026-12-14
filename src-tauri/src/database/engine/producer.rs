//! Encode workbooks concurrently, but feed one COPY stream in source order.
use super::{CopyBatch, CopyFormat, CopyProducerResult};
use crate::{
    merge::stream_planned_cells,
    model::{MergeOptions, OutputPlan, SourceKind, SourceTable},
    pg_import::transform::{
        copy_binary_encoder::{
            encode_binary_cells_row, encode_binary_header, encode_binary_trailer,
        },
        copy_encoder::encode_copy_cells_row_into,
    },
    scan::{is_xlsx_path, ScannedRows},
};
use anyhow::{anyhow, Result};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::sync_channel,
    },
    thread,
};
use tokio::sync::mpsc::Sender;

const BATCH_BYTES: usize = 2 * 1024 * 1024;
const MAX_READERS: usize = 4;

pub(super) struct Encoder<'a> {
    pub options: &'a MergeOptions,
    pub plan: &'a OutputPlan,
    pub format: CopyFormat,
    pub empty_as_null: bool,
    pub cancel: &'a AtomicBool,
}

// Rows here are local to one batch. Only the ordered consumer computes cumulative progress.
struct Chunk {
    data: Vec<u8>,
    rows: u64,
}

impl Encoder<'_> {
    pub(super) fn produce(
        &self,
        tables: &[SourceTable],
        sender: Sender<CopyBatch>,
    ) -> Result<CopyProducerResult> {
        let enabled: Vec<_> = tables.iter().filter(|t| t.enabled).collect();
        let mut rows = 0;
        let mut bytes = 0;
        let mut batches = 0;
        let mut send = |chunk: Chunk| {
            rows += chunk.rows;
            bytes += chunk.data.len() as u64;
            batches += 1;
            sender
                .blocking_send(CopyBatch {
                    payload: chunk.data.into(),
                    rows,
                })
                .map_err(|_| anyhow!("数据库写入端已停止"))
        };
        let readers = thread::available_parallelism()
            .map_or(1, usize::from)
            .min(MAX_READERS);
        // Keep a single exact dedup index. Range-based legacy readers can materialize
        // a whole sheet, so never open several of them at once.
        let parallel = readers > 1
            && !self.options.deduplicate
            && enabled.len() > 1
            // Replaying compressed rows is much faster than reparsing XML. Let the
            // bounded COPY channel pace a fully cached import without re-compressing it.
            && enabled.iter().any(|t| ScannedRows::get(t).is_none())
            && enabled
                .iter()
                .all(|t| matches!(t.kind, SourceKind::Workbook) && is_xlsx_path(&t.path));
        let groups = if parallel {
            group_workbooks(&enabled)
        } else {
            vec![enabled]
        };
        let merged_rows = if groups.len() == 1 {
            self.encode(&groups[0], true, true, &mut send)?
        } else {
            self.parallel(&groups, readers.min(groups.len()), &mut send)?
        };
        Ok(CopyProducerResult {
            merged_rows,
            bytes,
            batches,
        })
    }

    fn encode(
        &self,
        tables: &[&SourceTable],
        first: bool,
        last: bool,
        mut send: impl FnMut(Chunk) -> Result<()>,
    ) -> Result<Option<u64>> {
        let mut buffer = Vec::with_capacity(BATCH_BYTES + 64 * 1024);
        let mut buffered_rows = 0;
        if first && self.format == CopyFormat::Binary {
            encode_binary_header(&mut buffer);
        }
        let count = stream_planned_cells(
            tables,
            self.options,
            self.plan,
            &|_, _, _| {},
            self.cancel,
            |row| {
                match self.format {
                    CopyFormat::Binary => {
                        encode_binary_cells_row(row, self.empty_as_null, &mut buffer)
                            .map_err(|e| anyhow!(e.to_string()))?
                    }
                    CopyFormat::Text => {
                        encode_copy_cells_row_into(row, self.empty_as_null, &mut buffer)
                    }
                }
                buffered_rows += 1;
                if buffer.len() >= BATCH_BYTES {
                    send(Chunk {
                        data: std::mem::replace(
                            &mut buffer,
                            Vec::with_capacity(BATCH_BYTES + 64 * 1024),
                        ),
                        rows: std::mem::take(&mut buffered_rows),
                    })?;
                }
                Ok(())
            },
        )?;
        if count.is_some() {
            if last && self.format == CopyFormat::Binary {
                encode_binary_trailer(&mut buffer);
            }
            if !buffer.is_empty() {
                send(Chunk {
                    data: buffer,
                    rows: buffered_rows,
                })?;
            }
        }
        Ok(count)
    }

    fn parallel(
        &self,
        groups: &[Vec<&SourceTable>],
        readers: usize,
        mut send: impl FnMut(Chunk) -> Result<()>,
    ) -> Result<Option<u64>> {
        let current = AtomicUsize::new(0);
        let current = &current;
        // A rendezvous per reader keeps its next workbook blocked until the
        // previous End is received. Dropping the receivers unblocks all sends.
        thread::scope(|scope| {
            let mut lanes = Vec::new();
            for lane in 0..readers {
                let (tx, rx) = sync_channel(0);
                lanes.push(rx);
                thread::Builder::new().spawn_scoped(scope, move || {
                    for index in (lane..groups.len()).step_by(readers) {
                        let mut pending =
                            Lookahead::new(crate::file_cache::buffer_budget(10, 256) / readers);
                        let mut forward = |chunk| {
                            tx.send(Ok(Part::Data(chunk)))
                                .map_err(|_| anyhow!("COPY 接收端已停止"))
                        };
                        let result = self
                            .encode(
                                &groups[index],
                                index == 0,
                                index + 1 == groups.len(),
                                |chunk| {
                                    if chunk.data.len() >= BATCH_BYTES
                                        && index != current.load(Ordering::Relaxed)
                                        && pending.push(&chunk)
                                    {
                                        return Ok(());
                                    }
                                    pending.drain(&mut forward)?;
                                    forward(chunk)
                                },
                            )
                            .and_then(|count| {
                                pending.drain(&mut forward)?;
                                Ok(Part::End(count))
                            });
                        let stop = result.is_err();
                        if tx.send(result).is_err() || stop {
                            break;
                        }
                    }
                })?;
            }
            let mut total = 0;
            for index in 0..groups.len() {
                current.store(index, Ordering::Relaxed);
                loop {
                    if self.cancel.load(Ordering::Relaxed) {
                        return Ok(None);
                    }
                    match lanes[index % readers].recv()?? {
                        Part::Data(chunk) => send(chunk)?,
                        Part::End(Some(count)) => {
                            total += count;
                            break;
                        }
                        Part::End(None) => return Ok(None),
                    }
                }
            }
            Ok(Some(total))
        })
    }
}

enum Part {
    Data(Chunk),
    End(Option<u64>),
}

// Match merge_appended: sheets of the same file stay together, at its first occurrence.
fn group_workbooks<'a>(tables: &[&'a SourceTable]) -> Vec<Vec<&'a SourceTable>> {
    let mut positions = HashMap::new();
    let mut groups = Vec::<Vec<_>>::new();
    for table in tables {
        let index = *positions.entry(&table.path).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[index].push(*table);
    }
    groups
}

// Only later workbooks queue compressed COPY data. On reaching the memory
// limit, the synchronous send waits for its turn instead of spilling to disk.
struct Lookahead {
    chunks: Vec<(Box<[u8]>, u64)>,
    bytes: usize,
    limit: usize,
}

impl Lookahead {
    fn new(limit: usize) -> Self {
        Self {
            chunks: Vec::new(),
            bytes: 0,
            limit,
        }
    }

    fn push(&mut self, chunk: &Chunk) -> bool {
        if self.bytes >= self.limit || chunk.data.len() > BATCH_BYTES * 2 {
            return false;
        }
        let data = lz4_flex::compress_prepend_size(&chunk.data).into_boxed_slice();
        if data.len() > self.limit - self.bytes {
            return false;
        }
        self.bytes += data.len();
        self.chunks.push((data, chunk.rows));
        true
    }

    fn drain(&mut self, send: &mut impl FnMut(Chunk) -> Result<()>) -> Result<()> {
        for (compressed, rows) in self.chunks.drain(..) {
            let data = lz4_flex::decompress_size_prepended(&compressed)?;
            send(Chunk { data, rows })?;
        }
        self.bytes = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::build_output_plan, scan::scan_file};
    use rust_xlsxwriter::Workbook;

    #[test]
    fn bounded_lookahead_replays_complete_chunks_once() {
        let mut disabled = Lookahead::new(0);
        assert!(!disabled.push(&Chunk {
            data: vec![1],
            rows: 1
        }));
        assert!(disabled.chunks.is_empty());
        let mut pending = Lookahead::new(64);
        for rows in [2, 3] {
            assert!(pending.push(&Chunk {
                data: vec![rows as u8; 5],
                rows
            }));
        }
        pending.limit = pending.bytes + 1;
        assert!(!pending.push(&Chunk {
            data: vec![4; 2],
            rows: 4
        }));
        let mut seen = Vec::new();
        for _ in 0..2 {
            pending
                .drain(&mut |chunk| {
                    seen.push((chunk.rows, chunk.data));
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(seen, [(2, vec![2; 5]), (3, vec![3; 5])]);
        assert!(pending.chunks.is_empty());
        assert_eq!(pending.bytes, 0);
    }

    #[test]
    fn parallel_copy_matches_serial_across_workbook_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let mut tables = Vec::new();
        for i in 0..6 {
            let path = dir.path().join(format!("file-{i}.xlsx"));
            let mut wb = Workbook::new();
            for j in 0..2 {
                let sheet = wb.add_worksheet();
                sheet
                    .write_row(0, 0, ["id", "status", &format!("extra{i}")])
                    .unwrap();
                let status = if i == 0 || i == 5 { "skip" } else { "keep" };
                sheet
                    .write_row(1, 0, [&format!("{i}-{j}"), status, "a\\b\n"])
                    .unwrap();
            }
            wb.save(&path).unwrap();
            tables.extend(scan_file(&path).unwrap().0);
        }
        // Exercise partial cache hits within the same workbook.
        for table in tables.iter_mut().step_by(2) {
            table.scanned_rows = None;
        }
        // The original pipeline groups non-adjacent sheets by first file occurrence.
        tables.swap(1, 4);
        let options = MergeOptions {
            filter_column: "status".into(),
            filter_text: "keep".into(),
            include_source_sheet: true,
            include_source_file: true,
            output_order: vec!["extra2".into(), "id".into()],
            ..Default::default()
        };
        let plan = build_output_plan(&tables, &options);
        let enabled = tables.iter().collect::<Vec<_>>();
        let groups = group_workbooks(&enabled);
        for format in [CopyFormat::Binary, CopyFormat::Text] {
            let cancel = AtomicBool::new(false);
            let encoder = Encoder {
                options: &options,
                plan: &plan,
                format,
                empty_as_null: false,
                cancel: &cancel,
            };
            let mut expected = Vec::new();
            let count = encoder
                .encode(&enabled, true, true, |chunk| {
                    expected.extend(chunk.data);
                    Ok(())
                })
                .unwrap();
            assert_eq!(count, Some(8));
            let mut actual = Vec::new();
            let mut rows = 0;
            let produced = encoder
                .parallel(&groups, 3, |chunk| {
                    actual.extend(chunk.data);
                    rows += chunk.rows;
                    Ok(())
                })
                .unwrap();
            assert_eq!(produced, count);
            assert_eq!(rows, 8);
            assert_eq!(actual, expected);
            let err = encoder
                .parallel(&groups, 2, |_| Err(anyhow!("receiver stopped")))
                .unwrap_err();
            assert_eq!(err.to_string(), "receiver stopped");
            cancel.store(true, Ordering::Relaxed);
            assert_eq!(encoder.parallel(&groups, 2, |_| panic!()).unwrap(), None);
        }
    }
}
