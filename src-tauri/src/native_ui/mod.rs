mod grid;
mod jobs;
mod mapping;
mod output;
mod sources;
#[cfg(test)]
mod tests;
mod workspace;

use crate::{
    config,
    inspect::{self, CheckIssue, IssueLevel, MergedPreview, PreviewTable},
    model::{build_output_plan, MergeOptions, SourceTable},
    updater,
};
use cpui::{
    App, Bitmap, ButtonVariant, Color, Frame, IconName, Locale, Options, Rect, Shortcut, Theme, Ui,
    Window,
};
use jobs::{Completed, Destination, DialogKind, FilePicker, Job, Output};
use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
};

const EXTENSIONS: &[&str] = &["xlsx", "xlsm", "xls", "xlsb", "ods", "csv", "tsv"];
const RELEASES_PAGE: &str = "https://github.com/Wyk521/SheetForge/releases/latest";

pub(super) fn run() -> Result<(), cpui::Error> {
    let app = SheetForge {
        settings: config::load_settings(),
        ..SheetForge::default()
    };
    cpui::run(window_options(), app)
}

fn window_options() -> Options {
    let light = Theme {
        background: Color::hex(0xf3f6f5),
        surface: Color::hex(0xffffff),
        foreground: Color::hex(0x172927),
        muted: Color::hex(0xeaf1ee),
        muted_foreground: Color::hex(0x516764),
        border: Color::hex(0xd9e4df),
        secondary: Color::hex(0xeaf1ee),
        row_height: 35.0,
        ..Theme::light()
            .with_accent(Color::hex(0x176657))
            .with_font_size(14)
    };
    let dark = Theme {
        background: Color::hex(0x121e1d),
        surface: Color::hex(0x1b2a28),
        foreground: Color::hex(0xe5efec),
        muted: Color::hex(0x233532),
        muted_foreground: Color::hex(0xa1b9b3),
        border: Color::hex(0x344845),
        secondary: Color::hex(0x263a36),
        row_height: 35.0,
        ..Theme::dark()
            .with_accent(Color::hex(0x287b69))
            .with_font_size(14)
    };
    let mut options = Options::new("SheetForge · 表格合并")
        .size(1260, 820)
        .min_size(940, 640)
        .locale(Locale::zh_cn());
    options.themes = (light, dark);
    options.icon = Bitmap::from_png(include_bytes!("../../icons/32x32.png")).ok();
    options
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Page {
    #[default]
    Sources,
    Mapping,
    Output,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum JobKind {
    #[default]
    Idle,
    Read,
    Write,
    Export,
}

enum UpdateTask {
    Check {
        silent: bool,
        rx: mpsc::Receiver<anyhow::Result<(updater::UpdateManifest, bool)>>,
    },
    Install {
        control: Arc<updater::DownloadControl>,
        progress: Arc<Mutex<(u64, u64)>>,
        rx: mpsc::Receiver<anyhow::Result<()>>,
    },
}

#[derive(Default)]
struct UpdateState {
    auto_checked: bool,
    task: Option<UpdateTask>,
    available: Option<updater::UpdateManifest>,
    status: String,
    error: Option<String>,
    progress: f32,
    downloaded: u64,
    total: u64,
}

impl UpdateState {
    fn should_check_on_startup(&mut self, enabled: bool) -> bool {
        !std::mem::replace(&mut self.auto_checked, true) && enabled
    }

    fn is_checking(&self) -> bool {
        matches!(self.task, Some(UpdateTask::Check { .. }))
    }

    fn is_installing(&self) -> bool {
        matches!(self.task, Some(UpdateTask::Install { .. }))
    }
}

#[derive(Default)]
struct SheetForge {
    page: Page,
    sources: Vec<SourceTable>,
    options: MergeOptions,
    headers: Vec<String>,
    source_view: sources::SourceView,
    mapping_view: mapping::MappingView,
    output_view: output::OutputView,
    source_preview: Option<PreviewTable>,
    source_preview_index: Option<usize>,
    preview: Option<MergedPreview>,
    issues: Option<Vec<CheckIssue>>,
    warnings: Vec<String>,
    confirmation: Option<Destination>,
    picker: Option<FilePicker>,
    job: Option<Job<Completed>>,
    job_kind: JobKind,
    cancelling: bool,
    progress: f32,
    status: String,
    error: Option<String>,
    last_export: Option<PathBuf>,
    settings: config::AppSettings,
    theme: Option<Theme>,
    update: UpdateState,
}

impl SheetForge {
    pub(super) fn is_busy(&self) -> bool {
        self.job.is_some() || self.picker.is_some()
    }

    pub(super) fn open_picker(
        &mut self,
        ui: &Ui<'_>,
        kind: DialogKind,
        pick: impl FnOnce() -> Option<Vec<PathBuf>> + Send + 'static,
    ) {
        if self.is_busy() {
            return;
        }
        self.picker = Some(FilePicker::start(kind, ui.waker(), pick));
    }

    fn start(
        &mut self,
        ui: &mut Ui<'_>,
        label: &str,
        work: impl FnOnce(&jobs::Worker) -> anyhow::Result<Completed> + Send + 'static,
    ) {
        self.start_with_kind(ui, JobKind::Read, label, work);
    }

    fn start_write(
        &mut self,
        ui: &mut Ui<'_>,
        label: &str,
        work: impl FnOnce(&jobs::Worker) -> anyhow::Result<Completed> + Send + 'static,
    ) {
        self.start_with_kind(ui, JobKind::Write, label, work);
    }

    fn start_with_kind(
        &mut self,
        ui: &mut Ui<'_>,
        kind: JobKind,
        label: &str,
        work: impl FnOnce(&jobs::Worker) -> anyhow::Result<Completed> + Send + 'static,
    ) {
        if self.job.is_none() {
            config::append_log(&format!("开始后台任务：{label}"));
            self.status = label.into();
            self.error = None;
            self.progress = 0.0;
            self.job_kind = kind;
            self.job = Some(Job::start(ui.waker(), work));
        }
    }

    fn collect(&mut self, ui: &mut Ui<'_>) {
        let Some(job) = &self.job else { return };
        if let Some(progress) = job.progress() {
            self.progress = progress.fraction;
            if !self.cancelling {
                self.status = progress.label;
            }
        }
        let Some(result) = job.take_result() else {
            return;
        };
        config::append_log(&format!("后台任务完成：{}", self.status));
        self.job = None;
        self.job_kind = JobKind::Idle;
        self.cancelling = false;
        self.progress = 0.0;
        self.status.clear();
        match result {
            Ok(Completed::Scan(tables, warnings, directory)) => {
                config::append_log(&format!(
                    "扫描结果：{} 张表，{} 条提示",
                    tables.len(),
                    warnings.len()
                ));
                let mut known: std::collections::HashMap<_, _> = self
                    .sources
                    .iter()
                    .enumerate()
                    .map(|(index, table)| ((table.path.clone(), table.sheet_name.clone()), index))
                    .collect();
                let old_count = self.sources.len();
                let mut refreshed = 0;
                for mut table in tables {
                    let key = (table.path.clone(), table.sheet_name.clone());
                    if let Some(&index) = known.get(&key) {
                        let previous = &self.sources[index];
                        if previous.scanned_version != table.scanned_version {
                            crate::scan::preserve_mappings(previous, &mut table);
                            table.enabled = previous.enabled;
                            self.sources[index] = table;
                            refreshed += 1;
                        }
                    } else {
                        known.insert(key, self.sources.len());
                        self.sources.push(table);
                    }
                }
                config::append_log(&format!("数据源现有 {} 张表", self.sources.len()));
                if old_count == 0 {
                    self.warnings = warnings;
                } else {
                    merge_warnings(&mut self.warnings, warnings);
                }
                let added = self.sources.len() - old_count;
                self.status = if refreshed > 0 {
                    format!("已添加 {added} 张表，重新扫描 {refreshed} 张表，请核对表头和映射")
                } else if added == 0 && !self.warnings.is_empty() {
                    "未添加数据表，请查看读取提示".into()
                } else {
                    format!("已添加 {added} 张表")
                };
                if self.output_view.path.is_none() {
                    self.output_view
                        .set_path(directory.map(|path| path.join("合并结果.xlsx")));
                }
                self.source_view.rebuild(&self.sources);
                self.refresh_plan();
                self.settings = config::load_settings();
            }
            Ok(Completed::Reload(result)) => {
                let count = result.tables.len();
                for item in result.tables {
                    if let Some(slot) = self.sources.get_mut(item.index) {
                        *slot = item.table;
                    }
                }
                if count == 0 && !result.failures.is_empty() {
                    self.report_error(result.failures.join("\n"));
                } else {
                    self.status = format!("已重读 {count} 张表");
                }
                merge_warnings(&mut self.warnings, result.failures);
                self.source_view.rebuild(&self.sources);
                self.refresh_plan();
            }
            Ok(Completed::Source(preview, refreshed)) => {
                if let (Some(index), Some(table)) = (self.source_preview_index, refreshed) {
                    self.sources[index] = *table;
                    self.source_view.rebuild(&self.sources);
                    self.refresh_plan();
                }
                self.source_preview = Some(preview);
            }
            Ok(Completed::Preview(preview)) => {
                self.output_view.set_preview(&preview);
                self.preview = Some(preview);
            }
            Ok(Completed::Check(issues, destination)) => {
                let blocked = issues.iter().any(|issue| issue.level == IssueLevel::Error);
                self.status = if blocked {
                    "检查发现阻断项，请查看检查报告"
                } else {
                    "合并前检查通过"
                }
                .into();
                self.issues = Some(issues);
                if blocked {
                    self.page = Page::Output;
                    self.output_view.show_checks = true;
                }
                if let Some(destination) = destination.filter(|_| !blocked) {
                    self.proceed_after_check(ui, destination);
                }
            }
            Ok(Completed::Output(output)) => {
                self.progress = 1.0;
                self.status = match output {
                    Output::Excel(path, summary) => {
                        self.last_export = Some(path);
                        let mut text = format!(
                            "合并完成：已写入 {} 行 · {} 个工作表",
                            format_count(summary.rows),
                            summary.sheets
                        );
                        if summary.truncated_cells > 0 {
                            text.push_str(&format!(
                                " · {} 个超长单元格已截断",
                                summary.truncated_cells
                            ));
                        }
                        text
                    }
                    Output::Postgres(result) => format!(
                        "导入完成：已写入 {} 行 → {} / {} · {:.2} 秒",
                        format_count(result.rows),
                        result.database,
                        result.target,
                        result.elapsed_ms as f64 / 1000.0,
                    ),
                    Output::Cancelled => {
                        self.progress = 0.0;
                        "任务已取消".into()
                    }
                };
                config::append_log(&self.status);
            }
            Ok(Completed::OpenScheme(scheme)) => {
                self.status = format!("已打开方案「{}」", scheme.name);
                self.replace_workspace(scheme.tables, scheme.options);
                self.settings = config::load_settings();
            }
            Ok(Completed::SavedScheme) => {
                self.status = "方案已保存".into();
                self.settings = config::load_settings();
            }
            Ok(Completed::SavedReport(path)) => {
                self.status = format!("检查报告已导出：{}", path.display());
            }
            Ok(Completed::Profiles {
                profiles,
                selected,
                status,
                session_password,
            }) => {
                self.output_view
                    .profiles_updated(profiles, selected, session_password);
                self.status = status;
            }
            Ok(Completed::Status(status)) => self.status = status,
            Err(error) => self.report_error(format!("{error:#}")),
        }
    }

    fn report_error(&mut self, message: String) {
        config::append_log(&format!("错误：{message}"));
        self.error = Some(message);
    }

    fn replace_workspace(&mut self, tables: Vec<SourceTable>, options: MergeOptions) {
        let default_output = tables
            .first()
            .and_then(|table| table.path.parent())
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(|dir| dir.join("合并结果.xlsx"));
        self.sources = tables;
        self.options = options;
        self.source_view = sources::SourceView::default();
        self.source_view.rebuild(&self.sources);
        self.mapping_view = mapping::MappingView::default();
        self.output_view.reset_workspace(default_output);
        self.confirmation = None;
        self.warnings.clear();
        self.source_preview = None;
        self.source_preview_index = None;
        self.last_export = None;
        self.error = None;
        self.progress = 0.0;
        self.page = Page::Sources;
        self.refresh_plan();
    }

    pub(super) fn switch_page(&mut self, ui: &mut Ui<'_>, next: Page) {
        if self.page == next {
            return;
        }
        match self.page {
            Page::Sources => {
                self.flush_header_drafts(ui);
            }
            Page::Mapping => {
                if self.flush_mapping_drafts(ui) {
                    return;
                }
            }
            Page::Output => {}
        }
        self.page = next;
    }

    fn refresh_plan(&mut self) {
        self.headers = build_output_plan(&self.sources, &self.options).headers;
        self.mapping_view
            .rebuild(&self.sources, &self.headers, self.options.mode);
        self.invalidate_results();
    }

    fn invalidate_results(&mut self) {
        self.preview = None;
        self.issues = None;
        self.output_view.clear_preview();
    }

    fn scan(&mut self, ui: &mut Ui<'_>, paths: Vec<PathBuf>) {
        self.page = Page::Sources;
        self.start(ui, "正在查找表格…", move |worker| {
            jobs::read_sources(paths, worker)
        });
    }

    fn open_scheme(&mut self, ui: &mut Ui<'_>, path: PathBuf) {
        self.start(ui, "正在读取方案及其数据源…", move |_| {
            jobs::open_scheme(&path)
        });
    }

    fn request_merged_preview(&mut self, ui: &mut Ui<'_>) {
        if self.is_busy() {
            return;
        }
        let tables = self.sources.clone();
        let options = self.options.clone();
        self.output_view.mark_preview_attempted();
        self.start(ui, "正在生成合并样本…", move |_| {
            Ok(Completed::Preview(inspect::preview_merged(
                &tables, &options, 5,
            )?))
        });
    }

    fn check(&mut self, ui: &mut Ui<'_>, destination: Option<Destination>) {
        if self.is_busy() {
            return;
        }
        let postgres = destination
            .as_ref()
            .map_or(self.output_view.postgres, Destination::is_postgres);
        let tables = self.sources.clone();
        let options = self.options.clone();
        self.output_view.mark_check_attempted();
        self.start(ui, "正在执行合并前检查…", move |_| {
            Ok(Completed::Check(
                inspect::preflight_for_destination(&tables, &options, postgres),
                destination,
            ))
        });
    }

    fn export(&mut self, ui: &mut Ui<'_>, destination: Destination) {
        let tables = self.sources.clone();
        let options = self.options.clone();
        self.start_with_kind(ui, JobKind::Export, "正在准备输出…", move |worker| {
            jobs::write_output(tables, options, destination, worker)
        });
    }

    fn file_results(&mut self, ui: &mut Ui<'_>) {
        if let Some(picker) = &self.picker {
            let Some(outcome) = picker.take_result() else {
                return;
            };
            let kind = picker.kind;
            self.picker = None;
            let Some(paths) = outcome.filter(|paths| !paths.is_empty()) else {
                if kind == DialogKind::SaveReport {
                    self.output_view.pending_report = None;
                }
                return;
            };
            match kind {
                DialogKind::OpenFiles | DialogKind::OpenFolder => {
                    self.scan(ui, paths);
                }
                DialogKind::OpenScheme => {
                    if let [path] = paths.as_slice() {
                        self.open_scheme(ui, path.clone());
                    }
                }
                DialogKind::SaveScheme => {
                    if let [path] = paths.as_slice() {
                        let path = path.clone();
                        let tables = self.sources.clone();
                        let options = self.options.clone();
                        self.start_write(ui, "正在保存方案…", move |_| {
                            jobs::save_scheme(&path, tables, options)
                        });
                    }
                }
                DialogKind::SaveExcel => {
                    if let [path] = paths.as_slice() {
                        self.accept_output_path(path.clone());
                    }
                }
                DialogKind::SaveReport => {
                    if let (Some(report), [path]) =
                        (self.output_view.pending_report.take(), paths.as_slice())
                    {
                        let path = path.clone();
                        self.start_write(ui, "正在保存检查报告…", move |_| {
                            jobs::save_report(path, &report)
                        });
                    }
                }
            }
            return;
        }
        if self.job.is_some() {
            return;
        }
        if !ui.dropped_files().is_empty() && !self.has_modal(ui) {
            self.scan(ui, ui.dropped_files().to_vec());
        }
    }

    fn start_update_check(&mut self, ui: &Ui<'_>, silent: bool) {
        if self.update.task.is_some() {
            return;
        }
        self.update.error = None;
        if !silent {
            self.update.status = "正在检查更新…".into();
        }
        let waker = ui.waker();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(updater::check_latest)
                .unwrap_or_else(|_| Err(anyhow::anyhow!("检查更新意外中止")));
            let _ = tx.send(result);
            waker.wake();
        });
        self.update.task = Some(UpdateTask::Check { silent, rx });
    }

    fn start_update_install(&mut self, ui: &Ui<'_>) {
        if self.update.task.is_some() || self.is_busy() {
            return;
        }
        let Some(manifest) = self.update.available.clone() else {
            return;
        };
        self.update.error = None;
        self.update.progress = 0.0;
        self.update.downloaded = 0;
        self.update.total = manifest.size;
        self.update.status = "正在下载更新…".into();
        let progress = Arc::new(Mutex::new((0_u64, manifest.size)));
        let worker_progress = progress.clone();
        let control = Arc::new(updater::DownloadControl::default());
        let worker_control = control.clone();
        let waker = ui.waker();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                updater::download_and_replace(&manifest, &worker_control, |downloaded, total| {
                    if let Ok(mut slot) = worker_progress.lock() {
                        *slot = (downloaded, total);
                    }
                    waker.wake();
                })
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("安装更新意外中止")));
            let _ = tx.send(result);
            waker.wake();
        });
        self.update.task = Some(UpdateTask::Install {
            control,
            progress,
            rx,
        });
    }

    fn poll_update(&mut self, ui: &mut Ui<'_>) {
        if self
            .update
            .should_check_on_startup(self.settings.check_updates)
            && !cfg!(test)
        {
            self.start_update_check(ui, true);
        }

        enum Done {
            Check(bool, anyhow::Result<(updater::UpdateManifest, bool)>),
            Install(anyhow::Result<()>),
        }

        let done = match &self.update.task {
            Some(UpdateTask::Check { silent, rx }) => match rx.try_recv() {
                Ok(result) => Some(Done::Check(*silent, result)),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Done::Check(
                    *silent,
                    Err(anyhow::anyhow!("检查更新通道已断开")),
                )),
            },
            Some(UpdateTask::Install { progress, rx, .. }) => {
                if let Ok(slot) = progress.lock() {
                    self.update.downloaded = slot.0;
                    self.update.total = slot.1;
                    self.update.progress = if slot.1 > 0 {
                        (slot.0 as f32 / slot.1 as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    if slot.1 > 0 && slot.0 >= slot.1 {
                        self.update.status = "正在校验并启动新版本…".into();
                    }
                }
                match rx.try_recv() {
                    Ok(result) => Some(Done::Install(result)),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Some(Done::Install(Err(anyhow::anyhow!("安装更新通道已断开"))))
                    }
                }
            }
            None => None,
        };

        let Some(done) = done else { return };
        self.update.task = None;
        match done {
            Done::Check(silent, Ok((manifest, newer))) => {
                if newer {
                    self.update.status = format!("发现新版本 v{}", manifest.version);
                    self.update.error = None;
                    self.update.available = Some(manifest);
                    if !silent {
                        ui.close_dialog("about");
                        ui.open_dialog("update");
                    }
                } else {
                    self.update.available = None;
                    self.update.error = None;
                    self.update.status = "已是最新版本".into();
                }
            }
            Done::Check(silent, Err(error)) => {
                let msg = format!("{error:#}");
                config::append_log(&format!("检查更新失败：{msg}"));
                if !silent {
                    self.update.status.clear();
                    self.update.error = Some(msg);
                }
            }
            Done::Install(Ok(())) => {
                config::append_log("更新替换成功，正在退出旧进程");
                self.update.progress = 1.0;
                self.update.status = "正在重启…".into();
                ui.quit();
            }
            Done::Install(Err(error)) => {
                let msg = format!("{error:#}");
                config::append_log(&format!("安装更新失败：{msg}"));
                self.update.progress = 0.0;
                self.update.status.clear();
                self.update.error = Some(msg);
            }
        }
    }

    fn has_modal(&self, ui: &Ui<'_>) -> bool {
        [
            "source-preview",
            "remove-source",
            "profiles",
            "database-target",
            "confirm-database",
            "replace-xlsx",
            "clear",
            "about",
            "update",
            "warnings",
            "errors",
            "split-field",
            "rename-conflict",
        ]
        .iter()
        .any(|key| ui.is_dialog_open(*key))
    }

    fn topbar(&mut self, ui: &mut Ui<'_>) {
        let busy = self.is_busy();
        let selected_count = self.sources.iter().filter(|table| table.enabled).count();
        let mut open_profiles = false;
        let mut next_page = None;
        ui.row()
            .w_fill()
            .px(18)
            .h(56)
            .gap(10)
            .items_center()
            .bg_surface()
            .children(|ui| {
                let accent = ui.theme().accent;
                ui.row()
                    .size(30, 30)
                    .center()
                    .rounded(8)
                    .bg(accent)
                    .children(|ui| {
                        ui.icon(IconName::Table)
                            .text_color(Color::hex(0xffffff))
                            .size(16);
                    });
                ui.text("SheetForge").text_size(17).font_bold();
                let border = ui.theme().border;
                ui.column().w(1).h(22).bg(border).children(|_| {});
                let source_label = if self.sources.is_empty() {
                    "01 数据源".into()
                } else {
                    format!("01 数据源 ({selected_count}/{})", self.sources.len())
                };
                let rules_label = if self.headers.is_empty() {
                    "02 合并规则".into()
                } else {
                    format!("02 合并规则 ({}列)", self.headers.len())
                };
                for (page, label, icon) in [
                    (Page::Sources, source_label, IconName::Files),
                    (Page::Mapping, rules_label, IconName::Filter),
                    (Page::Output, "03 输出预览".into(), IconName::Eye),
                ] {
                    let active = self.page == page;
                    let variant = if active {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Ghost
                    };
                    if ui.button(label).icon(icon).variant(variant).clicked() {
                        next_page = Some(page);
                    }
                }
                ui.spacer();
                if ui
                    .button("打开方案")
                    .icon(IconName::FolderOpen)
                    .ghost()
                    .small()
                    .disabled(busy)
                    .clicked()
                {
                    self.open_picker(ui, DialogKind::OpenScheme, jobs::open_scheme_dialog);
                }
                if ui
                    .button("保存方案")
                    .icon(IconName::Save)
                    .outline()
                    .small()
                    .disabled(busy || self.sources.is_empty())
                    .clicked()
                {
                    self.open_picker(ui, DialogKind::SaveScheme, jobs::save_scheme_dialog);
                }
                if ui
                    .button("数据库连接")
                    .icon(IconName::Settings)
                    .ghost()
                    .small()
                    .disabled(busy)
                    .clicked()
                {
                    open_profiles = true;
                }
                if let Some(update) = &self.update.available {
                    if ui
                        .button(format!("发现 v{}", update.version))
                        .icon(IconName::Download)
                        .primary()
                        .small()
                        .tooltip("点击查看并一键更新到最新版本")
                        .clicked()
                    {
                        ui.open_dialog("update");
                    }
                }
                if ui
                    .button("关于")
                    .icon(IconName::Info)
                    .ghost()
                    .small()
                    .clicked()
                {
                    ui.open_dialog("about");
                }
            });
        if let Some(page) = next_page {
            self.switch_page(ui, page);
        }
        if open_profiles {
            self.open_profiles_manager(ui);
        }
    }

    fn bottombar(&mut self, ui: &mut Ui<'_>) {
        let busy = self.is_busy();
        let has_error = self.error.is_some();
        let selected_count = self.sources.iter().filter(|table| table.enabled).count();
        let estimated_rows: u64 = self
            .sources
            .iter()
            .filter(|table| table.enabled)
            .map(|table| table.estimated_rows)
            .sum();
        let estimated_sheets = estimated_rows.div_ceil(1_048_575).max(1);
        let ready = !busy && selected_count > 0 && !self.headers.is_empty();
        let mut browse_excel = false;
        let mut open_db_target = false;
        let mut start_run = false;
        let mut switch_to_postgres = false;

        ui.column()
            .w_fill()
            .px(18)
            .py(10)
            .gap(8)
            .bg_surface()
            .children(|ui| {
                ui.row().w_fill().gap(10).items_center().children(|ui| {
                    ui.text("本次输出").text_sm().font_semibold();
                    ui.row().gap(4).items_center().children(|ui| {
                        if ui
                            .button("Excel 文件")
                            .variant(if !self.output_view.postgres {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Outline
                            })
                            .small()
                            .disabled(busy)
                            .clicked()
                            && self.output_view.postgres
                        {
                            self.output_view.postgres = false;
                            self.issues = None;
                            self.output_view.reset_check_attempt();
                        }
                        if ui
                            .button("PostgreSQL")
                            .variant(if self.output_view.postgres {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Outline
                            })
                            .small()
                            .disabled(busy)
                            .clicked()
                        {
                            switch_to_postgres = true;
                        }
                    });

                    if !self.output_view.postgres {
                        if ui
                            .text_input(&mut self.output_view.path_text)
                            .placeholder("请选择或输入输出 .xlsx 路径")
                            .aria_label("Excel 输出文件路径")
                            .w_fill()
                            .disabled(busy)
                            .changed()
                        {
                            self.output_view.sync_path_from_text();
                            self.error = None;
                        }
                        if ui
                            .button("浏览…")
                            .icon(IconName::FolderOpen)
                            .outline()
                            .small()
                            .disabled(busy)
                            .clicked()
                        {
                            browse_excel = true;
                        }
                    } else {
                        let summary = self.output_view.database_summary();
                        let incomplete = !self.output_view.database_ready();
                        let theme = ui.theme();
                        let bg = if incomplete {
                            theme.muted
                        } else {
                            theme.surface.mix(theme.accent, 0.06)
                        };
                        ui.row()
                            .w_fill()
                            .h(32)
                            .px(10)
                            .gap(8)
                            .items_center()
                            .bg(bg)
                            .bordered()
                            .rounded_md()
                            .children(|ui| {
                                ui.text(&summary)
                                    .text_sm()
                                    .w_fill()
                                    .truncate()
                                    .tooltip(&summary);
                            });
                        if ui
                            .button("配置导入目标…")
                            .icon(IconName::Settings)
                            .outline()
                            .small()
                            .disabled(busy)
                            .clicked()
                        {
                            open_db_target = true;
                        }
                    }

                    ui.row().gap(10).items_center().children(|ui| {
                        metric_inline(ui, "预计行", &format_count(estimated_rows));
                        metric_inline(ui, "输出列", &self.headers.len().to_string());
                        if !self.output_view.postgres {
                            metric_inline(ui, "Sheet", &estimated_sheets.to_string());
                        }
                    });

                    if self.job_kind == JobKind::Export
                        && ui
                            .button(if self.cancelling {
                                "正在取消…"
                            } else {
                                "取消"
                            })
                            .outline()
                            .disabled(self.cancelling)
                            .clicked()
                    {
                        if let Some(job) = &self.job {
                            self.cancelling = true;
                            self.status = "正在取消输出…".into();
                            job.cancel();
                        }
                    }

                    let action_label = if self.job_kind == JobKind::Export {
                        if self.output_view.postgres {
                            "正在导入…"
                        } else {
                            "正在合并…"
                        }
                    } else if self.output_view.postgres {
                        "导入数据库"
                    } else {
                        "开始合并"
                    };
                    if ui.button(action_label).primary().disabled(!ready).clicked() {
                        start_run = true;
                    }
                });

                ui.row().w_fill().gap(10).items_center().children(|ui| {
                    if self.job.is_some() || self.progress > 0.0 {
                        ui.progress(f64::from(self.progress)).w(180);
                        ui.text(format!("{:.0}%", self.progress * 100.0))
                            .text_sm()
                            .mono()
                            .muted();
                    }
                    if self.job.is_some() {
                        ui.spinner().size(14);
                    }
                    let label = self.error.as_deref().unwrap_or_else(|| {
                        if self.status.is_empty() {
                            if self.sources.is_empty() {
                                "请先选择文件夹或拖入 Excel / CSV 文件"
                            } else {
                                "就绪 · 可直接点击右侧「开始合并」"
                            }
                        } else {
                            &self.status
                        }
                    });
                    let color = if has_error {
                        ui.theme().danger
                    } else {
                        ui.theme().muted_foreground
                    };
                    ui.text(label)
                        .text_color(color)
                        .text_size(12)
                        .w_fill()
                        .truncate();
                    if has_error && ui.button("查看错误").ghost().small().clicked() {
                        ui.open_dialog("errors");
                    }
                    if !self.warnings.is_empty()
                        && ui
                            .button(format!("{} 条读取提示", self.warnings.len()))
                            .outline()
                            .small()
                            .clicked()
                    {
                        ui.open_dialog("warnings");
                    }
                    if self.job.is_none() {
                        if let Some(path) = self.last_export.clone() {
                            if ui.button("打开结果").outline().small().clicked() {
                                if let Err(error) = open::that_detached(&path) {
                                    self.report_error(format!("无法打开结果：{error}"));
                                }
                            }
                            if ui.button("在文件夹中显示").ghost().small().clicked() {
                                if let Err(error) = reveal_in_file_manager(&path) {
                                    self.report_error(format!("无法定位输出文件：{error}"));
                                }
                            }
                        }
                    }
                });
            });

        if switch_to_postgres {
            let switched = !self.output_view.postgres;
            self.output_view.postgres = true;
            if switched {
                self.issues = None;
                self.output_view.reset_check_attempt();
            }
            if !self.output_view.database_ready() {
                self.open_database_target_dialog(ui);
            }
        }
        if browse_excel {
            let current = self.output_view.path.clone();
            self.open_picker(ui, DialogKind::SaveExcel, move || {
                jobs::save_excel_dialog(current)
            });
        }
        if open_db_target {
            self.open_database_target_dialog(ui);
        }
        if start_run {
            if self.flush_header_drafts(ui) {
                self.status = "正在应用修改后的表头，请稍候完成后再开始合并".into();
            } else if !self.flush_mapping_drafts(ui) {
                self.start_output(ui);
            }
        }
    }

    fn common_dialogs(&mut self, ui: &mut Ui<'_>) {
        if ui.dialog("clear").title("清空工作区？").children(|ui| {
            ui.text("将移除当前数据源、合并规则和输出位置。");
            ui.row().w_fill().justify_end().gap(8).children(|ui| {
                if ui.button("取消").outline().clicked() {
                    ui.close_dialog("clear");
                }
                ui.button("清空").danger().clicked()
            })
        }) == Some(true)
        {
            self.replace_workspace(Vec::new(), MergeOptions::default());
            self.output_view = output::OutputView::default();
            self.status = "工作区已清空".into();
            ui.close_dialog("clear");
        }
        let mut check_update_now = false;
        let mut open_update_dialog = false;
        ui.dialog("about").title("关于 SheetForge").children(|ui| {
            ui.text(format_args!(
                "表格合并 v{} · CPUI",
                env!("CARGO_PKG_VERSION")
            ))
            .font_semibold();
            ui.text("本地整理 Excel 与 CSV，并导出到 Excel 或 PostgreSQL。")
                .muted();
            if let Some(error) = &self.update.error {
                let danger = ui.theme().danger;
                ui.text(format_args!("更新检查失败：{error}"))
                    .text_sm()
                    .text_color(danger);
            } else if !self.update.status.is_empty() {
                ui.text(&self.update.status).text_sm().muted();
            }
            ui.row().gap(8).children(|ui| {
                if let Some(update) = &self.update.available {
                    if ui
                        .button(format!("更新至 v{}", update.version))
                        .primary()
                        .clicked()
                    {
                        open_update_dialog = true;
                    }
                } else {
                    let checking = self.update.is_checking();
                    if ui
                        .button(if checking {
                            "正在检查…"
                        } else {
                            "检查更新"
                        })
                        .outline()
                        .disabled(checking || self.update.is_installing())
                        .clicked()
                    {
                        check_update_now = true;
                    }
                }
                if ui.button("打开发布页面").outline().clicked() {
                    if let Err(error) = open::that_detached(RELEASES_PAGE) {
                        self.report_error(error.to_string());
                    }
                }
                if ui.button("查看日志").outline().clicked() {
                    let path = config::log_path();
                    if path.is_file() {
                        if let Err(error) = open::that_detached(path) {
                            self.report_error(error.to_string());
                        }
                    } else {
                        self.status = "还没有日志".into();
                        ui.close_dialog("about");
                    }
                }
            });
        });
        if check_update_now {
            self.start_update_check(ui, false);
        }
        if open_update_dialog {
            ui.close_dialog("about");
            ui.open_dialog("update");
        }

        let mut install_now = false;
        let mut close_update = false;
        if let Some(manifest) = self.update.available.clone() {
            let installing = self.update.is_installing();
            let busy = self.is_busy();
            let size_mb = manifest.size as f64 / (1024.0 * 1024.0);
            ui.dialog("update").title("发现新版本").children(|ui| {
                ui.text(format_args!("v{}（{size_mb:.1} MB）", manifest.version))
                    .font_bold()
                    .mono();
                ui.text("从镜像服务器下载校验后会自动替换并重启软件。")
                    .text_sm()
                    .muted();
                if installing {
                    ui.progress(f64::from(self.update.progress)).w_fill();
                    let dl_mb = self.update.downloaded as f64 / (1024.0 * 1024.0);
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.spinner().size(14);
                        ui.text(format_args!(
                            "{} {:.0}%（{dl_mb:.1} / {size_mb:.1} MB）",
                            self.update.status,
                            self.update.progress * 100.0
                        ))
                        .text_sm()
                        .muted();
                    });
                } else if let Some(error) = &self.update.error {
                    let danger = ui.theme().danger;
                    ui.text(format_args!("更新失败：{error}"))
                        .text_sm()
                        .text_color(danger)
                        .w_fill();
                } else if busy {
                    ui.text("当前有任务正在运行，请完成后再更新。")
                        .text_sm()
                        .muted();
                }
                ui.row().w_fill().justify_end().gap(8).children(|ui| {
                    if let Some(UpdateTask::Install { control, .. }) = &self.update.task {
                        if control.can_cancel()
                            && ui.button("取消下载").outline().clicked()
                            && control.cancel()
                        {
                            self.update.status = "正在取消下载…".into();
                        }
                    }
                    if !installing && ui.button("稍后再说").ghost().clicked() {
                        close_update = true;
                    }
                    if ui
                        .button(if installing {
                            "正在更新…"
                        } else if self.update.error.is_some() {
                            "重试更新"
                        } else {
                            "立即更新"
                        })
                        .primary()
                        .disabled(installing || busy)
                        .clicked()
                    {
                        install_now = true;
                    }
                });
            });
        }
        if close_update {
            ui.close_dialog("update");
        }
        if install_now {
            self.start_update_install(ui);
        }
        let mut clear_error = false;
        if let Some(error) = &self.error {
            ui.dialog("errors").title("操作失败").children(|ui| {
                ui.scroll().w_fill().max_h(330).children(|ui| {
                    ui.text(error).w_fill().selectable();
                });
                ui.row().w_fill().justify_end().gap(8).children(|ui| {
                    if ui.button("复制错误").icon(IconName::Copy).ghost().clicked() {
                        ui.copy_text(error);
                    }
                    if ui.button("清除错误").outline().clicked() {
                        clear_error = true;
                        ui.close_dialog("errors");
                    }
                    if ui.button("关闭").primary().clicked() {
                        ui.close_dialog("errors");
                    }
                });
            });
        }
        if clear_error {
            self.error = None;
        }
        ui.dialog("warnings").title("读取提示").children(|ui| {
            ui.list(self.warnings.len())
                .row_height(36)
                .h(260)
                .show(|ui, index| {
                    ui.text(&self.warnings[index])
                        .w_fill()
                        .selectable()
                        .truncate()
                        .tooltip(&self.warnings[index]);
                });
        });
    }
    fn handle_shortcuts(&mut self, ui: &Ui<'_>) {
        if self.is_busy() || self.has_modal(ui) {
            return;
        }
        if ui.shortcut_pressed(Shortcut::command('o')) {
            self.open_picker(ui, DialogKind::OpenFiles, || {
                jobs::open_files_dialog(EXTENSIONS)
            });
        } else if ui.shortcut_pressed(Shortcut::command('s')) && !self.sources.is_empty() {
            self.open_picker(ui, DialogKind::SaveScheme, jobs::save_scheme_dialog);
        } else if ui.shortcut_pressed(Shortcut::command('l')) {
            self.open_picker(ui, DialogKind::OpenScheme, jobs::open_scheme_dialog);
        }
    }
}

