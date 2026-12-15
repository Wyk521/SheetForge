use super::{
    format_count,
    jobs::{self, Completed, Destination, Job, Output},
    merge_warnings,
    workspace::{self, Change},
    JobKind, SheetForge,
};
use crate::{
    model::{build_output_plan, MergeOptions, SourceTable},
    scan,
};
use calamine::{open_workbook_auto, Reader};
use cpui::Waker;
use std::{
    fs,
    time::{Duration, Instant},
};

fn table(directory: &std::path::Path, name: &str, content: &str) -> SourceTable {
    let path = directory.join(name);
    fs::write(&path, content).unwrap();
    scan::scan_file(&path).unwrap().0.remove(0)
}

#[test]
fn renaming_a_source_group_updates_the_output_plan() {
    let directory = tempfile::tempdir().unwrap();
    let mut tables = vec![
        table(directory.path(), "a.csv", "姓名,金额\n甲,100\n"),
        table(directory.path(), "b.csv", "客户,金额\n乙,200\n"),
    ];
    let mut options = MergeOptions::default();
    workspace::apply_fields(&mut tables, &mut options, &[(1, 0)], Change::Rename("姓名")).unwrap();
    assert_eq!(tables[1].mappings[0].target_name, "姓名");
    assert_eq!(
        build_output_plan(&tables, &options).headers,
        ["姓名", "金额"]
    );
}

#[test]
fn renaming_into_an_existing_target_is_rejected_without_changes() {
    let directory = tempfile::tempdir().unwrap();
    let mut tables = vec![table(directory.path(), "a.csv", "客户,金额\n甲,100\n")];
    let mut options = MergeOptions::default();
    let error =
        workspace::apply_fields(&mut tables, &mut options, &[(0, 0)], Change::Rename("金额"))
            .unwrap_err();
    assert!(error.to_string().contains("已有另一列映射到"), "{error}");
    assert_eq!(tables[0].mappings[0].target_name, "客户");
}

#[test]
fn applying_the_same_target_does_not_duplicate_an_ordered_column() {
    let directory = tempfile::tempdir().unwrap();
    let mut tables = vec![table(directory.path(), "a.csv", "客户,金额\n甲,100\n")];
    let mut options = MergeOptions {
        output_order: vec!["客户".into(), "金额".into()],
        ..MergeOptions::default()
    };
    workspace::apply_fields(&mut tables, &mut options, &[(0, 0)], Change::Rename("客户")).unwrap();
    assert_eq!(options.output_order, ["客户", "金额"]);
}

#[test]
fn native_output_job_writes_the_mapped_rows() {
    let directory = tempfile::tempdir().unwrap();
    let mut tables = vec![
        table(directory.path(), "a.csv", "姓名,金额\n甲,100\n"),
        table(directory.path(), "b.csv", "客户,金额\n乙,200\n"),
    ];
    let mut options = MergeOptions::default();
    workspace::apply_fields(&mut tables, &mut options, &[(1, 0)], Change::Rename("姓名")).unwrap();
    let output = directory.path().join("结果.xlsx");
    let job = Job::start(Waker::new(|| {}), {
        let tables = tables.clone();
        let options = options.clone();
        let output = output.clone();
        move |worker| {
            jobs::write_output(
                tables,
                options,
                Destination::Excel {
                    path: output,
                    overwrite: false,
                },
                worker,
            )
        }
    });
    let result = wait(job);
    match result.unwrap() {
        Completed::Output(Output::Excel(path, summary)) => {
            assert_eq!(path, output);
            assert_eq!((summary.rows, summary.sheets), (2, 1));
        }
        _ => panic!("unexpected output result"),
    }
    let mut workbook = open_workbook_auto(&output).unwrap();
    let range = workbook.worksheet_range("合并结果_001").unwrap();
    let rows: Vec<_> = range
        .rows()
        .map(|row| row.iter().map(|cell| cell.to_string()).collect::<Vec<_>>())
        .collect();
    assert_eq!(
        rows,
        [vec!["姓名", "金额"], vec!["甲", "100"], vec!["乙", "200"]]
    );
}

