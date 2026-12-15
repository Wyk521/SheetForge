// 引擎集成测试：真实文件 → 扫描 → 合并 → 读回输出逐格断言。
// 覆盖刁钻场景：编码（BOM/GBK）、长数字保真、空文件、单列、多行表头、
// 日期/布尔单元格、去重、筛选、来源列、预检校验等。
use crate::inspect::preflight_for_destination;
use crate::inspect::preview_merged;
use crate::merge::merge_tables;
use crate::model::{MergeMode, MergeOptions, SourceTable, TransformOp};
use crate::scan::{for_each_xlsx_row, scan_file};
use calamine::{open_workbook, open_workbook_auto, Data, Reader, Xlsx};
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::{fs::File, io::BufReader};

/// 把 CSV 内容写入临时文件并扫描成 SourceTable。
fn scan_csv(dir: &tempfile::TempDir, name: &str, content: &str) -> SourceTable {
    let path = dir.path().join(name);
    std::fs::write(&path, content).unwrap();
    let (tables, warnings) = scan_file(&path).unwrap();
    assert!(warnings.is_empty(), "扫描 {} 出现警告: {warnings:?}", name);
    tables.into_iter().next().unwrap()
}

/// 生成一个含字符串行的 xlsx 工作簿，返回路径。
fn make_workbook(dir: &tempfile::TempDir, name: &str, rows: &[&[&str]]) -> PathBuf {
    let path = dir.path().join(name);
    let mut workbook = Workbook::new();
    let worksheet = workbook.add_worksheet();
    for (row, values) in rows.iter().enumerate() {
        for (col, value) in values.iter().enumerate() {
            worksheet
                .write_string(row as u32, col as u16, *value)
                .unwrap();
        }
    }
    workbook.save(&path).unwrap();
    path
}

/// 扫描工作簿的第一个 Sheet。
fn scan_workbook_sheet(path: &Path, sheet: &str) -> SourceTable {
    let (tables, warnings) = scan_file(path).unwrap();
    assert!(warnings.is_empty());
    tables
        .into_iter()
        .find(|table| table.sheet_name == sheet)
        .unwrap()
}

/// 执行合并并把结果读回为字符串行。
fn merge_and_read(tables: Vec<SourceTable>, options: MergeOptions) -> Vec<Vec<String>> {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("合并结果.xlsx");
    let cancel = AtomicBool::new(false);
    let result = merge_tables(&tables, &options, &output, &|_, _, _| {}, &cancel).unwrap();
    assert!(result.is_some(), "合并应成功");
    let mut workbook = open_workbook_auto(&output).unwrap();
    let range = workbook.worksheet_range("合并结果_001").unwrap();
    range
        .rows()
        .map(|row| row.iter().map(Data::to_string).collect())
        .collect()
}

#[test]
fn same_table_target_collision_is_rejected_before_reading_or_writing() {
    let dir = tempfile::tempdir().unwrap();
    let mut table = scan_csv(&dir, "区县.csv", "区县,区县名称\n001,西湖区\n");
    table.mappings[1].target_name = " 区\n县 ".into();
    let tables = [table.clone()];
    let options = MergeOptions::default();
    let output = dir.path().join("existing.xlsx");
    std::fs::write(&output, b"keep existing output").unwrap();
    let cancel = AtomicBool::new(false);

    let error = preview_merged(&tables, &options, 5)
        .unwrap_err()
        .to_string();
    assert!(error.contains("第 1 列「区县」与第 2 列「区县名称」"));
    for database in [false, true] {
        assert!(preflight_for_destination(&tables, &options, database)
            .iter()
            .any(|issue| {
                matches!(issue.level, crate::inspect::IssueLevel::Error)
                    && issue.title == "同表目标字段重复"
            }));
    }
    assert!(merge_tables(&tables, &options, &output, &|_, _, _| {}, &cancel).is_err());
    assert_eq!(std::fs::read(&output).unwrap(), b"keep existing output");
    let mut written = 0;
    assert!(
        crate::merge::stream_merged_cells(&tables, &options, &|_, _, _| {}, &cancel, |_| {
            written += 1;
            Ok(())
        })
        .is_err()
    );
    assert_eq!(written, 0);

    // Intersection ignores manual mappings; disabled columns do not occupy a target.
    assert!(preview_merged(
        &tables,
        &MergeOptions {
            mode: MergeMode::Intersection,
            ..options.clone()
        },
        5
    )
    .is_ok());
    table.mappings[1].enabled = false;
    assert_eq!(
        merge_and_read(vec![table], options),
        vec![vec!["区县"], vec!["001"]]
    );
}

#[test]
fn same_named_fields_can_be_split_by_source() {
    let dir = tempfile::tempdir().unwrap();
    let mut people = scan_csv(&dir, "人员.csv", "名称,单位\n张三, 公司甲 \n");
    let mut goods = scan_csv(&dir, "商品.csv", "名称,单位\n苹果,箱\n");
    people.mappings[1].target_name = "工作单位".to_owned();
    people.mappings[1].transform = TransformOp::Trim;
    goods.mappings[1].target_name = "计量单位".to_owned();
    let tables = vec![people, goods];
    let options = MergeOptions {
        mode: MergeMode::Manual,
        output_order: vec!["名称".into(), "计量单位".into(), "工作单位".into()],
        ..Default::default()
    };
    let preview = preview_merged(&tables, &options, 5).unwrap();
    assert_eq!(preview.headers, ["名称", "计量单位", "工作单位"]);
    assert_eq!(preview.groups[0].rows, [vec!["张三", "", "公司甲"]]);
    assert_eq!(preview.groups[1].rows, [vec!["苹果", "箱", ""]]);
    let rows = merge_and_read(tables, options);
    assert_eq!(rows[0], ["名称", "计量单位", "工作单位"]);
    assert_eq!(rows[1], ["张三", "", "公司甲"]);
    assert_eq!(rows[2], ["苹果", "箱", ""]);
}

#[test]
fn csv_bom_and_gbk_are_decoded_and_merged() {
    let dir = tempfile::tempdir().unwrap();
    // UTF-8 带 BOM
    let utf8 = scan_csv(&dir, "utf8.csv", "\u{feff}姓名,金额\n张三,100\n");
    // GBK 编码
    let (gbk_bytes, _, _) = encoding_rs::GBK.encode("姓名,金额\n李四,200\n");
    let gbk_path = dir.path().join("gbk.csv");
    std::fs::write(&gbk_path, gbk_bytes).unwrap();
    let (tables, _) = scan_file(&gbk_path).unwrap();
    let gbk = tables.into_iter().next().unwrap();

    let rows = merge_and_read(
        vec![utf8, gbk],
        MergeOptions {
            mode: MergeMode::Manual,
            ..Default::default()
        },
    );
    assert_eq!(rows[0], vec!["姓名", "金额"], "BOM 不应出现在表头");
    let data: Vec<Vec<String>> = rows[1..].to_vec();
    assert!(data.contains(&vec!["张三".to_owned(), "100".to_owned()]));
    assert!(
        data.contains(&vec!["李四".to_owned(), "200".to_owned()]),
        "GBK 中文应正确解码"
    );
}

