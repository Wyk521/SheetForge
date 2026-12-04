use super::{
    jobs::{self, Completed, Destination, Job, Output},
    workspace::{self, Change},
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
        move |worker| jobs::write_output(tables, options, Destination::Excel(output), worker)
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
