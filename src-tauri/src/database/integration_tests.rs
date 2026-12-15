//! Explicit PostgreSQL 17 tests. Missing configuration is a failure, never a skip.
use super::{engine::import_database, DatabaseImportRequest};
use crate::{
    merge::{merge_tables, CellValue},
    model::{MergeMode, MergeOptions, SourceTable, TransformOp},
    pg_import::{config::ConnectionProfile, postgres::connection},
    scan::scan_file,
};
use calamine::{open_workbook_auto, Data, Reader};
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};

static NEXT_SCHEMA: AtomicU64 = AtomicU64::new(0);

struct Database {
    profile: ConnectionProfile,
    password: String,
    schema: String,
    client: tokio_postgres::Client,
}

impl Database {
    async fn new() -> Self {
        let required = |name| {
            std::env::var(name)
                .expect("PostgreSQL integration environment is required; see tests/README.md")
        };
        let profile = ConnectionProfile {
            host: "127.0.0.1".into(),
            port: required("SHEETFORGE_TEST_POSTGRES_PORT").parse().unwrap(),
            database: required("SHEETFORGE_TEST_POSTGRES_DATABASE"),
            user: required("SHEETFORGE_TEST_POSTGRES_USER"),
            sslmode: "disable".into(),
        };
        let password = required("SHEETFORGE_TEST_POSTGRES_PASSWORD");
        let (client, _) = connection::connect(&profile, Some(&password))
            .await
            .unwrap();
        let version: String = client
            .query_one("SHOW server_version_num", &[])
            .await
            .unwrap()
            .get(0);
        assert_eq!(
            version.parse::<u32>().unwrap() / 10_000,
            17,
            "test PostgreSQL 17 explicitly"
        );
        let schema = format!(
            "sheetforge_dt_{}_{}",
            std::process::id(),
            NEXT_SCHEMA.fetch_add(1, Ordering::Relaxed)
        );
        client
            .batch_execute(&format!("CREATE SCHEMA {schema}"))
            .await
            .unwrap();
        Self {
            profile,
            password,
            schema,
            client,
        }
    }

    fn request(&self, table: &str, format: &str, if_exists: &str) -> DatabaseImportRequest {
        DatabaseImportRequest {
            profile_name: String::new(),
            password: None,
            remember_password: false,
            schema: self.schema.clone(),
            table: table.into(),
            if_exists: if_exists.into(),
            copy_format: format.into(),
            table_persistence: "logged".into(),
            empty_as_null: true,
            fast_mode: false,
        }
    }

    async fn import(
        &self,
        tables: Vec<SourceTable>,
        options: MergeOptions,
        request: DatabaseImportRequest,
    ) -> anyhow::Result<Option<super::DatabaseImportFinishedDto>> {
        import_database(
            tables,
            options,
            request,
            self.profile.clone(),
            Some(self.password.clone()),
            Arc::new(AtomicBool::new(false)),
            &|_, _, _| {},
        )
        .await
    }

    async fn cleanup(self) {
        self.client
            .batch_execute(&format!("DROP SCHEMA {} CASCADE", self.schema))
            .await
            .unwrap();
    }
}

fn run(future: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(future);
}

fn source(directory: &tempfile::TempDir, name: &str, content: &str) -> SourceTable {
    let path = directory.path().join(name);
    std::fs::write(&path, content).unwrap();
    scan_file(&path).unwrap().0.remove(0)
}