#[test]
fn gbk_fields_that_are_valid_utf8_keep_their_chinese_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gbk.csv");
    let (bytes, _, _) = encoding_rs::GBK.encode("姓名,备注\n张三,漏\n李四,品\n");
    std::fs::write(&path, bytes).unwrap();
    let (tables, warnings) = scan_file(&path).unwrap();
    assert!(warnings.is_empty());
    let preview = preview_merged(&tables, &MergeOptions::default(), 10).unwrap();
    assert_eq!(
        preview.groups[0].rows,
        vec![vec!["张三", "漏"], vec!["李四", "品"]]
    );
    assert_eq!(
        crate::inspect::preview_source(&tables[0], 10).unwrap().rows,
        preview.groups[0].rows
    );
    let rows = merge_and_read(tables, MergeOptions::default());
    assert_eq!(&rows[1..], preview.groups[0].rows);
}

#[test]
fn quoted_semicolons_do_not_replace_the_csv_delimiter_or_header() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(
        &dir,
        "quoted.csv",
        "编号,备注\n1,\"甲;乙;丙;丁;戊;己\"\n2,\"甲;乙;丙;丁;戊;己\"\n3,\"甲;乙;丙;丁;戊;己\"\n",
    );
    assert_eq!(table.headers, vec!["编号", "备注"]);
    let rows = merge_and_read(vec![table], MergeOptions::default());
    assert_eq!(
        rows,
        vec![
            vec!["编号", "备注"],
            vec!["1", "甲;乙;丙;丁;戊;己"],
            vec!["2", "甲;乙;丙;丁;戊;己"],
            vec!["3", "甲;乙;丙;丁;戊;己"]
        ]
    );
}

#[test]
fn csv_encoding_handles_split_utf8_and_gbk_after_a_large_ascii_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("encoding.csv");
    std::fs::write(&path, "甲".repeat(100_000)).unwrap();
    assert_eq!(
        crate::scan::csv_encoding(&path).unwrap(),
        encoding_rs::UTF_8
    );
    let mut bytes = vec![b'a'; 300_000];
    bytes.extend_from_slice(&encoding_rs::GBK.encode("张三").0);
    std::fs::write(&path, bytes).unwrap();
    assert_eq!(crate::scan::csv_encoding(&path).unwrap(), encoding_rs::GBK);
}

#[test]
fn fractional_times_survive_output_and_deduplication() {
    let dir = tempfile::tempdir().unwrap();
    for base in [0.0, 45_292.0] {
        let path = dir.path().join("fractional.xlsx");
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write_string(0, 0, "时间戳").unwrap();
        let format = Format::new().set_num_format("yyyy-mm-dd hh:mm:ss.000");
        for (i, millis) in [125, 875].iter().enumerate() {
            let serial = base + (45_296.0 + f64::from(*millis) / 1000.0) / 86_400.0;
            sheet
                .write_number_with_format(i as u32 + 1, 0, serial, &format)
                .unwrap();
        }
        workbook.save(&path).unwrap();
        let (tables, _) = scan_file(&path).unwrap();
        for mode in [MergeMode::Manual, MergeMode::Intersection] {
            for deduplicate in [false, true] {
                let options = MergeOptions {
                    mode,
                    deduplicate,
                    ..Default::default()
                };
                let preview = preview_merged(&tables, &options, 10).unwrap();
                assert_eq!(preview.groups[0].rows.len(), 2);
                assert!(preview.groups[0].rows[0][0].ends_with("12:34:56.125"));
                assert!(preview.groups[0].rows[1][0].ends_with("12:34:56.875"));
                let output = dir.path().join("output.xlsx");
                let result = merge_tables(
                    &tables,
                    &options,
                    &output,
                    &|_, _, _| {},
                    &AtomicBool::new(false),
                )
                .unwrap()
                .unwrap();
                assert_eq!(result.rows, 2);
                let mut workbook = open_workbook_auto(&output).unwrap();
                let range = workbook.worksheet_range("合并结果_001").unwrap();
                for (row, millis) in [(1, 125), (2, 875)] {
                    let Data::DateTime(value) = range.get_value((row, 0)).unwrap() else {
                        panic!("expected date/time value")
                    };
                    assert_eq!(value.to_ymd_hms_milli().6, millis);
                }
            }
        }
    }
}

#[test]
fn html_export_with_xls_extension_scans_and_merges() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("网页导出.xls");
    std::fs::write(
        &path,
        "\n\n<!DOCTYPE html><html><body><table><tr><th>姓名</th><th>金额</th></tr><tr><td>张三</td><td>100</td></tr><tr><td>李四</td><td>200</td></tr></table></body></html>",
    )
    .unwrap();
    let (tables, warnings) = scan_file(&path).unwrap();
    assert!(warnings.is_empty());

    let rows = merge_and_read(tables, MergeOptions::default());
    assert_eq!(rows[0], vec!["姓名", "金额"]);
    assert_eq!(rows[1], vec!["张三", "100"]);
    assert_eq!(rows[2], vec!["李四", "200"]);
}

#[test]
fn html_rowspan_reserves_columns_until_the_merge_ends() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rowspan.xls");
    std::fs::write(
        &path,
        "<html><body><table>
        <tr><th>部门</th><th>备用</th><th>姓名</th><th>金额</th></tr>
        <tr><td rowspan='2' colspan='2'>销售</td><td>张三</td><td>100</td></tr>
        <tr><td>李四</td><td>200</td></tr>
        <tr><td>财务</td><td></td><td>王五</td><td>300</td></tr>
        </table></body></html>",
    )
    .unwrap();
    let (tables, warnings) = scan_file(&path).unwrap();
    assert!(warnings.is_empty());
    let rows = merge_and_read(tables, MergeOptions::default());
    assert_eq!(rows[1], vec!["销售", "", "张三", "100"]);
    assert_eq!(rows[2], vec!["", "", "李四", "200"]);
    assert_eq!(rows[3], vec!["财务", "", "王五", "300"]);
}

#[test]
fn invalid_html_rowspan_returns_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid-rowspan.xls");
    std::fs::write(
        &path,
        "<html><table><tr><td rowspan='abc'>部门</td></tr></table></html>",
    )
    .unwrap();
    let error = scan_file(&path).unwrap_err();
    assert!(error.to_string().contains("rowspan"));
}

#[test]
fn spreadsheet_xml_merge_across_preserves_following_columns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("merged.xml.xls");
    std::fs::write(
        &path,
        r#"<?xml version="1.0"?>
        <Workbook xmlns="urn:schemas-microsoft-com:office:spreadsheet"
          xmlns:ss="urn:schemas-microsoft-com:office:spreadsheet">
          <Worksheet ss:Name="数据"><Table>
            <Row><Cell><Data ss:Type="String">姓名</Data></Cell><Cell><Data ss:Type="String">备用</Data></Cell><Cell><Data ss:Type="String">金额</Data></Cell></Row>
            <Row><Cell ss:MergeAcross="1"><Data ss:Type="String">张三</Data></Cell><Cell><Data ss:Type="Number">100</Data></Cell></Row>
            <Row><Cell ss:MergeAcross="1"/><Cell><Data ss:Type="Number">200</Data></Cell></Row>
            <Row><Cell><Data ss:Type="String">李四</Data></Cell><Cell/><Cell><Data ss:Type="Number">300</Data></Cell></Row>
          </Table></Worksheet>
        </Workbook>"#,
    )
    .unwrap();
    let (tables, warnings) = scan_file(&path).unwrap();
    assert!(warnings.is_empty());
    let rows = merge_and_read(tables, MergeOptions::default());
    assert_eq!(rows[1], vec!["张三", "", "100"]);
    assert_eq!(rows[2], vec!["", "", "200"]);
    assert_eq!(rows[3], vec!["李四", "", "300"]);
}