#[test]
fn excel_output_does_not_overwrite_a_file_created_after_preflight() {
    let directory = tempfile::tempdir().unwrap();
    let source = table(directory.path(), "data.csv", "客户,金额\n甲,100\n");
    let output = directory.path().join("结果.xlsx");
    assert!(!output.exists());
    fs::write(&output, b"another export").unwrap();

    let run = |overwrite| {
        let path = output.clone();
        let source = source.clone();
        let job = Job::start(Waker::new(|| {}), move |worker| {
            jobs::write_output(
                vec![source],
                MergeOptions::default(),
                Destination::Excel { path, overwrite },
                worker,
            )
        });
        wait(job)
    };
    let error = run(false).err().expect("the file may not be overwritten");
    assert!(error.to_string().contains("输出文件已出现"));
    assert_eq!(fs::read(&output).unwrap(), b"another export");
    assert!(matches!(
        run(true).unwrap(),
        Completed::Output(Output::Excel(_, _))
    ));
    assert!(open_workbook_auto(&output).is_ok());
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
}

#[test]
fn filters_follow_a_renamed_column_without_a_custom_order() {
    let directory = tempfile::tempdir().unwrap();
    let mut tables = vec![
        table(directory.path(), "a.csv", "金额\n100\n"),
        table(directory.path(), "b.csv", "金额\n200\n"),
    ];
    let mut options = MergeOptions {
        filter_column: "金额".into(),
        filter_text: "100".into(),
        ..MergeOptions::default()
    };
    workspace::apply_fields(&mut tables, &mut options, &[(0, 0)], Change::Rename("实收")).unwrap();
    assert_eq!(options.filter_column, "金额");
    workspace::apply_fields(&mut tables, &mut options, &[(1, 0)], Change::Rename("实收")).unwrap();
    assert_eq!(options.filter_column, "实收");
    assert!(options.output_order.is_empty());
    let preview = crate::inspect::preview_merged(&tables, &options, 5).unwrap();
    assert_eq!(preview.groups[0].rows, [["100"]]);
    assert!(preview.groups[1].rows.is_empty());
}

#[test]
fn restoring_a_field_validates_conflicts_and_restores_all_defaults() {
    let directory = tempfile::tempdir().unwrap();
    let mut tables = vec![table(directory.path(), "a.csv", "客户,金额\n甲,100\n")];
    let mut options = MergeOptions::default();
    tables[0].mappings[0].target_name = "姓名".into();
    tables[0].mappings[0].enabled = false;
    tables[0].mappings[0].transform = crate::model::TransformOp::Uppercase;
    tables[0].mappings[1].target_name = "客户".into();

    assert!(workspace::apply_fields(&mut tables, &mut options, &[(0, 0)], Change::Reset).is_err());
    assert_eq!(tables[0].mappings[0].target_name, "姓名");
    assert!(!tables[0].mappings[0].enabled);

    tables[0].mappings[1].target_name = "金额".into();
    workspace::apply_fields(&mut tables, &mut options, &[(0, 0)], Change::Reset).unwrap();
    assert_eq!(tables[0].mappings[0].target_name, "客户");
    assert!(tables[0].mappings[0].enabled);
    assert_eq!(
        tables[0].mappings[0].transform,
        crate::model::TransformOp::None
    );
}

#[test]
fn replace_workspace_resets_output_path_and_transient_state() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let table_b = table(dir_b.path(), "b.csv", "姓名,金额\n乙,200\n");

    let mut app = SheetForge::default();
    app.output_view.path = Some(dir_a.path().join("合并结果.xlsx"));
    app.output_view.show_checks = true;
    app.error = Some("旧错误".into());
    app.confirmation = Some(Destination::Excel {
        path: dir_a.path().join("旧输出.xlsx"),
        overwrite: false,
    });

    app.replace_workspace(vec![table_b], MergeOptions::default());
    assert_eq!(
        app.output_view.path,
        Some(dir_b.path().join("合并结果.xlsx"))
    );
    assert!(!app.output_view.show_checks);
    assert!(app.confirmation.is_none());
    assert!(app.error.is_none());
}

#[test]
fn read_sources_deduplicates_overlapping_folder_and_file_paths() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("dup.csv");
    fs::write(&file, "金额\n100\n").unwrap();

    let job = Job::start(Waker::new(|| {}), {
        let dir = directory.path().to_path_buf();
        let file = file.clone();
        move |worker| jobs::read_sources(vec![dir, file], worker)
    });
    match wait(job).unwrap() {
        Completed::Scan(tables, _, _) => assert_eq!(tables.len(), 1),
        _ => panic!("expected Completed::Scan"),
    }
}

#[test]
fn merge_warnings_preserves_existing_without_duplicates() {
    let mut warnings = vec!["表A 编码异常".to_owned()];
    merge_warnings(
        &mut warnings,
        vec!["表A 编码异常".to_owned(), "表B 表头为空".to_owned()],
    );
    assert_eq!(warnings, ["表A 编码异常", "表B 表头为空"]);
}

