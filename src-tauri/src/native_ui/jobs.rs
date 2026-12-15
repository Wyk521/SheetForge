use crate::{
    config::{self, MergeScheme},
    database::{self, DatabaseImportRequest, DatabaseProfilesDto},
    inspect::{self, CheckIssue, MergedPreview, PreviewTable},
    merge,
    model::{MergeOptions, SourceTable},
    pg_import::config::ConnectionProfile,
    scan::{self, TablesReloadedDto},
};
use anyhow::{anyhow, bail, Context, Result};
use cpui::Waker;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DialogKind {
    OpenFiles,
    OpenFolder,
    OpenScheme,
    SaveScheme,
    SaveExcel,
    SaveReport,
}

pub(super) struct FilePicker {
    pub kind: DialogKind,
    receiver: mpsc::Receiver<Option<Vec<PathBuf>>>,
}

impl FilePicker {
    pub fn start(
        kind: DialogKind,
        waker: Waker,
        pick: impl FnOnce() -> Option<Vec<PathBuf>> + Send + 'static,
    ) -> Self {
        let (tx, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(pick))
                .ok()
                .flatten();
            let _ = tx.send(result);
            waker.wake();
        });
        Self { kind, receiver }
    }

    pub fn take_result(&self) -> Option<Option<Vec<PathBuf>>> {
        match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(None),
        }
    }
}

pub(super) fn open_files_dialog(extensions: &'static [&'static str]) -> Option<Vec<PathBuf>> {
    rfd::FileDialog::new()
        .set_title("选择表格文件")
        .add_filter("表格", extensions)
        .pick_files()
}

pub(super) fn open_folder_dialog() -> Option<Vec<PathBuf>> {
    rfd::FileDialog::new()
        .set_title("选择表格所在的文件夹")
        .pick_folder()
        .map(|path| vec![path])
}

pub(super) fn open_scheme_dialog() -> Option<Vec<PathBuf>> {
    rfd::FileDialog::new()
        .set_title("打开合并方案")
        .add_filter("合并方案", &["json"])
        .pick_file()
        .map(|path| vec![path])
}

pub(super) fn save_scheme_dialog() -> Option<Vec<PathBuf>> {
    rfd::FileDialog::new()
        .set_title("保存合并方案")
        .set_file_name("合并方案.json")
        .add_filter("合并方案", &["json"])
        .save_file()
        .map(|path| vec![path])
}

pub(super) fn save_excel_dialog(current: Option<PathBuf>) -> Option<Vec<PathBuf>> {
    let mut dialog = rfd::FileDialog::new()
        .set_title("保存合并后的 Excel 文件")
        .set_file_name("合并结果.xlsx")
        .add_filter("Excel 文件", &["xlsx"]);
    if let Some(path) = current {
        if let Some(directory) = path.parent().filter(|dir| dir.is_dir()) {
            dialog = dialog.set_directory(directory);
        }
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            if !name.is_empty() {
                dialog = dialog.set_file_name(name);
            }
        }
    }
    dialog.save_file().map(|path| vec![path])
}

pub(super) fn save_report_dialog() -> Option<Vec<PathBuf>> {
    rfd::FileDialog::new()
        .set_title("导出检查报告")
        .set_file_name("合并检查报告.txt")
        .add_filter("文本报告", &["txt"])
        .save_file()
        .map(|path| vec![path])
}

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
    Excel {
        path: PathBuf,
        overwrite: bool,
    },
    Postgres {
        request: Box<DatabaseImportRequest>,
        profile: ConnectionProfile,
    },
}

