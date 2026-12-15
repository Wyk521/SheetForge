use super::{CellValue, MergeSummary, RowSink};
use crate::excelreader::{Value, Writer};
use crate::model::OutputPlan;
use anyhow::{anyhow, Context, Result};
use rust_xlsxwriter::{Color, ExcelDateTime, Format, FormatAlign, FormatBorder, Workbook};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
pub const XLSX_MAX_ROWS: u32 = 1_048_576;
pub const XLSX_MAX_DATA_ROWS: u32 = XLSX_MAX_ROWS - 1;
pub(super) fn finish_sink(
    sink: XlsxSink,
    output: &Path,
    rows: u64,
    cancel: &AtomicBool,
) -> Result<Option<MergeSummary>> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let summary = MergeSummary {
        rows,
        sheets: sink.sheet_count(),
        truncated_cells: sink.truncated_cells,
    };
    sink.save(output)?;
    Ok(Some(summary))
}
pub(super) struct XlsxSink {
    native: Option<Writer>,
    workbook: Workbook,
    plan: OutputPlan,
    header_format: Format,
    datetime_formats: [Format; 5],
    current_sheet: usize,
    row_in_sheet: u32,
    max_data_rows: u32,
    pub(super) truncated_cells: u64,
}

/// Excel 单元格最多容纳 32,767 个字符。
const XLSX_MAX_CELL_CHARS: usize = 32_767;

impl XlsxSink {
    pub(super) fn new(plan: OutputPlan, output: &Path) -> Result<Self> {
        Self::build(plan, XLSX_MAX_DATA_ROWS, Writer::create(output))
    }
    #[cfg(test)]
    pub(super) fn new_with_limit(plan: OutputPlan, max_data_rows: u32) -> Result<Self> {
        Self::build(plan, max_data_rows, None)
    }
    fn build(plan: OutputPlan, max_data_rows: u32, native: Option<Writer>) -> Result<Self> {
        if max_data_rows == 0 || max_data_rows > XLSX_MAX_DATA_ROWS {
            return Err(anyhow!("无效的 Sheet 行数限制"));
        }
        let header_format = Format::new()
            .set_bold()
            .set_font_color(Color::White)
            .set_background_color(Color::RGB(0x2563EB))
            .set_align(FormatAlign::Center)
            .set_border(FormatBorder::Thin);
        let mut sink = Self {
            native,
            workbook: Workbook::new(),
            plan,
            header_format,
            datetime_formats: [
                "yyyy-mm-dd",
                "yyyy-mm-dd hh:mm:ss",
                "yyyy-mm-dd hh:mm:ss.000",
                "hh:mm:ss",
                "hh:mm:ss.000",
            ]
            .map(|pattern| Format::new().set_num_format(pattern)),
            current_sheet: 0,
            row_in_sheet: 0,
            max_data_rows,
            truncated_cells: 0,
        };
        sink.add_sheet()?;
        Ok(sink)
    }
    #[cfg(test)]
    pub(super) fn set_fast_compression(&mut self, enabled: bool) {
        self.workbook
            .set_zip_compression_level(if enabled { 3 } else { 6 });
    }
    fn add_sheet(&mut self) -> Result<()> {
        if let Some(writer) = &mut self.native {
            if self.row_in_sheet > 0 {
                self.current_sheet += 1;
            }
            self.row_in_sheet = 0;
            return writer.emit(
                self.current_sheet + 1,
                self.plan
                    .headers
                    .iter()
                    .map(|s| Ok(Value::Header(s, suggested_width(s)))),
            );
        }
        let index = self.workbook.worksheets().len();
        let worksheet = self.workbook.add_worksheet_with_constant_memory()?;
        worksheet.set_name(format!("合并结果_{:03}", index + 1))?;
        worksheet.set_freeze_panes(1, 0)?;
        for (column, header) in self.plan.headers.iter().enumerate() {
            worksheet.write_with_format(0, column as u16, header, &self.header_format)?;
            worksheet.set_column_width(column as u16, suggested_width(header))?;
        }
        self.current_sheet = index;
        self.row_in_sheet = 0;
        Ok(())
    }
    pub(super) fn write_row(&mut self, mut values: Vec<CellValue>) -> Result<()> {
        if self.row_in_sheet >= self.max_data_rows {
            self.add_sheet()?;
        }
        for value in &mut values {
            match value {
                CellValue::Text(v) if v.len() > XLSX_MAX_CELL_CHARS => {
                    let mut units = 0;
                    if let Some((end, _)) = v.char_indices().find(|(_, c)| {
                        units += c.len_utf16();
                        units > XLSX_MAX_CELL_CHARS
                    }) {
                        v.truncate(end);
                        self.truncated_cells += 1;
                    }
                }
                // Compare in i128 to avoid saturating an out-of-range float to i64::MAX.
                CellValue::Integer(n) if *n as f64 as i128 != i128::from(*n) => {
                    *value = CellValue::Text(n.to_string());
                }
                _ => {}
            }
        }
        if let Some(writer) = &mut self.native {
            writer.emit(0, values.iter().map(output_value))?;
        } else {
            let row = self.row_in_sheet + 1;
            let sheet = self.workbook.worksheet_from_index(self.current_sheet)?;
            for (column, value) in values.iter().enumerate() {
                let col = column as u16;
                match output_value(value)? {
                    Value::Empty => {}
                    Value::Text(s) => {
                        sheet.write_string(row, col, s)?;
                    }
                    Value::Number(n) => {
                        sheet.write_number(row, col, n)?;
                    }
                    Value::Bool(b) => {
                        sheet.write_boolean(row, col, b)?;
                    }
                    Value::Date(n, style) => {
                        sheet.write_number_with_format(
                            row,
                            col,
                            n,
                            &self.datetime_formats[style],
                        )?;
                    }
                    Value::Header(..) => unreachable!(),
                }
            }
        }
        self.row_in_sheet += 1;
        Ok(())
    }
    pub(super) fn sheet_count(&self) -> usize {
        self.current_sheet + 1
    }
    pub(super) fn save(mut self, output: &Path) -> Result<()> {
        if let Some(writer) = self.native {
            return writer.save(output);
        }
        self.workbook
            .save(output)
            .with_context(|| format!("无法写入 {}，请确认文件未被 Excel 占用", output.display()))
    }
}

