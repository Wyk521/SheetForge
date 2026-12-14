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
    scan::is_xlsx_path,
};
use anyhow::{anyhow, Result};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, Write},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::sync_channel,
    },
    thread,
};
use tokio::sync::mpsc::Sender;

const BATCH_BYTES: usize = 2 * 1024 * 1024;
const LOOKAHEAD_BYTES: usize = 256 * 1024 * 1024;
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
                        let mut pending = Lookahead::default();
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

// Later files can finish parsing while the first one is still being copied.
// Only complete batches are indexed. A full/unavailable temp directory falls
// back to waiting for our turn, without dropping or re-encoding any rows.
#[derive(Default)]
struct Lookahead {
    file: Option<File>,
    lengths: Vec<(usize, u64)>,
    bytes: usize,
}

impl Lookahead {
    fn push(&mut self, chunk: &Chunk) -> bool {
        if chunk.data.len() > LOOKAHEAD_BYTES - self.bytes {
            return false;
        }
        if self.file.is_none() {
            self.file = tempfile::tempfile().ok();
        }
        let Some(file) = &mut self.file else {
            return false;
        };
        if file.write_all(&chunk.data).is_err() {
            return false;
        }
        self.lengths.push((chunk.data.len(), chunk.rows));
        self.bytes += chunk.data.len();
        true
    }

    fn drain(&mut self, send: &mut impl FnMut(Chunk) -> Result<()>) -> Result<()> {
        let Some(mut file) = self.file.take() else {
            return Ok(());
        };
        file.rewind()?;
        for (len, rows) in self.lengths.drain(..) {
            let mut data = vec![0; len];
            file.read_exact(&mut data)?;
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
        let mut pending = Lookahead::default();
        for rows in [2, 3] {
            assert!(pending.push(&Chunk {
                data: vec![rows as u8; 5],
                rows
            }));
        }
        // Force the budget boundary without allocating hundreds of MiB.
        pending.bytes = LOOKAHEAD_BYTES - 1;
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
        assert!(pending.file.is_none());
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