impl Destination {
    pub fn is_postgres(&self) -> bool {
        matches!(self, Self::Postgres { .. })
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
    Source(PreviewTable, Option<Box<SourceTable>>),
    Preview(MergedPreview),
    Check(Vec<CheckIssue>, Option<Destination>),
    Output(Output),
    OpenScheme(MergeScheme),
    SavedScheme,
    SavedReport(PathBuf),
    Profiles {
        profiles: DatabaseProfilesDto,
        selected: String,
        status: String,
        session_password: Option<String>,
    },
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
    let mut warnings = Vec::new();
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            let (found, errors) = scan::collect_folder(&path);
            files.extend(found);
            warnings.extend(errors);
        } else if scan::supported_file(&path) {
            files.push(path);
        }
    }
    let mut paths = files;
    paths.sort();
    paths.dedup();
    if paths.is_empty() {
        if !warnings.is_empty() {
            bail!("{}", warnings.join("\n"));
        }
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
    warnings.extend(result.warnings);
    Ok(Completed::Scan(result.tables, warnings, recent))
}

pub(super) fn source_preview(table: SourceTable, refresh: bool) -> Result<Completed> {
    if refresh {
        if let Some(rows) = &table.scanned_rows {
            rows.invalidate();
        }
        inspect::invalidate_source_preview(&table.path);
    }
    let refreshed = refresh
        .then(|| scan::refresh_saved_table(&table))
        .transpose()?
        .map(Box::new);
    let preview = inspect::preview_source(refreshed.as_deref().unwrap_or(&table), 30)?;
    Ok(Completed::Source(preview, refreshed))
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

pub(super) fn save_report(mut path: PathBuf, report: &str) -> Result<Completed> {
    if path.extension().is_none() {
        path.set_extension("txt");
    }
    std::fs::write(&path, report)
        .with_context(|| format!("无法保存检查报告 {}", path.display()))?;
    Ok(Completed::SavedReport(path))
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
        Destination::Excel { path, overwrite } => {
            config::append_log(&format!("开始合并 → {}", path.display()));
            write_excel(&tables, &options, &path, overwrite, &emit, &worker.cancel)
                .map(|result| result.map(|summary| Output::Excel(path, summary)))
        }
        Destination::Postgres { request, profile } => {
            config::append_log(&format!(
                "开始导入 PostgreSQL → {}.{}",
                request.schema, request.table
            ));
            runtime()?
                .block_on(database::import_database_with_profile(
                    tables,
                    options,
                    *request,
                    profile,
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

fn write_excel(
    tables: &[SourceTable],
    options: &MergeOptions,
    path: &Path,
    overwrite: bool,
    emit: &dyn Fn(u64, u64, String),
    cancel: &AtomicBool,
) -> Result<Option<merge::MergeSummary>> {
    let directory = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temporary = tempfile::Builder::new()
        .prefix(".sheetforge-")
        .tempfile_in(directory)
        .with_context(|| format!("无法在 {} 中创建临时文件", directory.display()))?
        .into_temp_path();
    let summary = merge::merge_tables(tables, options, &temporary, emit, cancel)
        .with_context(|| format!("无法导出至 {}", path.display()))?;
    if summary.is_none() || cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    for table in tables.iter().filter(|t| t.enabled) {
        scan::check_version(table)?;
    }
    if overwrite {
        if summary.is_some_and(|s| s.rows == 0) {
            bail!("没有可输出的数据行，已保留原文件。若需要仅含表头的文件，请另存到新路径。");
        }
        temporary
            .persist(path)
            .map_err(|error| error.error)
            .with_context(|| format!("无法替换 {}，请确认文件未被占用", path.display()))?;
    } else {
        temporary.persist_noclobber(path).map_err(|error| {
            if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                anyhow!(
                    "输出文件已出现，请重新导出并确认是否覆盖：{}",
                    path.display()
                )
            } else {
                error.error.into()
            }
        })?;
    }
    Ok(summary)
}

pub(super) fn runtime() -> Result<&'static tokio::runtime::Runtime> {
    static RUNTIME: OnceLock<std::result::Result<tokio::runtime::Runtime, String>> =
        OnceLock::new();
    match RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| error.to_string())
    }) {
        Ok(runtime) => Ok(runtime),
        Err(error) => Err(anyhow!("无法初始化异步运行时：{error}")),
    }
}