#[test]
fn long_numbers_and_leading_zeros_stay_text() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(
        &dir,
        "numbers.csv",
        "编号,金额\n007,12\n9007199254740993,\"1,234\"\n",
    );
    let rows = merge_and_read(
        vec![table],
        MergeOptions {
            mode: MergeMode::Manual,
            ..Default::default()
        },
    );
    assert_eq!(rows[1], vec!["007", "12"], "前导零编号必须保持文本");
    assert_eq!(
        rows[2],
        vec!["9007199254740993", "1,234"],
        "超长数字与千分位必须保持原样"
    );
}

#[test]
fn header_only_csv_merges_to_zero_rows() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(&dir, "empty.csv", "姓名,金额\n");
    let rows = merge_and_read(
        vec![table],
        MergeOptions {
            mode: MergeMode::Manual,
            ..Default::default()
        },
    );
    assert_eq!(rows.len(), 1, "只有表头行");
    assert_eq!(rows[0], vec!["姓名", "金额"]);
}

#[test]
fn empty_csv_file_produces_warning_not_crash() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("blank.csv");
    std::fs::write(&path, "").unwrap();
    // 空文件无法读取表头 → 返回错误，UI 层会把它转为警告而不是崩溃
    assert!(scan_file(&path).is_err(), "空文件应返回错误而非崩溃");
}

#[test]
fn single_column_csv_merges() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(&dir, "one.csv", "城市\n北京\n上海\n");
    let rows = merge_and_read(
        vec![table],
        MergeOptions {
            mode: MergeMode::Manual,
            ..Default::default()
        },
    );
    assert_eq!(rows[0], vec!["城市"]);
    assert_eq!(rows.len(), 3);
}

#[test]
fn multi_row_header_workbook_merges() {
    let dir = tempfile::tempdir().unwrap();
    let path = make_workbook(
        &dir,
        "multi.xlsx",
        &[
            &["报表标题"],
            &["客户", "金额"],
            &["姓名", "金额"],
            &["甲", "10"],
            &["乙", "20"],
        ],
    );
    let mut table = scan_workbook_sheet(&path, "Sheet1");
    table.header_row = 2;
    table.header_rows = 2;
    table.headers = vec!["客户 / 姓名".to_owned(), "金额".to_owned()];
    table.mappings = crate::model::make_default_mappings(&table.headers);
    let rows = merge_and_read(
        vec![table],
        MergeOptions {
            mode: MergeMode::Manual,
            ..Default::default()
        },
    );
    assert_eq!(rows[0], vec!["客户 / 姓名", "金额"], "多行表头应合并为一行");
    assert_eq!(rows[1], vec!["甲", "10"]);
    assert_eq!(rows[2], vec!["乙", "20"]);
}

#[test]
fn blank_xlsx_rows_are_not_sent_to_database_or_output() {
    let dir = tempfile::tempdir().unwrap();
    let path = make_workbook(&dir, "sparse.xlsx", &[&["id"], &["a"], &[], &["b"]]);
    let table = scan_workbook_sheet(&path, "Sheet1");
    let rows = merge_and_read(vec![table], MergeOptions::default());
    assert_eq!(rows, vec![vec!["id"], vec!["a"], vec!["b"]]);
}

#[test]
fn date_and_boolean_cells_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("types.xlsx");
    let mut workbook = Workbook::new();
    let worksheet = workbook.add_worksheet();
    worksheet.write_string(0, 0, "日期").unwrap();
    worksheet.write_string(0, 1, "启用").unwrap();
    let date = ExcelDateTime::from_ymd(2024, 1, 15).unwrap();
    worksheet
        .write_datetime_with_format(1, 0, &date, &Format::new().set_num_format("yyyy-mm-dd"))
        .unwrap();
    worksheet.write_boolean(1, 1, true).unwrap();
    workbook.save(&path).unwrap();

    let table = scan_workbook_sheet(&path, "Sheet1");
    let rows = merge_and_read(vec![table.clone()], MergeOptions::default());
    assert_eq!(rows[0], vec!["日期", "启用"]);

    // 原始单元格类型检查：日期保持 Excel 日期（序列号 45306 = 2024-01-15），布尔保持布尔
    let output = dir.path().join("out.xlsx");
    let cancel = AtomicBool::new(false);
    merge_tables(
        &[table],
        &MergeOptions::default(),
        &output,
        &|_, _, _| {},
        &cancel,
    )
    .unwrap();
    let mut workbook = open_workbook_auto(&output).unwrap();
    let range = workbook.worksheet_range("合并结果_001").unwrap();
    match range.get_value((1, 0)) {
        Some(Data::DateTime(value)) => assert_eq!(value.as_f64(), 45_306.0),
        other => panic!("日期应保持 DateTime 类型，得到 {other:?}"),
    }
    assert_eq!(range.get_value((1, 1)), Some(&Data::Bool(true)));
}

#[test]
fn dedup_and_filter_work_together() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(
        &dir,
        "dup.csv",
        "姓名,城市\n张三,北京\n张三,北京\n李四,上海\n",
    );
    let rows = merge_and_read(
        vec![table],
        MergeOptions {
            mode: MergeMode::Manual,
            deduplicate: true,
            ..Default::default()
        },
    );
    assert_eq!(rows.len(), 3, "整行去重后剩 2 条数据");

    let dir2 = tempfile::tempdir().unwrap();
    let table2 = scan_csv(&dir2, "filter.csv", "姓名,城市\n张三,北京\n李四,上海\n");
    let rows = merge_and_read(
        vec![table2],
        MergeOptions {
            mode: MergeMode::Manual,
            filter_column: "城市".to_owned(),
            filter_text: "北".to_owned(),
            ..Default::default()
        },
    );
    assert_eq!(rows.len(), 2, "筛选后只剩北京一行");
    assert_eq!(rows[1], vec!["张三", "北京"]);
}

#[test]
fn transforms_and_source_columns() {
    let dir = tempfile::tempdir().unwrap();
    let mut table = scan_csv(&dir, "t.csv", "姓名,城市\n 张三 ,北京\n");
    for mapping in &mut table.mappings {
        if mapping.source_name == "姓名" {
            mapping.transform = TransformOp::Trim;
        }
    }
    let rows = merge_and_read(
        vec![table],
        MergeOptions {
            mode: MergeMode::Manual,
            include_source_file: true,
            include_source_sheet: true,
            ..Default::default()
        },
    );
    assert_eq!(rows[1][0], "张三", "去空格变换应生效");
    assert_eq!(rows[1][2], "t.csv", "应附加来源文件列");
    assert_eq!(rows[1][3], "CSV", "应附加来源工作表列");
}

#[test]
fn source_sheet_column_in_the_middle_keeps_data_aligned() {
    // 刁钻场景：用户把「来源工作表」拖到中间（姓名和城市之间）再合并，
    // 不仅表头顺序要正确，每一行的数据也必须落在正确的列上，不能错位。
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(&dir, "t.csv", "姓名,城市\n张三,北京\n");
    let rows = merge_and_read(
        vec![table],
        MergeOptions {
            mode: MergeMode::Manual,
            include_source_sheet: true,
            output_order: vec![
                "姓名".to_owned(),
                "来源工作表".to_owned(),
                "城市".to_owned(),
            ],
            ..Default::default()
        },
    );
    assert_eq!(
        rows[0],
        vec!["姓名", "来源工作表", "城市"],
        "表头顺序应遵循用户拖拽后的位置"
    );
    assert_eq!(
        rows[1],
        vec!["张三", "CSV", "北京"],
        "来源列在中间时，前后列的数据不能错位"
    );
}

