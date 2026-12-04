use crate::{
    config::{self, MergeScheme},
    database::{self, DatabaseImportRequest, DatabaseProfilesDto},
    inspect::{self, CheckIssue, MergedPreview, PreviewTable},
    merge,
    model::{MergeOptions, SourceTable},
    scan::{self, TablesReloadedDto},
};
use anyhow::{anyhow, bail, Result};
use cpui::Waker;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
};

pub(super) struct Progress {
    pub fraction: f32,
    pub label: String,
}

pub(super) struct Job<T> {
    result: mpsc::Receiver<Result<T>>,
    progress: Arc<Mutex<Option<Progress>>>,
    cancel: Arc<AtomicBool>,
}

pub(super) struct Worker {
    waker: Waker,
    progress: Arc<Mutex<Option<Progress>>>,
    pub cancel: Arc<AtomicBool>,
}

impl<T: Send + 'static> Job<T> {
    pub fn start(waker: Waker, work: impl FnOnce(&Worker) -> Result<T> + Send + 'static) -> Self {
        let (tx, result) = mpsc::channel();
        let progress = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            waker,
            progress: progress.clone(),
            cancel: cancel.clone(),
        };
        std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&worker)))
                .unwrap_or_else(|_| Err(anyhow!("后台任务意外中止")));
            let _ = tx.send(outcome);
            worker.waker.wake();
        });
        Self {
            result,
            progress,
            cancel,
        }
    }

    pub fn progress(&self) -> Option<Progress> {
        self.progress.lock().ok()?.take()
    }

    pub fn take_result(&self) -> Option<Result<T>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(anyhow!("后台任务已断开"))),
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Worker {
    fn progress(&self, done: u64, total: u64, label: String) {
        if let Ok(mut progress) = self.progress.lock() {
            let wake = progress.is_none();
            *progress = Some(Progress {
                fraction: (done as f32 / total.max(1) as f32).clamp(0.0, 1.0),
                label,
            });
            drop(progress);
            if wake {
                self.waker.wake();
            }
        }
    }
}

pub(super) enum Destination {
    Excel(PathBuf),
    Postgres(DatabaseImportRequest),
}

impl Destination {
    pub fn is_postgres(&self) -> bool {
        matches!(self, Self::Postgres(_))
    }
}

pub(super) enum Output {
    Excel(PathBuf, merge::MergeSummary),
    Postgres(database::DatabaseImportFinishedDto),
    Cancelled,
}

pub(super) enum Completed {
    Scan(Vec<SourceTable>, Vec<String>, Option<PathBuf>),
    Reload(TablesReloadedDto),
    Source(PreviewTable),
    Preview(MergedPreview),
    Check(Vec<CheckIssue>, Option<Destination>),
    Output(Output),
    OpenScheme(MergeScheme),
    SavedScheme,
    Profiles(DatabaseProfilesDto, String, String),
    Status(String),
}

pub(super) fn read_sources(paths: Vec<PathBuf>, worker: &Worker) -> Result<Completed> {
    let recent = paths
        .first()
        .and_then(|path| {
            if path.is_dir() {
                Some(path.as_path())
            } else {
                path.parent()
            }
        })
        .map(Path::to_path_buf);
    let paths: Vec<_> = paths
        .into_iter()
        .flat_map(|path| {
            if path.is_dir() {
                scan::collect_folder(&path)
            } else if scan::supported_file(&path) {
                vec![path]
            } else {
                Vec::new()
            }
        })
        .collect();
    if paths.is_empty() {
        bail!("没有找到支持的表格文件");
    }
    let result = scan::scan_paths(paths, |progress| {
        worker.progress(
            progress.done as u64,
            progress.total as u64,
            format!(
                "正在读取 {}/{} · {}",
                progress.done, progress.total, progress.name
            ),
        );
    });
    if let Some(path) = &recent {
        let mut settings = config::load_settings();
        config::remember(&mut settings.recent_folders, path.display().to_string());
        let _ = config::save_settings(&settings);
    }
    Ok(Completed::Scan(result.tables, result.warnings, recent))
}

pub(super) fn source_preview(table: SourceTable, refresh: bool) -> Result<Completed> {
    if refresh {
        inspect::invalidate_source_preview(&table.path);
    }
    Ok(Completed::Source(inspect::preview_source(&table, 30)?))
}

pub(super) fn save_scheme(
    path: &Path,
    tables: Vec<SourceTable>,
    options: MergeOptions,
) -> Result<Completed> {
    let scheme = MergeScheme {
        format_version: 1,
        name: path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        tables,
        options,
    };
    config::save_scheme(path, &scheme)?;
    remember_scheme(path);
    Ok(Completed::SavedScheme)
}

pub(super) fn open_scheme(path: &Path) -> Result<Completed> {
    let scheme = config::load_scheme(path)?;
    remember_scheme(path);
    Ok(Completed::OpenScheme(scheme))
}

fn remember_scheme(path: &Path) {
    let mut settings = config::load_settings();
    config::remember(&mut settings.recent_schemes, path.display().to_string());
    let _ = config::save_settings(&settings);
}

pub(super) fn write_output(
    tables: Vec<SourceTable>,
    options: MergeOptions,
    destination: Destination,
    worker: &Worker,
) -> Result<Completed> {
    let emit = |done, total, label| worker.progress(done, total, label);
    let result = match destination {
        Destination::Excel(output) => {
            config::append_log(&format!("开始合并 → {}", output.display()));
            merge::merge_tables(&tables, &options, &output, &emit, &worker.cancel)
                .map(|result| result.map(|summary| Output::Excel(output, summary)))
        }
        Destination::Postgres(request) => {
            config::append_log(&format!(
                "开始导入 PostgreSQL → {}.{}",
                request.schema, request.table
            ));
            runtime()?
                .block_on(database::import_database(
                    tables,
                    options,
                    request,
                    worker.cancel.clone(),
                    &emit,
                ))
                .map(|result| result.map(Output::Postgres))
        }
    };
    match result {
        Ok(result) => Ok(Completed::Output(result.unwrap_or(Output::Cancelled))),
        Err(error) if merge::is_cancelled(&error) => Ok(Completed::Output(Output::Cancelled)),
        Err(error) => Err(error),
    }
}

pub(super) fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?)
}