fn output_value(value: &CellValue) -> Result<Value<'_>> {
    Ok(match *value {
        CellValue::Empty => Value::Empty,
        CellValue::Text(ref s) => Value::Text(s),
        CellValue::Integer(n) => Value::Number(n as f64),
        CellValue::Number(n) => Value::Number(n),
        CellValue::Boolean(b) => Value::Bool(b),
        CellValue::DateTime {
            year,
            month,
            day,
            hour,
            minute,
            second,
            millisecond,
        } => {
            let datetime = ExcelDateTime::from_ymd(year, month, day)?.and_hms(
                hour as u16,
                minute,
                f64::from(second) + f64::from(millisecond) / 1000.0,
            )?;
            let style = if millisecond > 0 {
                2
            } else if hour == 0 && minute == 0 && second == 0 {
                0
            } else {
                1
            };
            Value::Date(datetime.to_excel(), style)
        }
        CellValue::Time {
            hour,
            minute,
            second,
            millisecond,
        } => {
            let time = ExcelDateTime::from_hms(
                hour as u16,
                minute,
                f64::from(second) + f64::from(millisecond) / 1000.0,
            )?;
            Value::Date(time.to_excel(), if millisecond > 0 { 4 } else { 3 })
        }
    })
}

type Batch = Vec<Vec<CellValue>>;

pub(super) struct RowQueue {
    sender: std::sync::mpsc::SyncSender<Batch>,
    batch: Batch,
    bytes: usize,
}

impl RowQueue {
    pub(super) fn new() -> (Self, std::sync::mpsc::Receiver<Batch>) {
        let (sender, receiver) = std::sync::mpsc::sync_channel(2);
        (
            Self {
                sender,
                batch: Vec::new(),
                bytes: 0,
            },
            receiver,
        )
    }

    pub(super) fn flush(&mut self) -> Result<()> {
        if !self.batch.is_empty() {
            self.sender
                .send(std::mem::take(&mut self.batch))
                .map_err(|_| anyhow!("Excel 写入端已停止"))?;
            self.bytes = 0;
        }
        Ok(())
    }
}

impl RowSink for RowQueue {
    fn write_row(&mut self, values: Vec<CellValue>) -> Result<()> {
        // Bound queued data by allocated bytes, including unusually wide rows.
        self.bytes += values.capacity() * size_of::<CellValue>();
        for value in &values {
            if let CellValue::Text(s) = value {
                self.bytes += s.capacity();
            }
        }
        self.batch.push(values);
        if self.bytes >= 512 * 1024 || self.batch.len() >= 1024 {
            self.flush()?;
        }
        Ok(())
    }
}

pub(super) fn suggested_width(header: &str) -> f64 {
    let units: usize = header
        .chars()
        .map(|ch| if ch.is_ascii() { 1 } else { 2 })
        .sum();
    (units as f64 + 4.0).clamp(12.0, 32.0)
}

#[cfg(all(test, bundled_excelreader))]
#[test]
fn native_output_splits_and_only_replaces_after_save() {
    use calamine::{open_workbook_auto, Data, Reader};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("输出.xlsx");
    std::fs::write(&path, b"original").unwrap();
    let plan = OutputPlan {
        headers: vec!["编号".into(), "说明".into()],
        source_file_column: None,
        source_sheet_column: None,
    };
    let mut sink = XlsxSink::build(plan, 1, Some(Writer::create(&path).unwrap())).unwrap();
    let row = || {
        vec![
            CellValue::Integer(i64::MAX),
            CellValue::Text("🙂".repeat(16384)),
        ]
    };
    sink.write_row(row()).unwrap();
    sink.write_row(row()).unwrap();
    assert_eq!(sink.truncated_cells, 2);
    assert_eq!(sink.sheet_count(), 2);
    assert_eq!(std::fs::read(&path).unwrap(), b"original");
    sink.save(&path).unwrap();
    let mut result = open_workbook_auto(&path).unwrap();
    assert_eq!(result.sheet_names(), ["合并结果_001", "合并结果_002"]);
    for sheet in result.sheet_names() {
        let cells = result.worksheet_range(&sheet).unwrap();
        assert_eq!(cells[(0, 0)], Data::String("编号".into()));
        assert_eq!(cells[(1, 0)], Data::String(i64::MAX.to_string()));
        assert_eq!(cells[(1, 1)], Data::String("🙂".repeat(16383)));
    }
}