#[test]
fn merged_preview_keeps_each_enabled_source_as_a_group() {
    let dir = tempfile::tempdir().unwrap();
    let first = scan_csv(&dir, "first.csv", "姓名,城市\n甲,北京\n乙,上海\n丙,广州\n");
    let second = scan_csv(&dir, "second.csv", "姓名,城市\n丁,深圳\n戊,杭州\n");
    let empty = scan_csv(&dir, "empty-preview.csv", "姓名,城市\n");
    let mut disabled = scan_csv(&dir, "disabled-preview.csv", "姓名,城市\n己,南京\n");
    disabled.enabled = false;

    let preview = preview_merged(
        &[first, second, empty, disabled],
        &MergeOptions::default(),
        2,
    )
    .unwrap();

    assert_eq!(preview.headers, vec!["姓名", "城市"]);
    assert_eq!(preview.groups.len(), 3, "每个启用来源都应保留一个分组");
    assert_eq!(preview.groups[0].source_index, 0);
    assert_eq!(preview.groups[0].source_file, "first.csv");
    assert_eq!(preview.groups[0].source_sheet, "CSV");
    assert_eq!(
        preview.groups[0].rows.len(),
        2,
        "每个来源单独受样本行数限制"
    );
    assert_eq!(preview.groups[1].source_index, 1);
    assert_eq!(preview.groups[1].rows.len(), 2);
    assert_eq!(preview.groups[2].source_index, 2);
    assert!(
        preview.groups[2].rows.is_empty(),
        "空数据表也应显示来源分组"
    );
    assert!(preview
        .groups
        .iter()
        .all(|group| group.source_file != "disabled-preview.csv"));
}

#[test]
fn workbook_multiple_sheets_all_merge() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("two.xlsx");
    let mut workbook = Workbook::new();
    for name in ["华东", "华北"] {
        let worksheet = workbook.add_worksheet();
        worksheet.set_name(name).unwrap();
        worksheet.write_string(0, 0, "城市").unwrap();
        worksheet.write_string(1, 0, format!("{name}市")).unwrap();
    }
    workbook.save(&path).unwrap();
    let (tables, warnings) = scan_file(&path).unwrap();
    assert!(warnings.is_empty());
    assert_eq!(tables.len(), 2, "两个 Sheet 都应被识别");
    let rows = merge_and_read(
        tables,
        MergeOptions {
            mode: MergeMode::Manual,
            ..Default::default()
        },
    );
    assert_eq!(rows.len(), 3, "表头 + 2 行数据");
}

#[test]
fn preflight_catches_missing_filter_column() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(&dir, "a.csv", "姓名\n张三\n");
    let options = MergeOptions {
        mode: MergeMode::Manual,
        filter_column: "不存在的列".to_owned(),
        filter_text: "x".to_owned(),
        ..Default::default()
    };
    let issues = preflight_for_destination(&[table], &options, false);
    assert!(
        issues.iter().any(|issue| issue.title == "筛选字段不存在"),
        "应报出筛选字段不存在的错误: {issues:?}"
    );
}

#[test]
fn database_preflight_skips_text_type_sampling() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(&dir, "mixed.csv", "值\n1\n文本\n");
    let issues = preflight_for_destination(&[table], &MergeOptions::default(), true);
    assert!(
        !issues.iter().any(|issue| issue.title == "字段类型混合"),
        "TEXT 目标不应为样本类型混合增加检查: {issues:?}"
    );
}

#[test]
fn xlsx_preflight_samples_only_data_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = make_workbook(&dir, "large-shape.xlsx", &[&["姓名"], &["张三"]]);
    let table = scan_workbook_sheet(&path, "Sheet1");
    let issues = preflight_for_destination(&[table], &MergeOptions::default(), false);
    assert!(
        issues.iter().any(|issue| issue.title == "输出规模"),
        "XLSX 预检查应正常完成: {issues:?}"
    );
}

#[test]
fn manual_merges_intersection_and_mapping_changes() {
    let dir = tempfile::tempdir().unwrap();
    let a = scan_csv(&dir, "a.csv", "姓名,年龄\n张三,30\n");
    let b = scan_csv(&dir, "b.csv", "姓名,城市\n张三,北京\n");

    let default_manual = merge_and_read(
        vec![a.clone(), b.clone()],
        MergeOptions {
            mode: MergeMode::Manual,
            ..Default::default()
        },
    );
    assert_eq!(default_manual[0], vec!["姓名", "年龄", "城市"]);

    let intersection = merge_and_read(
        vec![a.clone(), b.clone()],
        MergeOptions {
            mode: MergeMode::Intersection,
            ..Default::default()
        },
    );
    assert_eq!(intersection[0], vec!["姓名"]);

    let mut manual_a = a.clone();
    let mut manual_b = b.clone();
    manual_a.mappings[0].target_name = "人员".to_owned();
    manual_b.mappings[0].target_name = "人员".to_owned();
    let manual = merge_and_read(
        vec![manual_a, manual_b],
        MergeOptions {
            mode: MergeMode::Manual,
            ..Default::default()
        },
    );
    // 手动映射包含所有启用的映射列；两张表的“姓名”都映射到了“人员”
    assert_eq!(manual[0], vec!["人员", "年龄", "城市"]);
    assert_eq!(manual.len(), 3, "表头 + 2 行数据");
    assert!(manual.iter().any(|row| row[0] == "张三"));
}

#[test]
fn batch_rename_same_field_across_tables() {
    let dir = tempfile::tempdir().unwrap();
    let a = scan_csv(&dir, "a.csv", "姓名,金额\n张三,100\n");
    let b = scan_csv(&dir, "b.csv", "姓名,金额\n李四,200\n");
    let c = scan_csv(&dir, "c.csv", "姓名,金额,备注\n王五,300,ok\n");
    let d = scan_csv(&dir, "d.csv", "姓名\n赵六\n");

    // 模拟字段映射工作区的批量动作：把所有表中“金额”这个来源字段全部映射到“合同金额”
    // （不含该字段的表不受影响）
    let tables: Vec<SourceTable> = vec![a, b, c, d]
        .into_iter()
        .map(|mut table| {
            for mapping in &mut table.mappings {
                if mapping.source_name == "金额" {
                    mapping.target_name = "合同金额".to_owned();
                }
            }
            table
        })
        .collect();

    let rows = merge_and_read(
        tables,
        MergeOptions {
            mode: MergeMode::Manual,
            ..Default::default()
        },
    );
    assert_eq!(
        rows[0],
        vec!["姓名", "合同金额", "备注"],
        "同名来源字段应统一改名"
    );
    let data: Vec<Vec<String>> = rows[1..].to_vec();
    let amount_col = rows[0].iter().position(|h| h == "合同金额").unwrap();
    assert!(data
        .iter()
        .any(|row| row[0] == "张三" && row.get(amount_col).map(String::as_str) == Some("100")));
    assert!(data
        .iter()
        .any(|row| row[0] == "李四" && row.get(amount_col).map(String::as_str) == Some("200")));
    assert!(data
        .iter()
        .any(|row| row[0] == "王五" && row.get(amount_col).map(String::as_str) == Some("300")));
    // 不含“金额”字段的表不改动、也不补空列
    let zhao = data.iter().find(|row| row[0] == "赵六").unwrap();
    assert_eq!(zhao.get(amount_col).map(String::as_str).unwrap_or(""), "");
}