#[test]
#[ignore = "requires an isolated PostgreSQL 17 service"]
fn postgres_integration_copy_formats_preserve_null_empty_and_escaping() {
    run(async {
        let db = Database::new().await;
        let dir = tempfile::tempdir().unwrap();
        let mut table = source(
            &dir,
            "input.csv",
            "id,note,missing\n001,\"中文\t反斜杠\\N\n第二行\",\"\"\n002,\n",
        );
        table.mappings[1].transform = TransformOp::Trim;
        let options = MergeOptions {
            include_source_sheet: true,
            ..Default::default()
        };
        for format in ["binary", "text"] {
            for nulls in [true, false] {
                let name = format!("copy_{format}_{nulls}");
                let mut request = db.request(&name, format, "abort");
                request.empty_as_null = nulls;
                request.table_persistence = "unlogged".into();
                request.fast_mode = true;
                let summary = db
                    .import(vec![table.clone()], options.clone(), request)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(summary.rows, 2);
                assert!(summary.copy_freeze);
                assert!(summary.bytes > 0 && summary.batches > 0);
                let rows = db
                    .client
                    .query(
                        &format!(
                            "SELECT id, note, missing, \"来源工作表\" FROM {}.{name} ORDER BY id",
                            db.schema
                        ),
                        &[],
                    )
                    .await
                    .unwrap();
                assert_eq!(rows[0].get::<_, String>(0), "001");
                assert_eq!(rows[0].get::<_, String>(1), "中文\t反斜杠\\N\n第二行");
                let empty = (!nulls).then(String::new);
                assert_eq!(rows[0].get::<_, Option<String>>(2), empty);
                assert_eq!(rows[1].get::<_, Option<String>>(1), empty);
                assert_eq!(rows[1].get::<_, Option<String>>(2), None);
                assert_eq!(rows[1].get::<_, String>(3), "CSV");
            }
        }
        db.cleanup().await;
    });
}