#[test]
fn runtime_is_reused_across_calls() {
    let first = jobs::runtime().unwrap();
    let second = jobs::runtime().unwrap();
    assert!(std::ptr::eq(first, second));
}

#[test]
fn close_requested_blocks_write_and_export_jobs() {
    use cpui::App;

    let mut app = SheetForge::default();
    let window = cpui::Window::named("main");
    app.job_kind = JobKind::Write;
    assert!(!app.close_requested(window));
    assert!(app.status.contains("保存"));

    app.job_kind = JobKind::Export;
    assert!(!app.close_requested(window));
    assert!(app.status.contains("输出"));

    app.job_kind = JobKind::Idle;
    assert!(app.close_requested(window));
}

#[test]
fn flat_shell_exposes_primary_workflow_and_bottom_merge_bar_immediately() {
    use cpui::{Context, Offscreen, Theme};

    let mut app = SheetForge::default();
    let mut target = Offscreen::new(1260.0, 820.0, 1.0).unwrap();
    let mut context = Context::new(Theme::light());
    context.frame(&mut target, &mut app);
    let labels: Vec<String> = context
        .accessibility()
        .nodes
        .into_iter()
        .filter_map(|(_, node)| node.label().map(str::to_owned))
        .collect();
    for expected in [
        "01 数据源",
        "02 合并规则",
        "03 输出预览",
        "数据库连接",
        "开始合并",
        "选择文件夹",
    ] {
        assert!(
            labels.iter().any(|label| label.contains(expected)),
            "missing flat UI control {expected:?} in {labels:?}"
        );
    }
    assert_eq!(format_count(0), "0");
    assert_eq!(format_count(12_400), "12,400");
    assert_eq!(format_count(1_048_575), "1,048,575");
}

#[test]
fn update_available_exposes_topbar_button_and_update_dialog() {
    use cpui::{Context, Offscreen, Theme};

    let mut app = SheetForge::default();
    app.update.available = Some(crate::updater::UpdateManifest {
        version: "0.9.0".into(),
        url: "https://jp.kun.show:8443/sheetforge/releases/0.9.0/SheetForge.exe".into(),
        sha256: "a".repeat(64),
        size: 9 * 1024 * 1024,
    });
    let mut target = Offscreen::new(1260.0, 820.0, 1.0).unwrap();
    let mut context = Context::new(Theme {
        motion: 0.0,
        ..Theme::light()
    });
    context.frame(&mut target, &mut app);
    let labels: Vec<String> = context
        .accessibility()
        .nodes
        .into_iter()
        .filter_map(|(_, node)| node.label().map(str::to_owned))
        .collect();
    assert!(
        labels.iter().any(|label| label.contains("发现 v0.9.0")),
        "missing update indicator button in {labels:?}"
    );
}

fn wait(job: Job<Completed>) -> anyhow::Result<Completed> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(result) = job.take_result() {
            return result;
        }
        if Instant::now() > deadline {
            job.cancel();
            anyhow::bail!("后台任务没有在测试时限内完成");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn automatic_check_obeys_settings_and_runs_once() {
    let settings: crate::config::AppSettings =
        serde_json::from_str(r#"{"check_updates":false}"#).unwrap();
    assert!(!super::UpdateState::default().should_check_on_startup(settings.check_updates));
    let mut enabled = super::UpdateState::default();
    assert!(enabled.should_check_on_startup(true));
    assert!(!enabled.should_check_on_startup(true));
}

#[test]
fn explicit_refresh_rebinds_columns_and_zero_rows_preserve_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let input = table(dir.path(), "source.csv", "id,name\n001,Alice\n");
    let target = dir.path().join("existing.xlsx");
    fs::write(&target, b"keep").unwrap();
    fs::write(&input.path, "name,id\nAlice,001\n").unwrap();
    let Completed::Source(preview, Some(table)) = jobs::source_preview(input, true).unwrap() else {
        panic!()
    };
    assert_eq!(preview.headers, ["name", "id"]);
    assert_eq!(preview.rows[0], ["Alice", "001"]);
    let options = MergeOptions {
        filter_text: "unmatched".into(),
        ..Default::default()
    };
    let path = target.clone();
    let job = Job::start(Waker::new(|| {}), move |worker| {
        jobs::write_output(
            vec![*table],
            options,
            Destination::Excel {
                path,
                overwrite: true,
            },
            worker,
        )
    });
    assert!(wait(job).is_err());
    assert_eq!(fs::read(target).unwrap(), b"keep");
}