#[test]
fn multiline_header_renamed_to_plain_header_merges_into_one_column() {
    let dir = tempfile::tempdir().unwrap();
    let wrapped = scan_csv(&dir, "wrapped.csv", "\"客户\n姓名\",金额\n张三,100\n");
    let plain = scan_csv(&dir, "plain.csv", "客户姓名,金额\n李四,200\n");
    let mut wrapped = wrapped;
    wrapped.mappings[0].target_name = "客户姓名".to_owned();

    let rows = merge_and_read(
        vec![wrapped, plain],
        MergeOptions {
            mode: MergeMode::Manual,
            ..Default::default()
        },
    );
    assert_eq!(rows[0], vec!["客户姓名", "金额"]);
    assert_eq!(rows[1], vec!["张三", "100"]);
    assert_eq!(rows[2], vec!["李四", "200"]);
}

#[test]
fn xlsx_centered_title_does_not_overwrite_left_header_columns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("centered-title.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.write_string(0, 2, "报表标题").unwrap();
    for (column, name) in ["first", "second", "third"].iter().enumerate() {
        sheet.write_string(1, column as u16, *name).unwrap();
    }
    sheet.write_string(2, 0, "A").unwrap();
    sheet.write_string(2, 1, "B").unwrap();
    sheet.write_string(2, 2, "C").unwrap();
    workbook.save(&path).unwrap();

    let mut workbook: Xlsx<BufReader<File>> = open_workbook(&path).unwrap();
    let mut rows = Vec::new();
    for_each_xlsx_row(&mut workbook, "Sheet1", 1, Some(2), |row| {
        rows.push(row.iter().map(Data::to_string).collect::<Vec<_>>());
        Ok(())
    })
    .unwrap();
    assert_eq!(rows[0], vec!["first", "second", "third"]);
    assert_eq!(rows[1], vec!["A", "B", "C"]);
}

#[test]
fn source_metadata_does_not_overwrite_same_named_input_column() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(&dir, "source.csv", "来源文件,值\n原始,1\n");
    let rows = merge_and_read(
        vec![table],
        MergeOptions {
            include_source_file: true,
            ..Default::default()
        },
    );
    assert_eq!(rows[0], vec!["来源文件", "值", "_来源文件2"]);
    assert_eq!(rows[1], vec!["原始", "1", "source.csv"]);
}

#[test]
fn merged_preview_applies_transforms_filter_and_deduplication() {
    let dir = tempfile::tempdir().unwrap();
    let mut table = scan_csv(&dir, "source.csv", "name\n A \n A \n B \n");
    table.mappings[0].transform = TransformOp::Trim;
    let options = MergeOptions {
        deduplicate: true,
        filter_column: "name".to_owned(),
        filter_text: "A".to_owned(),
        ..Default::default()
    };
    let preview = preview_merged(&[table.clone()], &options, 5).unwrap();
    let output = merge_and_read(vec![table], options);
    assert_eq!(preview.groups[0].rows, vec![vec!["A"]]);
    assert_eq!(output[1..], preview.groups[0].rows);
}

/// 执行合并并读回原始单元格，用于断言单元格类型。
fn merge_and_read_cells(tables: Vec<SourceTable>, options: MergeOptions) -> Vec<Vec<Data>> {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("合并结果.xlsx");
    let cancel = AtomicBool::new(false);
    merge_tables(&tables, &options, &output, &|_, _, _| {}, &cancel)
        .unwrap()
        .expect("合并应成功");
    let mut workbook = open_workbook_auto(&output).unwrap();
    let range = workbook.worksheet_range("合并结果_001").unwrap();
    range.rows().map(<[Data]>::to_vec).collect()
}

#[test]
fn csv_title_row_above_header_passes_preflight() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(
        &dir,
        "title.csv",
        "2026年销售报表\n姓名,金额,城市\n张三,12,北京\n李四,15\n",
    );
    assert_eq!(table.header_row, 2);
    let issues = preflight_for_destination(&[table], &MergeOptions::default(), false);
    assert!(
        !issues
            .iter()
            .any(|issue| matches!(issue.level, crate::inspect::IssueLevel::Error)),
        "标题行和省略的末尾空字段不应阻止合并: {issues:?}"
    );
}

#[test]
fn csv_rows_wider_than_header_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(
        &dir,
        "wide.csv",
        "姓名,金额\n张三,12\n李四,15,\n王五,18\n赵六,20,多余\n",
    );
    assert_eq!(table.headers, vec!["姓名", "金额"]);
    let issues = preflight_for_destination(&[table], &MergeOptions::default(), false);
    let warning = issues
        .iter()
        .find(|issue| issue.title == "CSV 数据列多于表头")
        .expect("超出表头的非空数据应提醒");
    assert!(warning.detail.contains("1 行"), "{}", warning.detail);
    assert!(warning.detail.contains("第 5 行"), "{}", warning.detail);
}

#[test]
fn transforms_keep_numbers_and_dates_typed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("typed.xlsx");
    let mut workbook = Workbook::new();
    let worksheet = workbook.add_worksheet();
    worksheet.write_string(0, 0, "金额").unwrap();
    worksheet.write_string(0, 1, "日期").unwrap();
    worksheet.write_string(0, 2, "名称").unwrap();
    worksheet.write_number(1, 0, 12.5).unwrap();
    let date = ExcelDateTime::from_ymd(2024, 1, 15).unwrap();
    worksheet
        .write_datetime_with_format(1, 1, &date, &Format::new().set_num_format("yyyy-mm-dd"))
        .unwrap();
    worksheet.write_string(1, 2, " ab ").unwrap();
    workbook.save(&path).unwrap();

    let mut table = scan_workbook_sheet(&path, "Sheet1");
    table.mappings[0].transform = TransformOp::Trim;
    table.mappings[1].transform = TransformOp::Uppercase;
    table.mappings[2].transform = TransformOp::Uppercase;
    let rows = merge_and_read_cells(vec![table], MergeOptions::default());
    assert_eq!(rows[1][0], Data::Float(12.5));
    assert!(matches!(rows[1][1], Data::DateTime(_)), "{:?}", rows[1][1]);
    assert_eq!(rows[1][2], Data::String("AB".to_owned()));
}

#[test]
fn intersection_mode_ignores_field_transforms() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = scan_csv(&dir, "a.csv", "name,city\nalice,paris\n");
    let b = scan_csv(&dir, "b.csv", "name,city\nbob,rome\n");
    a.mappings[0].transform = TransformOp::Uppercase;
    let options = MergeOptions {
        mode: MergeMode::Intersection,
        ..Default::default()
    };
    let preview = preview_merged(&[a.clone(), b.clone()], &options, 5).unwrap();
    let rows = merge_and_read(vec![a, b], options);
    assert_eq!(rows[1], vec!["alice", "paris"]);
    assert_eq!(preview.groups[0].rows, vec![vec!["alice", "paris"]]);
}