impl App for SheetForge {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.theme = Some(ui.theme());
        self.collect(ui);
        self.file_results(ui);
        self.poll_update(ui);
        self.handle_shortcuts(ui);
        ui.column().fill().children(|ui| {
            ui.key("top", |ui| self.topbar(ui));
            ui.separator();
            ui.column().fill().px(20).py(14).gap(12).children(|ui| {
                let page = self.page;
                ui.key(page, |ui| match page {
                    Page::Sources => self.sources_page(ui),
                    Page::Mapping => self.mapping_page(ui),
                    Page::Output => self.output_page(ui),
                });
            });
            ui.separator();
            ui.key("footer", |ui| self.bottombar(ui));
        });
        ui.key("dialogs", |ui| {
            self.common_dialogs(ui);
            self.source_dialogs(ui);
            self.mapping_dialogs(ui);
            self.output_dialogs(ui);
        });
    }

    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        let theme = self.theme.unwrap_or_else(Theme::light);
        match tag {
            grid::TAG_SOURCE_PREVIEW => {
                if let Some(preview) = &self.source_preview {
                    self.source_view.paint_preview(
                        frame,
                        rect,
                        theme,
                        &preview.headers,
                        &preview.rows,
                    );
                }
            }
            grid::TAG_MERGED_PREVIEW => {
                if let Some(preview) = &self.preview {
                    self.output_view.paint_preview(frame, rect, theme, preview);
                }
            }
            _ => {}
        }
    }

    fn close_requested(&mut self, _: Window) -> bool {
        if self.update.is_installing() {
            self.status = "正在安装软件更新，请稍候自动重启".into();
            return false;
        }
        match self.job_kind {
            JobKind::Export => {
                self.status = "输出任务仍在运行，请先取消或等待完成".into();
                false
            }
            JobKind::Write => {
                self.status = "正在保存文件或配置，请稍候完成".into();
                false
            }
            JobKind::Idle | JobKind::Read => true,
        }
    }
}

fn metric_inline(ui: &mut Ui<'_>, label: &str, value: &str) {
    ui.column().gap(0).items_end().children(|ui| {
        ui.text(label).text_size(11).muted();
        ui.text(value).text_sm().font_bold().mono();
    });
}

pub(super) fn format_count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        let remaining = digits.len() - index;
        if index > 0 && remaining.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn merge_warnings(existing: &mut Vec<String>, incoming: Vec<String>) {
    for warning in incoming {
        if !existing.contains(&warning) {
            existing.push(warning);
        }
    }
}

fn reveal_in_file_manager(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let quoted = absolute.to_string_lossy().replace('"', "\"\"");
        let spawn = std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{quoted}\""))
            .spawn();
        if spawn.is_ok() {
            return Ok(());
        }
    }
    #[cfg(target_os = "macos")]
    {
        if std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
    }
    let folder = path.parent().unwrap_or(path);
    open::that_detached(folder)
}
