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
};
use cpui::{App, Bitmap, Color, FileDialog, IconName, Locale, Options, Theme, Ui, Window};
use jobs::{Completed, Destination, Job, Output};
use std::path::PathBuf;

const EXTENSIONS: &[&str] = &["xlsx", "xlsm", "xls", "xlsb", "ods", "csv", "tsv"];
const BUILD_PAGE: &str = "https://github.com/Wyk521/SheetForge/actions/workflows/build-cpui.yml?query=branch%3Acodex%2Fcpui-ui";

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
        .size(1240, 800)
        .min_size(920, 620)
        .locale(Locale::zh_cn());
    options.themes = (light, dark);
    options.icon = Bitmap::from_png(include_bytes!("../../icons/32x32.png")).ok();
    options
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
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
    job: Option<Job<Completed>>,
    job_kind: JobKind,
    cancelling: bool,
    progress: f32,
    status: String,
    error: Option<String>,
    last_export: Option<PathBuf>,
    settings: config::AppSettings,
}

impl SheetForge {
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
        self.status.clear();
        match result {
            Ok(Completed::Scan(tables, warnings, directory)) => {
                config::append_log(&format!(
                    "扫描结果：{} 张表，{} 条提示",
                    tables.len(),
                    warnings.len()
                ));
                let mut known: std::collections::HashSet<_> = self
                    .sources
                    .iter()
                    .map(|table| (table.path.clone(), table.sheet_name.clone()))
                    .collect();
                let old_count = self.sources.len();
                self.sources.extend(
                    tables.into_iter().filter(|table| {
                        known.insert((table.path.clone(), table.sheet_name.clone()))
                    }),
                );
                config::append_log(&format!("数据源现有 {} 张表", self.sources.len()));
                if old_count == 0 {
                    self.warnings = warnings;
                } else {
                    merge_warnings(&mut self.warnings, warnings);
                }
                let added = self.sources.len() - old_count;
                self.status = if added == 0 && !self.warnings.is_empty() {
                    "未添加数据表，请查看读取提示".into()
                } else {
                    format!("已添加 {added} 张表")
                };
                if self.output_view.path.is_none() {
                    self.output_view.path = directory.map(|path| path.join("合并结果.xlsx"));
                }
                self.source_view.rebuild(&self.sources);
                self.refresh_plan();
                self.settings = config::load_settings();
            }
            Ok(Completed::Reload(result)) => {
                let count = result.tables.len();
                for item in result.tables {
                    self.sources[item.index] = item.table;
                }
                if count == 0 && !result.failures.is_empty() {
                    self.report_error(result.failures.join("\n"));
                } else {
                    self.status = format!("已重读 {count} 张表");
                }
                merge_warnings(&mut self.warnings, result.failures);
                self.refresh_plan();
            }
            Ok(Completed::Source(preview)) => self.source_preview = Some(preview),
            Ok(Completed::Preview(preview)) => {
                self.output_view.set_preview(&preview);
                self.preview = Some(preview);
            }
            Ok(Completed::Check(issues, destination)) => {
                let blocked = issues.iter().any(|issue| issue.level == IssueLevel::Error);
                self.status = if blocked {
                    "检查发现阻断项"
                } else {
                    "检查完成"
                }
                .into();
                self.issues = Some(issues);
                self.output_view.show_checks = true;
                self.output_view.select_first_issue();
                if let Some(destination) = destination.filter(|_| !blocked) {
                    self.proceed_after_check(ui, destination);
                }
            }
            Ok(Completed::Output(output)) => {
                self.status = match output {
                    Output::Excel(path, summary) => {
                        self.last_export = Some(path);
                        let mut text =
                            format!("已写入 {} 行 · {} 个工作表", summary.rows, summary.sheets);
                        if summary.truncated_cells > 0 {
                            text.push_str(&format!(
                                " · {} 个超长单元格已截断",
                                summary.truncated_cells
                            ));
                        }
                        text
                    }
                    Output::Postgres(result) => format!(
                        "已导入 {} 行 → {} / {} · {:.2} 秒",
                        result.rows,
                        result.database,
                        result.target,
                        result.elapsed_ms as f64 / 1000.0,
                    ),
                    Output::Cancelled => "任务已取消".into(),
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
        self.page = Page::Sources;
        self.refresh_plan();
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

    fn check(&mut self, ui: &mut Ui<'_>, destination: Option<Destination>) {
        let postgres = destination
            .as_ref()
            .map_or(self.output_view.postgres, Destination::is_postgres);
        let tables = self.sources.clone();
        let options = self.options.clone();
        self.page = Page::Output;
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
        if self.job.is_some() {
            return;
        }
        for key in ["files", "folder"] {
            if let Some(paths) = ui.file_dialog_result(key).filter(|paths| !paths.is_empty()) {
                self.scan(ui, paths.to_vec());
                return;
            }
        }
        if let Some([path]) = ui.file_dialog_result("open-scheme") {
            self.open_scheme(ui, path.clone());
            return;
        }
        if let Some([path]) = ui.file_dialog_result("save-scheme") {
            let path = path.clone();
            let tables = self.sources.clone();
            let options = self.options.clone();
            self.start_write(ui, "正在保存方案…", move |_| {
                jobs::save_scheme(&path, tables, options)
            });
            return;
        }
        if let Some([path]) = ui.file_dialog_result("xlsx-output") {
            self.accept_output_path(path.clone());
        }
        if let Some(paths) = ui.file_dialog_result("save-report") {
            if let (Some(report), [path]) = (self.output_view.pending_report.take(), paths) {
                let path = path.clone();
                self.start_write(ui, "正在保存检查报告…", move |_| {
                    jobs::save_report(path, &report)
                });
            }
            return;
        }
        if !ui.dropped_files().is_empty() && !self.has_modal(ui) {
            self.scan(ui, ui.dropped_files().to_vec());
        }
    }

    fn has_modal(&self, ui: &Ui<'_>) -> bool {
        [
            "source-preview",
            "remove-source",
            "header",
            "profiles",
            "confirm-database",
            "replace-xlsx",
            "clear",
            "about",
            "warnings",
            "errors",
            "cleaning",
            "output-order",
        ]
        .iter()
        .any(|key| ui.is_dialog_open(*key))
    }

    fn topbar(&mut self, ui: &mut Ui<'_>) {
        ui.row()
            .w_fill()
            .px(24)
            .h(63)
            .gap(9)
            .items_center()
            .bg_surface()
            .children(|ui| {
                let accent = ui.theme().accent;
                ui.row()
                    .size(35, 35)
                    .center()
                    .rounded(9)
                    .bg(accent)
                    .children(|ui| {
                        ui.icon(IconName::Table)
                            .text_color(Color::hex(0xffffff))
                            .size(17);
                    });
                ui.text("SheetForge").text_size(19).font_bold();
                ui.spacer();
                let busy = self.job.is_some();
                if ui
                    .button("打开方案")
                    .icon(IconName::FolderOpen)
                    .ghost()
                    .disabled(busy)
                    .clicked()
                {
                    ui.show_file_dialog(
                        "open-scheme",
                        FileDialog::open_file()
                            .title("打开合并方案")
                            .filter("合并方案", &["json"]),
                    );
                }
                if ui
                    .button("保存方案")
                    .icon(IconName::Save)
                    .outline()
                    .disabled(busy || self.sources.is_empty())
                    .clicked()
                {
                    ui.show_file_dialog(
                        "save-scheme",
                        FileDialog::save_file()
                            .title("保存合并方案")
                            .file_name("合并方案.json")
                            .filter("合并方案", &["json"]),
                    );
                }
            });
    }

    fn sidebar(&mut self, ui: &mut Ui<'_>) {
        ui.column()
            .w(190)
            .h_fill()
            .p(16)
            .gap(9)
            .bg_surface()
            .children(|ui| {
                for (page, label, icon) in [
                    (Page::Sources, "数据源", IconName::Files),
                    (Page::Mapping, "合并规则", IconName::Filter),
                    (Page::Output, "预览与输出", IconName::Table),
                ] {
                    let active = self.page == page;
                    let variant = if active {
                        cpui::ButtonVariant::Primary
                    } else {
                        cpui::ButtonVariant::Ghost
                    };
                    if ui
                        .button(label)
                        .icon(icon)
                        .variant(variant)
                        .w_fill()
                        .clicked()
                    {
                        self.page = page;
                    }
                }
                ui.spacer();
                if !self.settings.recent_folders.is_empty()
                    || !self.settings.recent_schemes.is_empty()
                {
                    let recent = ui
                        .button("最近使用")
                        .icon(IconName::Clock)
                        .ghost()
                        .w_fill()
                        .disabled(self.job.is_some())
                        .response();
                    let choice = ui
                        .dropdown_menu(&recent)
                        .children(|ui| {
                            if !self.settings.recent_folders.is_empty() {
                                ui.menu_label("最近文件夹");
                                for folder in &self.settings.recent_folders {
                                    if ui.menu_item(folder).icon(IconName::Folder).clicked() {
                                        return Some((true, PathBuf::from(folder)));
                                    }
                                }
                            }
                            if !self.settings.recent_folders.is_empty()
                                && !self.settings.recent_schemes.is_empty()
                            {
                                ui.menu_separator();
                            }
                            if !self.settings.recent_schemes.is_empty() {
                                ui.menu_label("最近方案");
                                for scheme in &self.settings.recent_schemes {
                                    if ui.menu_item(scheme).icon(IconName::File).clicked() {
                                        return Some((false, PathBuf::from(scheme)));
                                    }
                                }
                            }
                            None
                        })
                        .flatten();
                    match choice {
                        Some((true, path)) => self.scan(ui, vec![path]),
                        Some((false, path)) => self.open_scheme(ui, path),
                        None => {}
                    }
                }
                if ui
                    .button("关于 SheetForge")
                    .icon(IconName::Info)
                    .ghost()
                    .w_fill()
                    .clicked()
                {
                    ui.open_dialog("about");
                }
            });
    }

    fn statusbar(&mut self, ui: &mut Ui<'_>) {
        let has_error = self.error.is_some();
        ui.row()
            .w_fill()
            .h(47)
            .px(19)
            .gap(12)
            .items_center()
            .bg_surface()
            .children(|ui| {
                let label = self.error.as_deref().unwrap_or_else(|| {
                    if self.status.is_empty() {
                        "就绪"
                    } else {
                        &self.status
                    }
                });
                if self.job.is_some() {
                    ui.spinner().size(15);
                }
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
                if self.job.is_some() && self.progress > 0.0 {
                    ui.text(format!("{:.0}%", self.progress * 100.0)).muted();
                }
                if self.job_kind == JobKind::Export
                    && ui
                        .button(if self.cancelling {
                            "正在取消…"
                        } else {
                            "取消输出"
                        })
                        .outline()
                        .small()
                        .disabled(self.cancelling)
                        .clicked()
                {
                    if let Some(job) = &self.job {
                        self.cancelling = true;
                        self.status = "正在取消输出…".into();
                        job.cancel();
                    }
                }
                if self.job.is_none()
                    && self.last_export.is_some()
                    && ui.button("打开结果").outline().small().clicked()
                {
                    if let Some(path) = &self.last_export {
                        if let Err(error) = open::that_detached(path) {
                            self.report_error(format!("无法打开结果：{error}"));
                        }
                    }
                }
            });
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
        ui.dialog("about").title("关于 SheetForge").children(|ui| {
            ui.text(format_args!(
                "表格合并 {} · CPUI",
                env!("CARGO_PKG_VERSION")
            ))
            .font_semibold();
            ui.text("本地整理 Excel 与 CSV，并导出到 Excel 或 PostgreSQL。")
                .muted();
            ui.row().gap(8).children(|ui| {
                if ui.button("打开构建页面").outline().clicked() {
                    if let Err(error) = open::that_detached(BUILD_PAGE) {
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
        let mut clear_error = false;
        if let Some(error) = &self.error {
            ui.dialog("errors").title("操作失败").children(|ui| {
                ui.scroll().w_fill().max_h(330).children(|ui| {
                    ui.text(error).w_fill().selectable();
                });
                ui.row().w_fill().justify_end().gap(8).children(|ui| {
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
}

impl App for SheetForge {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.collect(ui);
        self.file_results(ui);
        ui.column().fill().children(|ui| {
            ui.key("top", |ui| self.topbar(ui));
            ui.separator();
            ui.row().fill().children(|ui| {
                ui.key("nav", |ui| self.sidebar(ui));
                let theme = ui.theme();
                ui.column().w(1).h_fill().bg(theme.border).children(|_| {});
                ui.column().fill().p(24).gap(16).children(|ui| {
                    let page = self.page;
                    ui.key(page, |ui| match page {
                        Page::Sources => self.sources_page(ui),
                        Page::Mapping => self.mapping_page(ui),
                        Page::Output => self.output_page(ui),
                    });
                });
            });
            ui.separator();
            ui.key("footer", |ui| self.statusbar(ui));
        });
        ui.key("dialogs", |ui| {
            self.common_dialogs(ui);
            self.source_dialogs(ui);
            self.output_dialogs(ui);
        });
    }

    fn close_requested(&mut self, _: Window) -> bool {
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

fn merge_warnings(existing: &mut Vec<String>, incoming: Vec<String>) {
    for warning in incoming {
        if !existing.contains(&warning) {
            existing.push(warning);
        }
    }
}