#[test]
fn overlong_text_is_truncated_and_counted() {
    let dir = tempfile::tempdir().unwrap();
    let long = "中".repeat(40_000);
    let table = scan_csv(&dir, "long.csv", &format!("id,note\n1,{long}\n2,短\n"));
    let output = dir.path().join("out.xlsx");
    let summary = merge_tables(
        &[table],
        &MergeOptions::default(),
        &output,
        &|_, _, _| {},
        &AtomicBool::new(false),
    )
    .unwrap()
    .unwrap();
    assert_eq!(summary.rows, 2);
    assert_eq!(summary.truncated_cells, 1);
    let mut workbook = open_workbook_auto(&output).unwrap();
    let range = workbook.worksheet_range("合并结果_001").unwrap();
    match range.get_value((1, 1)) {
        Some(Data::String(value)) => assert_eq!(value.chars().count(), 32_767),
        other => panic!("超长文本应截断写出，得到 {other:?}"),
    }
}

#[test]
fn time_only_cells_stay_times() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("time.xlsx");
    let mut workbook = Workbook::new();
    let worksheet = workbook.add_worksheet();
    worksheet.write_string(0, 0, "打卡时间").unwrap();
    let time = ExcelDateTime::from_hms(8, 30, 0).unwrap();
    worksheet
        .write_datetime_with_format(1, 0, &time, &Format::new().set_num_format("hh:mm"))
        .unwrap();
    workbook.save(&path).unwrap();
    let table = scan_workbook_sheet(&path, "Sheet1");

    let preview =
        preview_merged(std::slice::from_ref(&table), &MergeOptions::default(), 5).unwrap();
    assert_eq!(preview.groups[0].rows, vec![vec!["08:30:00"]]);
    let rows = merge_and_read_cells(vec![table], MergeOptions::default());
    match &rows[1][0] {
        Data::DateTime(value) => {
            assert!((value.as_f64() - 8.5 / 24.0).abs() < 1e-9, "{value:?}")
        }
        other => panic!("时间应保持 DateTime 类型，得到 {other:?}"),
    }
}

#[test]
fn cancelled_row_stream_is_recognised_as_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(&dir, "c.csv", "id\n1\n2\n3\n");
    let cancel = AtomicBool::new(false);
    let error = crate::merge::stream_merged_cells(
        &[table],
        &MergeOptions::default(),
        &|_, _, _| {},
        &cancel,
        |_| {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(())
        },
    )
    .unwrap_err();
    assert!(crate::merge::is_cancelled(&error), "{error:#}");
}

#[test]
fn native_xls_and_xlsb_date_files_merge_without_type_loss() {
    for (extension, fixture) in [
        (
            "xls",
            include_str!("../../tests/fixtures/calamine/date.xls.hex"),
        ),
        (
            "xlsb",
            include_str!("../../tests/fixtures/calamine/date.xlsb.hex"),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(format!("date.{extension}"));
        std::fs::write(&path, hex::decode(fixture.trim()).unwrap()).unwrap();
        let mut table = scan_file(&path).unwrap().0.remove(0);
        // Treat the first fixture row as a header; verify the remaining original cells.
        table.header_row = 1;
        table.header_rows = 1;
        table.headers = vec!["日期".into(), "数值".into()];
        table.mappings = crate::model::make_default_mappings(&table.headers);
        let rows = merge_and_read_cells(vec![table], MergeOptions::default());
        assert_eq!(rows.len(), 3, "{extension}");
        assert_eq!(
            rows[0],
            [Data::String("日期".into()), Data::String("数值".into())]
        );
        match rows[1][0] {
            Data::DateTime(value) => assert_eq!(value.as_f64(), 44198.0),
            ref other => panic!("{extension}: date became {other:?}"),
        }
        assert_eq!(rows[1][1], Data::Float(16.0));
        assert_eq!(rows[2][1], Data::Float(17.0));
    }
}

#[test]
fn native_ods_file_preserves_iso_dates_and_durations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("date.ods");
    std::fs::write(
        &path,
        hex::decode(include_str!("../../tests/fixtures/calamine/date.ods.hex").trim()).unwrap(),
    )
    .unwrap();
    let mut table = scan_file(&path).unwrap().0.remove(0);
    table.header_row = 1;
    table.header_rows = 1;
    table.headers = vec!["日期".into()];
    table.mappings = crate::model::make_default_mappings(&table.headers);
    let rows = merge_and_read(vec![table], MergeOptions::default());
    assert_eq!(
        rows,
        vec![
            vec!["日期"],
            vec!["2021-01-01T10:10:10"],
            vec!["PT10H10M10S"],
            vec!["PT10H10M10.123456S"]
        ]
    );
}

#[test]
fn tsv_and_xlsm_inputs_use_the_same_output_pipeline() {
    let dir = tempfile::tempdir().unwrap();
    let tsv = scan_csv(&dir, "input.tsv", "id\tname\n001\t甲\n");
    let path = make_workbook(&dir, "input.xlsm", &[&["id", "name"], &["002", "乙"]]);
    let mut tables = vec![tsv];
    tables.extend(scan_file(&path).unwrap().0);
    assert_eq!(
        merge_and_read(tables, MergeOptions::default()),
        vec![vec!["id", "name"], vec!["001", "甲"], vec!["002", "乙"]]
    );
}

#[test]
fn fast_export_preserves_typed_values_and_default_options_compatibility() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("typed.xlsx");
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    for (index, name) in ["编号", "金额", "日期", "布尔", "时间"].iter().enumerate() {
        sheet.write_string(0, index as u16, *name).unwrap();
    }
    sheet
        .write_string(1, 0, "00123456789012345678901234567890")
        .unwrap();
    sheet.write_number(1, 1, -1.234567891e100).unwrap();
    let date = ExcelDateTime::from_ymd(2026, 10, 22)
        .unwrap()
        .and_hms(12, 34, 56.125)
        .unwrap();
    sheet
        .write_datetime_with_format(
            1,
            2,
            &date,
            &Format::new().set_num_format("yyyy-mm-dd hh:mm:ss.000"),
        )
        .unwrap();
    sheet.write_boolean(1, 3, true).unwrap();
    let time = ExcelDateTime::from_hms(3, 4, 5.375).unwrap();
    sheet
        .write_datetime_with_format(1, 4, &time, &Format::new().set_num_format("hh:mm:ss.000"))
        .unwrap();
    book.save(&path).unwrap();
    let tables = scan_file(&path).unwrap().0;
    let mut outputs = Vec::new();
    for fast in [false, true] {
        let output = dir.path().join(format!("out-{fast}.xlsx"));
        merge_tables(
            &tables,
            &MergeOptions {
                fast_xlsx: fast,
                ..Default::default()
            },
            &output,
            &|_, _, _| {},
            &AtomicBool::new(false),
        )
        .unwrap()
        .unwrap();
        outputs.push(
            open_workbook_auto(output)
                .unwrap()
                .worksheet_range("合并结果_001")
                .unwrap(),
        );
    }
    assert_eq!(outputs[0], outputs[1]);
    assert!(matches!(outputs[0].get((1, 0)), Some(Data::String(s)) if s.starts_with("001234")));
    assert!(matches!(outputs[0].get((1, 1)), Some(Data::Float(_))));
    assert!(matches!(outputs[0].get((1, 2)), Some(Data::DateTime(_))));
    assert_eq!(outputs[0].get((1, 3)), Some(&Data::Bool(true)));
    let mut old = serde_json::to_value(MergeOptions::default()).unwrap();
    old.as_object_mut().unwrap().remove("fast_xlsx");
    assert!(
        !serde_json::from_value::<MergeOptions>(old)
            .unwrap()
            .fast_xlsx
    );
}