#[test]
#[ignore = "requires an isolated PostgreSQL 17 service"]
fn postgres_integration_typed_workbooks_match_xlsx_in_both_modes() {
    run(async {
        let db = Database::new().await;
        let dir = tempfile::tempdir().unwrap();
        let mut tables = Vec::new();
        for (name, id) in [("a", "001"), ("b", "002")] {
            let path = dir.path().join(format!("{name}.xlsx"));
            let mut workbook = Workbook::new();
            let sheet = workbook.add_worksheet();
            sheet.set_name("数据").unwrap();
            for (column, header) in [
                "id", "name", "amount", "date", "time", "flag", "missing", "long_id", name,
            ]
            .iter()
            .enumerate()
            {
                sheet.write_string(0, column as u16, *header).unwrap();
            }
            sheet.write_string(1, 0, id).unwrap();
            sheet.write_string(1, 1, " Alice ").unwrap();
            sheet.write_number(1, 2, 12.5).unwrap();
            sheet
                .write_datetime_with_format(
                    1,
                    3,
                    ExcelDateTime::from_ymd(2024, 1, 15)
                        .unwrap()
                        .and_hms(0, 0, if name == "b" { 0.875 } else { 0.0 })
                        .unwrap(),
                    &Format::new().set_num_format("yyyy-mm-dd"),
                )
                .unwrap();
            sheet
                .write_datetime_with_format(
                    1,
                    4,
                    ExcelDateTime::from_hms(8, 30, 15.125).unwrap(),
                    &Format::new().set_num_format("hh:mm:ss.000"),
                )
                .unwrap();
            sheet.write_boolean(1, 5, true).unwrap();
            sheet.write_string(1, 7, "9007199254740993").unwrap();
            sheet.write_string(1, 8, name).unwrap();
            workbook.save(&path).unwrap();
            let mut table = scan_file(&path).unwrap().0.remove(0);
            // These manual rules must be ignored by Intersection.
            table.mappings[1].transform = TransformOp::Uppercase;
            table.mappings[8].enabled = false;
            tables.push(table);
        }
        for (mode, label) in [
            (MergeMode::Manual, "manual"),
            (MergeMode::Intersection, "intersection"),
        ] {
            let options = MergeOptions {
                mode,
                include_source_file: true,
                include_source_sheet: true,
                output_order: [
                    "name",
                    "id",
                    "amount",
                    "date",
                    "time",
                    "flag",
                    "missing",
                    "long_id",
                    "来源文件",
                    "来源工作表",
                ]
                .map(String::from)
                .to_vec(),
                ..Default::default()
            };
            let path = dir.path().join(format!("out_{label}.xlsx"));
            merge_tables(
                &tables,
                &options,
                &path,
                &|_, _, _| {},
                &AtomicBool::new(false),
            )
            .unwrap()
            .unwrap();
            let range = open_workbook_auto(&path)
                .unwrap()
                .worksheet_range("合并结果_001")
                .unwrap();
            let expected_name = if mode == MergeMode::Manual {
                "ALICE"
            } else {
                " Alice "
            };
            for (index, row) in range.rows().skip(1).enumerate() {
                assert_eq!(row[0], Data::String(expected_name.into()));
                assert_eq!(row[1], Data::String(format!("{:03}", index + 1)));
                assert!(matches!(row[2], Data::Float(v) if v == 12.5));
                assert!(matches!(row[3], Data::DateTime(_)));
                assert!(matches!(row[4], Data::DateTime(_)));
                assert_eq!(row[5], Data::Bool(true));
                assert_eq!(row[6], Data::Empty);
                assert_eq!(row[7], Data::String("9007199254740993".into()));
            }
            let expected = range
                .rows()
                .skip(1)
                .map(|row| {
                    row.iter()
                        .map(|value| {
                            CellValue::from_calamine(value)
                                .copy_text(false)
                                .map(|v| v.into_owned())
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            assert_eq!(expected[0][3].as_deref(), Some("2024-01-15"));
            assert_eq!(expected[1][3].as_deref(), Some("2024-01-15 00:00:00.875"));
            assert_eq!(expected[0][4].as_deref(), Some("08:30:15.125"));
            for format in ["binary", "text"] {
                let name = format!("{label}_{format}");
                let summary = db
                    .import(
                        tables.clone(),
                        options.clone(),
                        db.request(&name, format, "abort"),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(summary.rows, 2);
                let rows = db
                    .client
                    .query(
                        &format!("SELECT * FROM {}.{name} ORDER BY id", db.schema),
                        &[],
                    )
                    .await
                    .unwrap();
                let actual = rows
                    .iter()
                    .map(|row| {
                        (0..row.len())
                            .map(|column| row.get::<_, Option<String>>(column))
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>();
                assert_eq!(
                    actual, expected,
                    "{label} {format}: typed file semantics must match XLSX"
                );
            }
        }
        db.cleanup().await;
    });
}

#[test]
#[ignore = "requires an isolated PostgreSQL 17 service"]
fn postgres_integration_processed_rows_match_xlsx_and_append() {
    run(async {
        let db = Database::new().await;
        let dir = tempfile::tempdir().unwrap();
        let mut a = source(&dir, "a.csv", "id,name\n001, a \n001, a \n002,b\n");
        let mut b = source(&dir, "b.csv", "id,name\n003, c \n");
        for table in [&mut a, &mut b] {
            table.mappings[1].transform = TransformOp::Uppercase;
        }
        let tables = vec![a, b];
        let options = MergeOptions {
            deduplicate: true,
            filter_column: "name".into(),
            filter_text: "B".into(),
            filter_exclude: true,
            include_source_file: true,
            include_source_sheet: true,
            output_order: vec![
                "name".into(),
                "来源工作表".into(),
                "id".into(),
                "来源文件".into(),
            ],
            ..Default::default()
        };
        let path = dir.path().join("out.xlsx");
        merge_tables(
            &tables,
            &options,
            &path,
            &|_, _, _| {},
            &AtomicBool::new(false),
        )
        .unwrap()
        .unwrap();
        let mut workbook = open_workbook_auto(&path).unwrap();
        let range = workbook.worksheet_range("合并结果_001").unwrap();
        let expected = range
            .rows()
            .skip(1)
            .map(|row| row.iter().map(Data::to_string).collect::<Vec<_>>())
            .collect::<Vec<_>>();
        for format in ["binary", "text"] {
            let summary = db
                .import(
                    tables.clone(),
                    options.clone(),
                    db.request(format, format, "abort"),
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(summary.rows, expected.len() as u64);
            let rows = db
                .client
                .query(
                    &format!("SELECT * FROM {}.{format} ORDER BY id", db.schema),
                    &[],
                )
                .await
                .unwrap();
            let actual = rows
                .iter()
                .map(|row| {
                    (0..row.len())
                        .map(|column| row.get::<_, String>(column))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            assert_eq!(
                actual, expected,
                "both adapters consume identical processed cells"
            );
            let appended = db
                .import(
                    tables.clone(),
                    options.clone(),
                    db.request(format, format, "append"),
                )
                .await
                .unwrap()
                .unwrap();
            assert!(!appended.copy_freeze);
            let count: i64 = db
                .client
                .query_one(&format!("SELECT count(*) FROM {}.{format}", db.schema), &[])
                .await
                .unwrap()
                .get(0);
            assert_eq!(count, 2 * expected.len() as i64);
        }
        db.cleanup().await;
    });
}

#[test]
#[ignore = "requires an isolated PostgreSQL 17 service"]
fn postgres_integration_append_validation_and_truncate_rollback() {
    run(async {
        let db = Database::new().await;
        let dir = tempfile::tempdir().unwrap();
        let table = source(&dir, "input.csv", "id,note\n001,hello\n");
        for (name, definition) in [
            ("wrong_type", "id INTEGER, note TEXT"),
            ("missing", "id TEXT"),
            ("required", "id TEXT, note TEXT, extra TEXT NOT NULL"),
        ] {
            db.client
                .batch_execute(&format!(
                    "CREATE TABLE {}.{name} ({definition}); INSERT INTO {}.{name} VALUES ({})",
                    db.schema,
                    db.schema,
                    if name == "wrong_type" {
                        "99, 'old'"
                    } else if name == "missing" {
                        "'old'"
                    } else {
                        "'old', 'old', 'old'"
                    }
                ))
                .await
                .unwrap();
            for mode in ["append", "truncate"] {
                let error = db
                    .import(
                        vec![table.clone()],
                        MergeOptions::default(),
                        db.request(name, "binary", mode),
                    )
                    .await
                    .err()
                    .expect("invalid append must fail");
                assert!(error.to_string().contains("append"), "{error:#}");
                let count: i64 = db
                    .client
                    .query_one(&format!("SELECT count(*) FROM {}.{name}", db.schema), &[])
                    .await
                    .unwrap()
                    .get(0);
                assert_eq!(count, 1, "failed validation rolls back any truncate");
            }
        }
        db.cleanup().await;
    });
}

#[test]
#[ignore = "requires an isolated PostgreSQL 17 service"]
fn postgres_integration_identity_columns_are_generated_when_omitted() {
    run(async {
        let db = Database::new().await;
        let dir = tempfile::tempdir().unwrap();
        let table = source(&dir, "identity.csv", "name\nAlice\n");
        for (identity, clause) in [("always", "ALWAYS"), ("default", "BY DEFAULT")] {
            for format in ["binary", "text"] {
                for mode in ["append", "truncate"] {
                    let name = format!("identity_{identity}_{format}_{mode}");
                    db.client.batch_execute(&format!(
                        "CREATE TABLE {schema}.{name}(id bigint GENERATED {clause} AS IDENTITY PRIMARY KEY, name text);
                         INSERT INTO {schema}.{name}(name) VALUES ('keep')", schema = db.schema
                    )).await.unwrap();
                    let result = db
                        .import(
                            vec![table.clone()],
                            MergeOptions::default(),
                            db.request(&name, format, mode),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(result.rows, 1);
                    let rows = db
                        .client
                        .query(
                            &format!("SELECT id, name FROM {}.{name} ORDER BY id", db.schema),
                            &[],
                        )
                        .await
                        .unwrap();
                    assert_eq!(rows.len(), if mode == "append" { 2 } else { 1 });
                    let imported = rows.last().unwrap();
                    assert!(imported.get::<_, i64>(0) > 0);
                    assert_eq!(imported.get::<_, String>(1), "Alice");
                }
            }
        }
        db.cleanup().await;
    });
}

#[test]
#[ignore = "requires an isolated PostgreSQL 17 service"]
fn postgres_integration_copy_failure_rolls_back_replace_and_truncate() {
    run(async {
        let db = Database::new().await;
        let dir = tempfile::tempdir().unwrap();
        let table = source(&dir, "invalid.csv", "id,note\n001,invalid\0text\n");
        for format in ["binary", "text"] {
            for mode in ["replace", "truncate"] {
                let name = format!("fail_{format}_{mode}");
                db.client.batch_execute(&format!("CREATE TABLE {}.{name} (id TEXT, note TEXT); INSERT INTO {}.{name} VALUES ('old', 'keep')", db.schema, db.schema)).await.unwrap();
                assert!(db
                    .import(
                        vec![table.clone()],
                        MergeOptions::default(),
                        db.request(&name, format, mode)
                    )
                    .await
                    .is_err());
                let rows = db
                    .client
                    .query(&format!("SELECT id, note FROM {}.{name}", db.schema), &[])
                    .await
                    .unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].get::<_, String>(0), "old");
                assert_eq!(rows[0].get::<_, String>(1), "keep");
            }
        }
        db.cleanup().await;
    });
}

#[test]
#[ignore = "requires an isolated PostgreSQL 17 service"]
fn postgres_integration_cancel_after_copy_batch_rolls_back_and_can_retry() {
    run(async {
        let db = Database::new().await;
        let dir = tempfile::tempdir().unwrap();
        let table = source(&dir, "input.csv", "id,note\n001,hello\n002,world\n");
        for format in ["binary", "text"] {
            db.client.batch_execute(&format!("CREATE TABLE {}.{format} (id TEXT, note TEXT); INSERT INTO {}.{format} VALUES ('old', 'keep')", db.schema, db.schema)).await.unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            let observed = AtomicBool::new(false);
            let emit = |rows, _, _| {
                if rows > 0 {
                    observed.store(true, Ordering::Relaxed);
                    cancel.store(true, Ordering::Relaxed);
                }
            };
            let result = import_database(
                vec![table.clone()],
                MergeOptions::default(),
                db.request(format, format, "truncate"),
                db.profile.clone(),
                Some(db.password.clone()),
                cancel.clone(),
                &emit,
            )
            .await
            .unwrap();
            assert!(
                observed.load(Ordering::Relaxed),
                "cancel after data reached COPY"
            );
            assert!(result.is_none());
            let rows = db
                .client
                .query(&format!("SELECT id FROM {}.{format}", db.schema), &[])
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].get::<_, String>(0), "old");
            let result = db
                .import(
                    vec![table.clone()],
                    MergeOptions::default(),
                    db.request(format, format, "truncate"),
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(result.rows, 2);
        }
        db.cleanup().await;
    });
}

#[test]
#[ignore = "requires an isolated PostgreSQL 17 service"]
fn postgres_integration_cancel_while_server_finishes_copy_rolls_back() {
    run(async {
        let db = Database::new().await;
        let dir = tempfile::tempdir().unwrap();
        let table = source(&dir, "input.csv", "name\nAlice\n");
        db.client
            .batch_execute(&format!(
                "CREATE FUNCTION {}.slow_insert() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN PERFORM pg_sleep(1); RETURN NEW; END $$",
                db.schema
            ))
            .await
            .unwrap();
        for format in ["binary", "text"] {
            for mode in ["append", "truncate"] {
                let name = format!("slow_{format}_{mode}");
                db.client
                    .batch_execute(&format!(
                        "CREATE TABLE {schema}.{name}(name text);
                     INSERT INTO {schema}.{name} VALUES ('keep');
                     CREATE TRIGGER slow_insert BEFORE INSERT ON {schema}.{name}
                     FOR EACH ROW EXECUTE FUNCTION {schema}.slow_insert()",
                        schema = db.schema
                    ))
                    .await
                    .unwrap();
                let cancel = Arc::new(AtomicBool::new(false));
                let import = import_database(
                    vec![table.clone()],
                    MergeOptions::default(),
                    db.request(&name, format, mode),
                    db.profile.clone(),
                    Some(db.password.clone()),
                    cancel.clone(),
                    &|_, _, _| {},
                );
                let observe_and_cancel = async {
                    tokio::time::timeout(std::time::Duration::from_secs(10), async {
                        let query = format!("COPY \"{}\".\"{name}\"%", db.schema);
                        loop {
                            let waiting: bool = db.client.query_one(
                                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE query LIKE $1 AND wait_event = 'PgSleep')",
                                &[&query],
                            ).await.unwrap().get(0);
                            if waiting { break; }
                            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                        }
                        cancel.store(true, Ordering::Relaxed);
                    }).await.expect("COPY must reach the server trigger before cancellation");
                };
                let (result, ()) = futures_util::future::join(import, observe_and_cancel).await;
                assert!(
                    result.unwrap().is_none(),
                    "{format}/{mode} must cancel before commit"
                );
                let rows = db
                    .client
                    .query(&format!("SELECT name FROM {}.{name}", db.schema), &[])
                    .await
                    .unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].get::<_, String>(0), "keep");
            }
        }
        db.cleanup().await;
    });
}

#[test]
#[ignore = "requires an isolated PostgreSQL 17 service"]
fn postgres_integration_workbook_order_dedup_and_late_failure() {
    run(async {
        let db = Database::new().await;
        let dir = tempfile::tempdir().unwrap();
        let mut tables = Vec::new();
        for id in ["c", "b", "a", "d", "e"] {
            let path = dir.path().join(format!("{id}.xlsx"));
            let mut wb = Workbook::new();
            let sheet = wb.add_worksheet();
            sheet.write_row(0, 0, ["id", "note"]).unwrap();
            sheet.write_row(1, 0, [id, "中文\n\\N"]).unwrap();
            sheet.write_row(2, 0, ["same", "duplicate"]).unwrap();
            wb.save(&path).unwrap();
            tables.extend(scan_file(&path).unwrap().0);
        }
        db.client.batch_execute(&format!(
            "CREATE TABLE {}.ordered (seq BIGINT GENERATED ALWAYS AS IDENTITY, id TEXT, note TEXT)", db.schema
        )).await.unwrap();
        for format in ["binary", "text"] {
            for deduplicate in [false, true] {
                let options = MergeOptions {
                    deduplicate,
                    ..Default::default()
                };
                let out = db
                    .import(
                        tables.clone(),
                        options,
                        db.request("ordered", format, "truncate"),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                let ids: Vec<String> = db
                    .client
                    .query(
                        &format!("SELECT id FROM {}.ordered ORDER BY seq", db.schema),
                        &[],
                    )
                    .await
                    .unwrap()
                    .iter()
                    .map(|row| row.get(0))
                    .collect();
                assert_eq!(out.rows, ids.len() as u64);
                if deduplicate {
                    assert_eq!(ids, ["c", "same", "b", "a", "d", "e"]);
                } else {
                    assert_eq!(
                        ids,
                        ["c", "same", "b", "same", "a", "same", "d", "same", "e", "same"]
                    );
                }
            }
        }
        std::fs::remove_file(&tables.last().unwrap().path).unwrap();
        let failure = db
            .import(
                tables,
                MergeOptions::default(),
                db.request("ordered", "binary", "replace"),
            )
            .await;
        assert!(failure.is_err());
        let count: i64 = db
            .client
            .query_one(
                &format!("SELECT count(seq) FROM {}.ordered", db.schema),
                &[],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(count, 6);
        db.cleanup().await;
    });
}

#[test]
#[ignore = "only for a disposable cluster explicitly identified by SHEETFORGE_WAL_TEST_DATA"]
fn wal_setting_on_disposable_cluster() {
    let directory =
        std::fs::canonicalize(std::env::var("SHEETFORGE_WAL_TEST_DATA").unwrap()).unwrap();
    let profile = ConnectionProfile {
        host: "127.0.0.1".into(),
        port: std::env::var("SHEETFORGE_TEST_POSTGRES_PORT")
            .unwrap()
            .parse()
            .unwrap(),
        sslmode: "disable".into(),
        ..Default::default()
    };
    let password = std::env::var("SHEETFORGE_TEST_POSTGRES_PASSWORD").unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (client, _) = connection::connect(&profile, Some(&password)).await.unwrap();
        let show = async |statement: &str| {
            client.query_one(statement, &[]).await.unwrap().get::<_,String>(0)
        };
        let actual = show("SHOW data_directory").await;
        assert_eq!(std::fs::canonicalize(actual).unwrap(), directory);
        let before = show("SHOW wal_buffers").await;
        if before == "4MB" {
            client.batch_execute("SET ROLE pg_monitor").await.unwrap();
            let error = super::apply_wal_buffers(&client).await.unwrap_err();
            assert!(error.to_string().contains("权限不足"), "{error}");
            client.batch_execute("RESET ROLE").await.unwrap();
            let result = super::apply_wal_buffers(&client).await.unwrap();
            assert!(result.contains("重启"));
            assert_eq!(show("SHOW wal_buffers").await, before);
            assert_eq!(show("SELECT setting FROM pg_file_settings WHERE name='wal_buffers' AND sourcefile LIKE '%postgresql.auto.conf'").await,"64MB");
        } else {
            assert_eq!(before, "64MB");
            assert!(super::apply_wal_buffers(&client).await.unwrap().contains("未修改"));
        }
    });
}

#[test]
#[ignore = "requires an isolated PostgreSQL 17 service"]
fn postgres_integration_destructive_imports_reject_changed_and_empty_inputs() {
    run(async {
        let db = Database::new().await;
        let dir = tempfile::tempdir().unwrap();
        let target = format!("{}.guarded", db.schema);
        db.client.batch_execute(&format!("CREATE TABLE {target}(id text,note text); INSERT INTO {target} VALUES ('keep','original')")).await.unwrap();
        for mode in ["truncate", "replace"] {
            for format in ["binary", "text"] {
                for changed in [Some("note,id\nok,001\n"), Some(""), None] {
                    let table = source(&dir, "input.csv", "id,note\n001,ok\n");
                    let mut opts = MergeOptions::default();
                    if let Some(content) = changed {
                        std::fs::write(&table.path, content).unwrap();
                    } else {
                        opts.filter_text = "no match".into();
                    }
                    let err = db
                        .import(vec![table], opts, db.request("guarded", format, mode))
                        .await
                        .err()
                        .expect("must preserve original table");
                    assert!(
                        err.to_string().contains(if changed.is_some() {
                            "变化"
                        } else {
                            "回滚"
                        }),
                        "{err:#}"
                    );
                    let row = db
                        .client
                        .query_one(&format!("SELECT id,note FROM {target}"), &[])
                        .await
                        .unwrap();
                    assert_eq!(row.get::<_, String>(0), "keep");
                    assert_eq!(row.get::<_, String>(1), "original");
                }
            }
        }
        db.cleanup().await;
    });
}

#[test]
#[ignore = "requires an isolated PostgreSQL 17 service"]
fn postgres_integration_cancel_interrupts_pending_lock_before_unlock() {
    run(async {
        use std::time::Duration;
        let db = Database::new().await;
        let dir = tempfile::tempdir().unwrap();
        let table = source(&dir, "input.csv", "id\n001\n");
        let target = format!("{}.waiting", db.schema);
        db.client
            .batch_execute(&format!(
                "CREATE TABLE {target}(id text); INSERT INTO {target} VALUES ('keep')"
            ))
            .await
            .unwrap();
        db.client
            .batch_execute(&format!(
                "BEGIN; LOCK TABLE {target} IN ACCESS EXCLUSIVE MODE"
            ))
            .await
            .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let import = import_database(
            vec![table],
            MergeOptions::default(),
            db.request("waiting", "binary", "truncate"),
            db.profile.clone(),
            Some(db.password.clone()),
            cancel.clone(),
            &|_, _, _| {},
        );
        let observe = async {
            loop {
                let blocked:bool=db.client.query_one("SELECT EXISTS(SELECT 1 FROM pg_locks WHERE NOT granted AND relation=$1::text::regclass)",&[&target]).await.unwrap().get(0);
                if blocked {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            cancel.store(true, Ordering::Relaxed);
        };
        let (result, ()) = tokio::time::timeout(
            Duration::from_secs(6),
            futures_util::future::join(import, observe),
        )
        .await
        .expect("cancel must complete while lock is held");
        assert!(result.unwrap().is_none());
        db.client.batch_execute("ROLLBACK").await.unwrap();
        let row = db
            .client
            .query_one(&format!("SELECT id FROM {target}"), &[])
            .await
            .unwrap();
        assert_eq!(row.get::<_, String>(0), "keep");
        db.cleanup().await;
    });
}
