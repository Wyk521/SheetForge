//! Complete, typed sheets only. Oversized sheets fall back to the streaming reader.
//! The memory budget includes blocks still being built by other scan threads.
use crate::{
    file_cache::{buffer_budget, FileVersion},
    merge::CellValue,
    model::SourceTable,
};
use anyhow::{bail, Result};
use calamine::{Data, DataRef};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
};

const BLOCK_BYTES: usize = 512 * 1024;
static IN_USE: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
struct Blocks {
    data: Vec<Box<[u8]>>,
    bytes: usize,
}

impl Drop for Blocks {
    fn drop(&mut self) {
        IN_USE.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

pub(crate) struct ScannedRows {
    path: PathBuf,
    sheet: String,
    version: FileVersion,
    valid: AtomicBool,
    origin: u32,
    blocks: Blocks,
}

impl std::fmt::Debug for ScannedRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScannedRows")
            .field("bytes", &self.blocks.bytes)
            .finish()
    }
}

impl ScannedRows {
    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.blocks.bytes
    }

    pub(crate) fn invalidate(&self) {
        self.valid.store(false, Ordering::Relaxed);
    }

    pub(crate) fn get(table: &SourceTable) -> Option<&Self> {
        let data = table.scanned_rows.as_deref()?;
        (data.valid.load(Ordering::Relaxed)
            && data.path == table.path
            && data.sheet == table.sheet_name
            && FileVersion::read(&data.path).as_ref() == Some(&data.version))
        .then_some(data)
    }

    pub(crate) fn replay(
        &self,
        offset: usize,
        mut write: impl FnMut(Vec<CellValue>) -> Result<()>,
    ) -> Result<()> {
        for block in &self.blocks.data {
            let bytes = lz4_flex::decompress_size_prepended(block)?;
            let mut input = bytes.as_slice();
            while !input.is_empty() {
                let (mut row, rest) = postcard::take_from_bytes::<Row>(input)?;
                input = rest;
                if (row.index as usize) < offset {
                    continue;
                }
                // Leading empty columns are relative to the leftmost cell in the
                // entire sheet, which can occur after the sampled header.
                let pad = (row.first - self.origin) as usize;
                if pad > 0 {
                    row.values.resize(row.values.len() + pad, CellValue::Empty);
                    row.values.rotate_right(pad);
                }
                write(row.values)?;
            }
        }
        if FileVersion::read(&self.path).as_ref() != Some(&self.version) {
            bail!("读取期间源文件已修改，请重新读取");
        }
        Ok(())
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Row {
    index: u32,
    first: u32,
    values: Vec<CellValue>,
}

#[derive(Default)]
pub(super) struct Capture {
    row: Row,
    row_text_bytes: usize,
    raw: Vec<u8>,
    blocks: Blocks,
    budget: usize,
}

impl Capture {
    pub(super) fn start(sheet_size_hint: u64) -> Option<Self> {
        let budget = buffer_budget(5, 768);
        // Near capacity, avoid building and discarding the same partial sheet
        // for every remaining workbook. Actual allocations are checked in flush.
        let reserve = (sheet_size_hint / 4).clamp(BLOCK_BYTES as u64, 32 << 20) as usize;
        (IN_USE.load(Ordering::Relaxed) + reserve <= budget).then(|| Self {
            budget,
            ..Self::default()
        })
    }

    pub(super) fn cell(&mut self, index: u32, col: u32, value: &DataRef<'_>) -> Option<()> {
        if self.row.index > index || col >= 16_384 {
            return None;
        }
        if self.row.index != index {
            self.finish_row()?;
            self.row.index = index;
        }
        if self.row.values.is_empty() {
            self.row.first = col;
        }
        let position = col.checked_sub(self.row.first)? as usize;
        if position < self.row.values.len() {
            return None;
        }
        self.row_text_bytes += match value {
            DataRef::SharedString(s) => s.len(),
            DataRef::String(s) | DataRef::DateTimeIso(s) | DataRef::DurationIso(s) => s.len(),
            _ => 0,
        };
        if self.row_text_bytes > 4 * 1024 * 1024 {
            return None;
        }
        self.row.values.resize(position, CellValue::Empty);
        self.row
            .values
            .push(CellValue::from_calamine_owned(Data::from(value.clone())));
        Some(())
    }

    fn finish_row(&mut self) -> Option<()> {
        if !self.row.values.is_empty() {
            self.raw = postcard::to_extend(&self.row, std::mem::take(&mut self.raw)).ok()?;
            self.row.values.clear();
            self.row_text_bytes = 0;
            if self.raw.len() >= BLOCK_BYTES {
                self.flush()?;
            }
        }
        Some(())
    }

    fn flush(&mut self) -> Option<()> {
        if self.raw.is_empty() {
            return Some(());
        }
        let block = lz4_flex::compress_prepend_size(&self.raw).into_boxed_slice();
        self.raw.clear();
        let bytes = block.len();
        IN_USE
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes).filter(|&n| n <= self.budget)
            })
            .ok()?;
        self.blocks.bytes += bytes;
        self.blocks.data.push(block);
        Some(())
    }

    pub(super) fn finish(
        mut self,
        table: &SourceTable,
        version: FileVersion,
        origin: u32,
    ) -> Option<Arc<ScannedRows>> {
        self.finish_row()?;
        self.flush()?;
        Some(Arc::new(ScannedRows {
            path: table.path.clone(),
            sheet: table.sheet_name.clone(),
            version,
            valid: AtomicBool::new(true),
            origin,
            blocks: self.blocks,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::scan_file;

    #[test]
    fn partial_capture_is_discarded_and_multiblock_replay_checks_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.csv");
        std::fs::write(&path, "id\n1\n").unwrap();
        let table = scan_file(&path).unwrap().0.remove(0);
        let version = FileVersion::read(&path).unwrap();
        let mut capture = Capture {
            budget: usize::MAX,
            ..Default::default()
        };
        let value = DataRef::String("a".repeat(8192));
        for row in 0..150 {
            capture.cell(row, 3, &value).unwrap();
        }
        let cache = capture.finish(&table, version, 3).unwrap();
        assert!(cache.blocks.data.len() > 1);
        let mut count = 0;
        cache
            .replay(3, |row| {
                assert_eq!(row[0].copy_text(false).unwrap().len(), 8192);
                count += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(count, 147);
        let mut partial = Capture {
            budget: usize::MAX,
            ..Default::default()
        };
        partial.cell(0, 3, &value).unwrap();
        partial.finish_row().unwrap();
        partial.flush().unwrap();
        partial.budget = 0;
        partial.cell(1, 3, &value).unwrap();
        assert!(partial.finish(&table, cache.version.clone(), 3).is_none());
        let mut first = true;
        assert!(cache
            .replay(0, |_| {
                if first {
                    first = false;
                    std::fs::write(&path, "id\nchanged\n")?;
                }
                Ok(())
            })
            .is_err());
    }
}