#[test]
fn queued_export_discards_written_batches_on_a_late_input_error() {
    let dir = tempfile::tempdir().unwrap();
    let first = scan_csv(
        &dir,
        "first.csv",
        &format!("id,note\n{}", "001,甲\n".repeat(4097)),
    );
    let last = scan_csv(&dir, "last.csv", "id,note\n002,乙\n");
    std::fs::remove_file(&last.path).unwrap();
    let output = dir.path().join("existing.xlsx");
    std::fs::write(&output, b"preserve").unwrap();
    let error = merge_tables(
        &[first, last],
        &MergeOptions::default(),
        &output,
        &|_, _, _| {},
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("last.csv"));
    assert_eq!(std::fs::read(output).unwrap(), b"preserve");
}

#[test]
fn identity_mapping_preserves_empty_and_missing_fields() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(&dir, "ragged.csv", "id,note\n001,\n002\n003,ok,\n");
    let mut rows = Vec::new();
    crate::merge::stream_merged_rows(
        &[table],
        &MergeOptions::default(),
        false,
        &|_, _, _| {},
        &AtomicBool::new(false),
        |row| {
            rows.push(row);
            Ok(())
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        rows,
        [
            [Some("001".into()), Some(String::new())],
            [Some("002".into()), None],
            [Some("003".into()), Some("ok".into())],
        ]
    );
}

#[test]
fn scanned_xlsx_reuses_raw_rows_and_applies_current_rules() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replay.xlsx");
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet_with_constant_memory().unwrap();
    ws.write_string(2, 6, "标题").unwrap();
    ws.write_row(3, 3, ["id", "name", "flag"]).unwrap();
    ws.write_string(4, 4, " Alpha ").unwrap();
    ws.write_boolean(4, 5, true).unwrap();
    ws.write_string(6, 3, "007").unwrap();
    // The true left edge isn't visible even in the first 20 rows.
    ws.write_string(30, 2, "末行").unwrap();
    wb.save(&path).unwrap();
    let mut table = scan_file(&path).unwrap().0.remove(0);
    assert_eq!(table.headers.len(), 5);
    assert_eq!(table.headers[1], "id");
    assert_eq!(table.estimated_rows, 27);
    table.mappings[2].transform = TransformOp::Uppercase;
    let options = MergeOptions {
        output_order: vec!["name".into(), "id".into()],
        include_source_sheet: true,
        ..Default::default()
    };
    let serialized = serde_json::to_string(&table).unwrap();
    assert!(!serialized.contains("scanned_rows"));
    let uncached: SourceTable =
        crate::scan::refresh_saved_table(&serde_json::from_str(&serialized).unwrap()).unwrap();
    assert!(uncached.scanned_rows.is_none());
    let cached_rows = merge_and_read_cells(vec![table.clone()], options.clone());
    assert_eq!(cached_rows, merge_and_read_cells(vec![uncached], options));
    assert_eq!(cached_rows.len(), 4);
    assert_eq!(cached_rows[1][0], Data::String("ALPHA".into()));
    assert_eq!(cached_rows[2][1], Data::String("007".into()));
    assert_eq!(cached_rows[3][2], Data::String("末行".into()));
    if let Some(data) = &table.scanned_rows {
        data.invalidate();
        assert!(crate::scan::ScannedRows::get(&table).is_none());
    }
}

#[test]
fn changed_or_deleted_workbook_cannot_replay_old_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = make_workbook(&dir, "replace.xlsx", &[&["id"], &["old"]]);
    let table = scan_file(&path).unwrap().0.remove(0);
    make_workbook(&dir, "replace.xlsx", &[&["id"], &["new value"], &["more"]]);
    assert!(crate::scan::ScannedRows::get(&table).is_none());
    assert!(crate::scan::check_version(&table).is_err());
    let rows = merge_and_read(
        vec![crate::scan::refresh_saved_table(&table).unwrap()],
        MergeOptions::default(),
    );
    assert_eq!(rows[1], ["new value"]);
    assert_eq!(rows.len(), 3);
    std::fs::remove_file(&path).unwrap();
    assert!(crate::merge::stream_merged_cells(
        &[table],
        &MergeOptions::default(),
        &|_, _, _| {},
        &AtomicBool::new(false),
        |_| panic!("deleted workbook was replayed")
    )
    .is_err());
}

#[test]
fn changed_header_reuses_sheet_bounds_and_skips_new_header_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("headers.xlsx");
    let mut wb = Workbook::new();
    let sheet = wb.add_worksheet();
    sheet.write_string(1, 4, "报表").unwrap();
    sheet.write_row(2, 2, ["订单", "客户"]).unwrap();
    sheet.write_row(3, 2, ["编号", "名称"]).unwrap();
    sheet.write_row(4, 2, ["0007", "甲"]).unwrap();
    sheet.write_string(60, 1, "尾行").unwrap();
    wb.save(&path).unwrap();
    let table = scan_file(&path).unwrap().0.remove(0);
    let mut result = crate::scan::reload_tables(vec![(0, table.clone())], 2, 2);
    assert!(result.failures.is_empty());
    let reloaded = result.tables.remove(0).table;
    assert_eq!(reloaded.estimated_rows, 57);
    assert_eq!(reloaded.headers.len(), 4);
    assert_eq!(reloaded.headers[1], "订单 / 编号");
    if let Some(rows) = &table.scanned_rows {
        assert!(std::sync::Arc::ptr_eq(
            rows,
            reloaded.scanned_rows.as_ref().unwrap()
        ));
    }
    let rows = merge_and_read(vec![reloaded], MergeOptions::default());
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1][1], "0007");
    assert_eq!(rows[2][0], "尾行");
}

#[cfg(bundled_excelreader)]
#[test]
fn native_xlsx_preserves_late_text_and_sparse_coordinates_without_cache() {
    use crate::scan::MergeBook;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("稀疏混合列.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.write_row(4, 3, ["编号", "备注", "有效"]).unwrap();
    for r in 5..505 {
        sheet.write_number(r, 3, r).unwrap();
    }
    sheet.write_string(510, 3, "000007-C").unwrap();
    sheet.write_boolean(510, 5, true).unwrap();
    workbook.save(&path).unwrap();
    let mut table = scan_file(&path).unwrap().0.remove(0);
    assert_eq!(table.estimated_rows, 506);
    let name = table.sheet_name.as_str();
    let mut book = MergeBook::open(&path, [name].into_iter()).unwrap();
    assert!(matches!(book, MergeBook::Native { .. }));
    let mut seen = 0;
    let err = book
        .rows(name, 1, |_| {
            seen += 1;
            anyhow::bail!("提前结束")
        })
        .unwrap_err();
    assert_eq!(seen, 1);
    assert_eq!(err.to_string(), "提前结束");
    table.scanned_rows = None;
    let rows = merge_and_read_cells(vec![table], MergeOptions::default());
    assert_eq!(rows.len(), 502);
    assert_eq!(
        rows[501],
        [
            Data::String("000007-C".into()),
            Data::Empty,
            Data::Bool(true)
        ]
    );
}

#[cfg(bundled_excelreader)]
#[test]
fn unsupported_elapsed_time_falls_back_for_entire_workbook() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("时长.xlsx");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.write_string(0, 0, "工时").unwrap();
    sheet
        .write_number_with_format(1, 0, 1.5, &Format::new().set_num_format("[h]:mm:ss"))
        .unwrap();
    workbook.save(&path).unwrap();
    let table = scan_file(&path).unwrap().0.remove(0);
    let book =
        crate::scan::MergeBook::open(&path, [table.sheet_name.as_str()].into_iter()).unwrap();
    assert!(matches!(book, crate::scan::MergeBook::Classic(_)));
    assert_eq!(table.estimated_rows, 1);
}

#[test]
fn changed_inputs_are_blocked_before_and_after_preflight() {
    let dir = tempfile::tempdir().unwrap();
    let options = MergeOptions::default();
    let output = dir.path().join("keep.xlsx");
    std::fs::write(&output, b"keep").unwrap();
    for xlsx in [false, true] {
        let table = if xlsx {
            let path = make_workbook(&dir, "source.xlsx", &[&["id", "amount"], &["001", "500"]]);
            scan_file(&path).unwrap().0.remove(0)
        } else {
            scan_csv(&dir, "source.csv", "id,amount\n001,500\n")
        };
        let tables = std::slice::from_ref(&table);
        let errors = |db| {
            preflight_for_destination(tables, &options, db)
                .iter()
                .any(|i| i.level == crate::inspect::IssueLevel::Error)
        };
        assert!(!errors(false));
        if xlsx {
            make_workbook(&dir, "source.xlsx", &[&["amount", "id"], &["500", "001"]]);
        } else {
            std::fs::write(&table.path, "amount,id\n500,001\n").unwrap();
        }
        assert!(errors(true) && errors(false));
        assert!(preview_merged(tables, &options, 5).is_err());
        assert!(merge_tables(
            tables,
            &options,
            &output,
            &|_, _, _| {},
            &AtomicBool::new(false)
        )
        .is_err());
        assert_eq!(std::fs::read(&output).unwrap(), b"keep");
        let refreshed = crate::scan::refresh_saved_table(&table).unwrap();
        let preview = preview_merged(&[refreshed], &options, 5).unwrap();
        let id = preview.headers.iter().position(|v| v == "id").unwrap();
        assert_eq!(preview.groups[0].rows[0][id], "001");
    }
}

#[test]
fn repeated_header_names_and_late_csv_overflow() {
    let dir = tempfile::tempdir().unwrap();
    let table = scan_csv(
        &dir,
        "dup.csv",
        "姓名,电话,电话\n张三,住宅,手机\n李四,办公,家庭\n",
    );
    assert_eq!(table.header_row, 1);
    assert_eq!(table.headers, ["姓名", "电话", "电话_2"]);
    assert_eq!(
        merge_and_read(vec![table], MergeOptions::default())[1][0],
        "张三"
    );
    let source = format!("id,note\n{}10001,Bob,extra\n", "001,Alice\n".repeat(10_000));
    let table = scan_csv(&dir, "late.csv", &source);
    let output = dir.path().join("out.xlsx");
    let err = merge_tables(
        &[table],
        &MergeOptions::default(),
        &output,
        &|_, _, _| {},
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("10002"));
    assert!(!output.exists());
}

#[test]
fn markup_sheet_collisions_and_implicit_merged_columns() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("compat.xls");
    std::fs::write(&file,"<html><table id='Sheet2'><tr><td>name</td></tr><tr><td>Alice</td></tr></table><table><tr><td>name</td></tr><tr><td>Bob</td></tr></table></html>").unwrap();
    let (tables, _) = scan_file(&file).unwrap();
    assert_ne!(tables[0].sheet_name, tables[1].sheet_name);
    let rows = merge_and_read(tables, MergeOptions::default());
    assert_eq!(rows[1], ["Alice"]);
    assert_eq!(rows[2], ["Bob"]);
    std::fs::write(&file,r#"<?xml version="1.0"?><Workbook xmlns:ss="urn:schemas-microsoft-com:office:spreadsheet"><Worksheet ss:Name="Orders"><Table><Row><Cell><Data>dept</Data></Cell><Cell><Data>name</Data></Cell></Row><Row><Cell ss:MergeDown="2"><Data>IT</Data></Cell><Cell><Data>Alice</Data></Cell></Row><Row><Cell><Data>Bob</Data></Cell></Row><Row><Cell ss:Index="2"><Data>Ann</Data></Cell></Row></Table></Worksheet></Workbook>"#).unwrap();
    let rows = merge_and_read(scan_file(&file).unwrap().0, MergeOptions::default());
    assert_eq!(rows[2], ["", "Bob"]);
    assert_eq!(rows[3], ["", "Ann"]);
}

#[test]
fn filtering_matches_any_field_and_skips_empty_projections() {
    let dir = tempfile::tempdir().unwrap();
    let mut table = scan_csv(&dir, "names.csv", "id,name\n001,Alice\n002,Bob\n003,\n");
    for (exclude, expected) in [(false, "Alice"), (true, "Bob")] {
        let opts = MergeOptions {
            filter_text: "aLIce".into(),
            filter_exclude: exclude,
            ..Default::default()
        };
        let preview = preview_merged(std::slice::from_ref(&table), &opts, 5).unwrap();
        let rows = merge_and_read(vec![table.clone()], opts);
        assert_eq!(rows[1][1], expected);
        assert_eq!(&rows[1..], &preview.groups[0].rows);
        assert_eq!(rows.len(), if exclude { 3 } else { 2 });
    }
    table.mappings[0].enabled = false;
    let opts = MergeOptions {
        include_source_file: true,
        ..Default::default()
    };
    let preview = preview_merged(std::slice::from_ref(&table), &opts, 5).unwrap();
    assert_eq!(preview.groups[0].rows.len(), 2);
    let output = dir.path().join("names.xlsx");
    let summary = merge_tables(
        &[table],
        &opts,
        &output,
        &|_, _, _| {},
        &AtomicBool::new(false),
    )
    .unwrap()
    .unwrap();
    assert_eq!(summary.rows, 2);
}

#[test]
fn metadata_does_not_rescue_empty_intersection() {
    let dir = tempfile::tempdir().unwrap();
    let tables = [
        scan_csv(&dir, "a.csv", "id\n001\n"),
        scan_csv(&dir, "b.csv", "amount\n500\n"),
    ];
    let opts = MergeOptions {
        mode: MergeMode::Intersection,
        include_source_file: true,
        include_source_sheet: true,
        ..Default::default()
    };
    for db in [false, true] {
        assert!(preflight_for_destination(&tables, &opts, db)
            .iter()
            .any(|i| i.level == crate::inspect::IssueLevel::Error));
    }
}

#[test]
fn missing_directory_reports_a_discovery_error() {
    let dir = tempfile::tempdir().unwrap();
    let (paths, errors) = crate::scan::collect_folder(&dir.path().join("does-not-exist"));
    assert!(paths.is_empty());
    assert_eq!(errors.len(), 1);
}

#[test]
fn multiple_sheets_count_input_bytes_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("two.xlsx");
    let mut workbook = Workbook::new();
    for sheet in ["one", "two"] {
        let ws = workbook.add_worksheet();
        ws.set_name(sheet).unwrap();
        ws.write_string(0, 0, "id").unwrap();
        ws.write_string(1, 0, "001").unwrap();
    }
    workbook.save(&path).unwrap();
    let (mut tables, _) = scan_file(&path).unwrap();
    assert_eq!(tables.len(), 2);
    // Repeat selections to make double counting visible at one decimal place.
    tables = tables.iter().cycle().take(64).cloned().collect();
    let issues = preflight_for_destination(&tables, &MergeOptions::default(), true);
    let size = issues.iter().find(|i| i.title == "输入文件规模").unwrap();
    let mb = path.metadata().unwrap().len() as f64 / 1_048_576.0;
    assert!(size.detail.contains(&format!("{mb:.1} MB")));
}
