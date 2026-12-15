use super::{
    grid::{FastGridState, TAG_MERGED_PREVIEW},
    jobs, Completed, Destination, DialogKind, Page, SheetForge,
};
use crate::{
    database::{self, DatabaseImportRequest, DatabaseProfilesDto},
    inspect::{self, IssueLevel},
    pg_import::config::ConnectionProfile,
};
use anyhow::{bail, Result};
use cpui::{ButtonVariant, Frame, IconName, Rect, Side, Theme, Ui};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const STRATEGIES: [(&str, &str); 4] = [
    ("abort", "目标存在时中止（最安全）"),
    ("append", "追加数据"),
    ("truncate", "清空后导入"),
    ("replace", "删除并重建目标表"),
];
const SSL: [(&str, &str); 6] = [
    ("prefer", "prefer"),
    ("disable", "disable"),
    ("allow", "allow"),
    ("require", "require"),
    ("verify-ca", "verify-ca"),
    ("verify-full", "verify-full"),
];

#[derive(Default)]
struct ProfileEditor {
    selected: String,
    name: String,
    profile: ConnectionProfile,
    password: String,
    remember: bool,
    delete_confirm: bool,
    overwrite_confirm: bool,
    wal_confirm: bool,
}

impl ProfileEditor {
    fn saved_target(&self, profiles: &BTreeMap<String, ConnectionProfile>) -> bool {
        !self.selected.is_empty()
            && self.selected == self.name.trim()
            && profiles.get(&self.selected) == Some(&self.profile)
    }
}

pub(super) struct OutputView {
    pub postgres: bool,
    pub path: Option<PathBuf>,
    pub path_text: String,
    pub show_checks: bool,
    pub pending_report: Option<String>,
    preview_group: usize,
    preview_group_options: Vec<(usize, String)>,
    preview_grid: FastGridState,
    preview_auto_attempted: bool,
    check_auto_attempted: bool,
    profiles: BTreeMap<String, ConnectionProfile>,
    profiles_path: String,
    profiles_loaded: bool,
    profile_name: String,
    editor: ProfileEditor,
    database_password: String,
    remember_password: bool,
    schema: String,
    table: String,
    strategy: &'static str,
    format: &'static str,
    persistence: &'static str,
    empty_as_null: bool,
    fast_mode: bool,
    overwrite_path: Option<PathBuf>,
}

impl Default for OutputView {
    fn default() -> Self {
        Self {
            postgres: false,
            path: None,
            path_text: String::new(),
            show_checks: false,
            pending_report: None,
            preview_group: 0,
            preview_group_options: Vec::new(),
            preview_grid: FastGridState::default(),
            preview_auto_attempted: false,
            check_auto_attempted: false,
            profiles: BTreeMap::new(),
            profiles_path: String::new(),
            profiles_loaded: false,
            profile_name: String::new(),
            editor: ProfileEditor::default(),
            database_password: String::new(),
            remember_password: false,
            schema: "public".into(),
            table: String::new(),
            strategy: "abort",
            format: "binary",
            persistence: "logged",
            empty_as_null: true,
            fast_mode: false,
            overwrite_path: None,
        }
    }
}

impl OutputView {
    pub fn set_path(&mut self, path: Option<PathBuf>) {
        self.path_text = path
            .as_ref()
            .map_or_else(String::new, |path| path.display().to_string());
        self.path = path;
    }

    pub fn sync_path_from_text(&mut self) {
        let trimmed = self.path_text.trim();
        self.path = (!trimmed.is_empty()).then(|| PathBuf::from(trimmed));
    }

    pub fn mark_preview_attempted(&mut self) {
        self.preview_auto_attempted = true;
    }

    pub fn mark_check_attempted(&mut self) {
        self.check_auto_attempted = true;
    }

    pub fn reset_check_attempt(&mut self) {
        self.check_auto_attempted = false;
    }

    pub fn set_preview(&mut self, preview: &inspect::MergedPreview) {
        self.preview_group = 0;
        self.preview_grid.reset();
        self.preview_group_options = preview
            .groups
            .iter()
            .enumerate()
            .map(|(index, group)| {
                (
                    index,
                    format!("{} / {}", group.source_file, group.source_sheet),
                )
            })
            .collect();
    }

    pub fn clear_preview(&mut self) {
        self.preview_group = 0;
        self.preview_group_options.clear();
        self.preview_grid.reset();
        self.preview_auto_attempted = false;
        self.check_auto_attempted = false;
    }

    pub fn paint_preview(
        &mut self,
        frame: &mut Frame<'_>,
        rect: Rect,
        theme: Theme,
        preview: &inspect::MergedPreview,
    ) {
        if let Some(group) = preview.groups.get(self.preview_group) {
            self.preview_grid
                .paint(frame, rect, theme, &preview.headers, &group.rows);
        }
    }

    pub fn reset_workspace(&mut self, default_path: Option<PathBuf>) {
        *self = Self {
            profiles: std::mem::take(&mut self.profiles),
            profiles_loaded: self.profiles_loaded,
            profiles_path: std::mem::take(&mut self.profiles_path),
            ..Default::default()
        };
        self.set_path(default_path);
    }

    pub fn database_ready(&self) -> bool {
        self.profiles.contains_key(&self.profile_name)
            && !self.schema.trim().is_empty()
            && !self.table.trim().is_empty()
    }

    pub fn database_summary(&self) -> String {
        let Some(profile) = self.profiles.get(&self.profile_name) else {
            return "尚未选择 PostgreSQL 连接，请点击右侧「配置导入目标…」".into();
        };
        let schema = if self.schema.trim().is_empty() {
            "—"
        } else {
            self.schema.trim()
        };
        let table = if self.table.trim().is_empty() {
            "请填写目标表"
        } else {
            self.table.trim()
        };
        let mode = match self.strategy {
            "append" => " · 追加",
            "truncate" => " · 清空后导入",
            "replace" => " · 重建表",
            _ => "",
        };
        format!(
            "{} ({}@{}:{}/{}) → {schema}.{table}{mode}",
            self.profile_name, profile.user, profile.host, profile.port, profile.database
        )
    }

    pub fn profiles_updated(
        &mut self,
        profiles: DatabaseProfilesDto,
        selected: String,
        session_password: Option<String>,
    ) {
        self.database_password = session_password.unwrap_or_else(|| {
            if !selected.is_empty()
                && selected == self.profile_name
                && self.profiles.contains_key(&selected)
                && self.profiles.get(&selected) == profiles.profiles.get(&selected)
            {
                std::mem::take(&mut self.database_password)
            } else {
                String::new()
            }
        });
        self.profiles = profiles.profiles;
        self.profiles_path = profiles.config_path;
        self.profiles_loaded = true;
        self.profile_name = selected;
        self.remember_password = false;
        self.select_profile_editor(self.profile_name.clone());
    }

    fn select_profile_editor(&mut self, name: String) {
        let profile = self.profiles.get(&name).cloned().unwrap_or_default();
        self.editor = ProfileEditor {
            name: name.clone(),
            remember: !name.is_empty(),
            selected: name,
            profile,
            ..ProfileEditor::default()
        };
    }

    fn request(&self) -> Result<Destination> {
        if self.postgres {
            let Some(profile) = self.profiles.get(&self.profile_name) else {
                bail!("请先点击底栏「配置导入目标…」选择 PostgreSQL 连接");
            };
            if self.schema.trim().is_empty() || self.table.trim().is_empty() {
                bail!("请先点击底栏「配置导入目标…」填写 Schema 和目标表名");
            }
            Ok(Destination::Postgres {
                request: Box::new(DatabaseImportRequest {
                    profile_name: self.profile_name.clone(),
                    password: optional_password(&self.database_password),
                    remember_password: self.remember_password,
                    schema: self.schema.trim().to_owned(),
                    table: self.table.trim().to_owned(),
                    if_exists: self.strategy.to_owned(),
                    copy_format: self.format.to_owned(),
                    table_persistence: self.persistence.to_owned(),
                    empty_as_null: self.empty_as_null,
                    fast_mode: self.fast_mode,
                }),
                profile: profile.clone(),
            })
        } else {
            let trimmed = self.path_text.trim();
            if trimmed.is_empty() {
                bail!("请先在底栏选择或输入 Excel 输出路径");
            }
            let mut path = PathBuf::from(trimmed);
            if path.extension().is_none() {
                path.set_extension("xlsx");
            }
            Ok(Destination::Excel {
                path,
                overwrite: false,
            })
        }
    }
}

impl SheetForge {
    pub(super) fn output_page(&mut self, ui: &mut Ui<'_>) {
        let busy = self.is_busy();
        let selected = self.sources.iter().filter(|table| table.enabled).count();
        let output_ready = selected > 0 && !self.headers.is_empty();

        if !busy
            && !self.output_view.show_checks
            && output_ready
            && self.preview.is_none()
            && !self.output_view.preview_auto_attempted
        {
            self.request_merged_preview(ui);
        } else if !busy
            && self.output_view.show_checks
            && selected > 0
            && self.issues.is_none()
            && !self.output_view.check_auto_attempted
        {
            self.check(ui, None);
        }

        let mut refresh_preview = false;
        let mut run_check = false;
        let mut export_report = false;

        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui
                .button("合并结果预览")
                .icon(IconName::Eye)
                .variant(tab(!self.output_view.show_checks))
                .small()
                .clicked()
            {
                self.output_view.show_checks = false;
            }
            let errors = self.issues.as_ref().map_or(0, |issues| {
                issues
                    .iter()
                    .filter(|issue| issue.level == IssueLevel::Error)
                    .count()
            });
            let check_label = if errors == 0 {
                "合并前检查报告".into()
            } else {
                format!("合并前检查报告 · {errors} 项阻断")
            };
            if ui
                .button(check_label)
                .icon(IconName::List)
                .variant(tab(self.output_view.show_checks))
                .small()
                .clicked()
            {
                self.output_view.show_checks = true;
            }
            ui.spacer();
            if !self.output_view.show_checks {
                if ui
                    .button("刷新预览")
                    .icon(IconName::Refresh)
                    .outline()
                    .small()
                    .disabled(busy || !output_ready)
                    .clicked()
                {
                    refresh_preview = true;
                }
            } else {
                if ui
                    .button("重新检查")
                    .icon(IconName::Refresh)
                    .outline()
                    .small()
                    .disabled(busy || selected == 0)
                    .clicked()
                {
                    run_check = true;
                }
                if ui
                    .button("导出报告")
                    .outline()
                    .small()
                    .disabled(busy || (self.issues.is_none() && self.warnings.is_empty()))
                    .clicked()
                {
                    export_report = true;
                }
            }
        });

        if refresh_preview {
            self.request_merged_preview(ui);
        } else if run_check {
            self.check(ui, None);
        } else if export_report {
            self.export_check_report(ui);
        }

        ui.column()
            .fill()
            .p(14)
            .gap(10)
            .bg_surface()
            .bordered()
            .rounded_lg()
            .children(|ui| {
                if selected == 0 {
                    ui.column().fill().center().gap(9).children(|ui| {
                        ui.heading("请先在「01 数据源」添加并勾选工作表");
                        if ui.button("前往数据源").outline().clicked() {
                            self.page = Page::Sources;
                        }
                    });
                } else if self.output_view.show_checks {
                    self.show_issues(ui);
                } else if let Some(preview) = &self.preview {
                    if preview.groups.is_empty() {
                        ui.column().fill().center().gap(6).children(|ui| {
                            ui.heading("暂无可预览的来源");
                            ui.text("当前筛选条件下没有可展示的来源样本。")
                                .text_sm()
                                .muted();
                        });
                    } else {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text("查看来源（每表前 5 行）").text_sm().muted();
                            if ui
                                .select(
                                    &mut self.output_view.preview_group,
                                    &self.output_view.preview_group_options,
                                )
                                .aria_label("预览来源表")
                                .small()
                                .w_fill()
                                .changed()
                            {
                                self.output_view.preview_grid.reset();
                            }
                        });
                        if let Some(group) = preview.groups.get(self.output_view.preview_group) {
                            let grid_state = &mut self.output_view.preview_grid;
                            ui.key(group.source_index, |ui| {
                                grid_state.show(
                                    ui,
                                    TAG_MERGED_PREVIEW,
                                    &preview.headers,
                                    &group.rows,
                                );
                            });
                        }
                    }
                } else if self.job.is_some() {
                    ui.column().fill().center().gap(8).children(|ui| {
                        ui.spinner().size(22);
                        ui.text("正在生成合并样本…").muted();
                    });
                } else {
                    ui.column().fill().center().gap(8).children(|ui| {
                        let accent = ui.theme().accent;
                        ui.icon(IconName::Table).size(25).text_color(accent);
                        ui.heading("暂无合并样本");
                        ui.text("请确认至少有一列启用的输出字段，或点击右上角「刷新预览」。")
                            .text_sm()
                            .muted();
                    });
                }
            });
    }

    fn export_check_report(&mut self, ui: &mut Ui<'_>) {
        let checks = self.issues.as_deref().unwrap_or_default();
        let mut entries = checks
            .iter()
            .map(|issue| {
                format!(
                    "[{}] {}\n{}",
                    issue_level(issue.level),
                    issue.title,
                    issue.detail
                )
            })
            .collect::<Vec<_>>();
        entries.extend(
            self.warnings
                .iter()
                .map(|warning| format!("[警告] 读取提示\n{warning}")),
        );
        if entries.is_empty() {
            entries.push("检查通过".into());
        }
        self.output_view.pending_report = Some(entries.join("\n\n"));
        self.open_picker(ui, DialogKind::SaveReport, jobs::save_report_dialog);
    }

    fn show_issues(&mut self, ui: &mut Ui<'_>) {
        if self.issues.is_none() && self.warnings.is_empty() {
            if self.job.is_some() {
                ui.column().fill().center().gap(8).children(|ui| {
                    ui.spinner().size(22);
                    ui.text("正在执行合并前检查…").muted();
                });
            } else {
                ui.column().fill().center().gap(6).children(|ui| {
                    ui.text("点击右上角「重新检查」，查看字段差异与输出限制。")
                        .muted();
                });
            }
            return;
        }
        let checks = self.issues.as_deref().unwrap_or_default();
        let total = checks.len() + self.warnings.len();
        if total == 0 {
            ui.column().fill().center().gap(6).children(|ui| {
                let accent = ui.theme().accent;
                ui.icon(IconName::Check).size(26).text_color(accent);
                ui.heading("检查通过，未发现问题");
                ui.text("可以直接点击底栏「开始合并」或「导入数据库」。")
                    .text_sm()
                    .muted();
            });
            return;
        }
        let errors = checks
            .iter()
            .filter(|issue| issue.level == IssueLevel::Error)
            .count();
        let warnings = checks
            .iter()
            .filter(|issue| issue.level == IssueLevel::Warning)
            .count()
            + self.warnings.len();
        let infos = checks
            .iter()
            .filter(|issue| issue.level == IssueLevel::Info)
            .count();
        ui.text(format_args!(
            "共 {total} 条检查记录：{errors} 项阻断 · {warnings} 项警告 · {infos} 项提示"
        ))
        .text_sm()
        .muted();

        let theme = ui.theme();
        ui.scroll().fill().children(|ui| {
            ui.column().w_fill().gap(8).children(|ui| {
                for issue in checks {
                    let badge_color = match issue.level {
                        IssueLevel::Error => theme.danger,
                        IssueLevel::Warning => theme.accent,
                        IssueLevel::Info => theme.muted_foreground,
                    };
                    issue_card(
                        ui,
                        issue_level(issue.level),
                        badge_color,
                        &issue.title,
                        &issue.detail,
                    );
                }
                for warning in &self.warnings {
                    issue_card(ui, "警告", theme.accent, "文件读取提示", warning);
                }
            });
        });
    }

    pub(super) fn open_profiles_manager(&mut self, ui: &mut Ui<'_>) {
        if !self.output_view.profiles_loaded {
            self.load_profiles();
        }
        let current = self.output_view.profile_name.clone();
        self.output_view.select_profile_editor(current);
        self.status.clear();
        self.error = None;
        ui.open_dialog("profiles");
    }

    pub(super) fn open_database_target_dialog(&mut self, ui: &mut Ui<'_>) {
        if !self.output_view.profiles_loaded {
            self.load_profiles();
        }
        if self.output_view.profiles.is_empty() {
            self.open_profiles_manager(ui);
        } else {
            ui.open_dialog("database-target");
        }
    }

    fn load_profiles(&mut self) {
        match database::get_profiles() {
            Ok(profiles) => {
                let selected = profiles
                    .profiles
                    .first_key_value()
                    .map_or_else(String::new, |(name, _)| name.clone());
                self.output_view.profiles_updated(profiles, selected, None);
            }
            Err(error) => {
                self.output_view.profiles_loaded = true;
                self.report_error(format!("{error:#}"));
            }
        }
    }

    pub(super) fn accept_output_path(&mut self, mut path: PathBuf) {
        if path.extension().is_none() {
            path.set_extension("xlsx");
        }
        if let Err(error) = self.validate_excel_output(&path) {
            self.report_error(error.to_string());
            return;
        }
        self.output_view.set_path(Some(path));
        self.error = None;
    }

    fn validate_excel_output(&self, path: &Path) -> Result<()> {
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx"))
        {
            bail!("输出文件必须使用 .xlsx 扩展名");
        }
        if path.is_dir() {
            bail!("输出位置是一个文件夹");
        }
        let canonical = path.canonicalize().ok();
        if self.sources.iter().any(|source| {
            source.path == path
                || canonical.as_ref().is_some_and(|canonical| {
                    source.path.canonicalize().as_ref().ok() == Some(canonical)
                })
        }) {
            bail!("输出文件与源表文件相同，请选择其他位置");
        }
        Ok(())
    }

    pub(super) fn start_output(&mut self, ui: &mut Ui<'_>) {
        match self.output_view.request() {
            Ok(Destination::Excel { path, overwrite }) => {
                if let Err(error) = self.validate_excel_output(&path) {
                    self.report_error(error.to_string());
                } else {
                    self.output_view.set_path(Some(path.clone()));
                    self.check(ui, Some(Destination::Excel { path, overwrite }));
                }
            }
            Ok(destination) => self.check(ui, Some(destination)),
            Err(error) => {
                self.report_error(error.to_string());
                if self.output_view.postgres {
                    self.open_database_target_dialog(ui);
                }
            }
        }
    }

    pub(super) fn proceed_after_check(&mut self, ui: &mut Ui<'_>, destination: Destination) {
        match &destination {
            Destination::Excel { path, .. } => {
                match self.validate_excel_output(path).and_then(|()| {
                    path.try_exists()
                        .map_err(|error| anyhow::anyhow!("无法检查 {}：{error}", path.display()))
                }) {
                    Ok(true) => {
                        self.output_view.overwrite_path = Some(path.clone());
                        ui.open_dialog("replace-xlsx");
                    }
                    Ok(false) => self.export(ui, destination),
                    Err(error) => self.report_error(error.to_string()),
                }
            }
            Destination::Postgres { request, .. }
                if matches!(request.if_exists.as_str(), "truncate" | "replace") =>
            {
                self.confirmation = Some(destination);
                ui.open_dialog("confirm-database");
            }
            Destination::Postgres { .. } => self.export(ui, destination),
        }
    }

    pub(super) fn output_dialogs(&mut self, ui: &mut Ui<'_>) {
        if let Some(path) = &self.output_view.overwrite_path {
            let confirmed = ui
                .dialog("replace-xlsx")
                .title("覆盖 Excel 文件？")
                .children(|ui| {
                    ui.text(path.display()).w_fill();
                    ui.text("没有数据行时会保留原文件。").muted();
                    ui.row().w_fill().justify_end().gap(8).children(|ui| {
                        if ui.button("取消").outline().clicked() {
                            ui.close_dialog("replace-xlsx");
                        }
                        ui.button("覆盖并继续").danger().clicked()
                    })
                });
            if confirmed == Some(true) {
                let path = path.clone();
                ui.close_dialog("replace-xlsx");
                match self.validate_excel_output(&path) {
                    Ok(()) => self.export(
                        ui,
                        Destination::Excel {
                            path,
                            overwrite: true,
                        },
                    ),
                    Err(error) => self.report_error(error.to_string()),
                }
            }
            if !ui.is_dialog_open("replace-xlsx") {
                self.output_view.overwrite_path = None;
            }
        }
        if let Some(Destination::Postgres { request, profile }) = &self.confirmation {
            let (title, action) = if request.if_exists == "truncate" {
                ("清空数据库表？", "清空并导入")
            } else {
                ("重建数据库表？", "重建并导入")
            };
            let confirmed = ui.dialog("confirm-database").title(title).children(|ui| {
                ui.text(format_args!(
                    "{} · {}:{}/{}",
                    profile.user, profile.host, profile.port, profile.database
                ))
                .w_fill();
                ui.text(format_args!(
                    "{}.{} 中的原数据将被移除。若没有可导入的数据行，操作会回滚。",
                    request.schema, request.table
                ))
                .w_fill();
                ui.row().w_fill().justify_end().gap(8).children(|ui| {
                    if ui.button("取消").outline().clicked() {
                        ui.close_dialog("confirm-database");
                    }
                    ui.button(action).danger().clicked()
                })
            });
            if confirmed == Some(true) {
                ui.close_dialog("confirm-database");
                if let Some(destination) = self.confirmation.take() {
                    self.export(ui, destination);
                }
            } else if !ui.is_dialog_open("confirm-database") {
                self.confirmation = None;
            }
        }
        self.database_target_dialog(ui);
        self.profile_editor(ui);
    }

    fn database_target_dialog(&mut self, ui: &mut Ui<'_>) {
        let mut manage_profiles = false;
        let busy = self.is_busy();
        ui.dialog("database-target")
            .title("配置 PostgreSQL 导入目标")
            .children(|ui| {
                let view = &mut self.output_view;
                ui.column().w(440).gap(9).disabled(busy).children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text("使用已保存的连接").text_sm().font_semibold();
                        ui.spacer();
                        if ui
                            .button("管理连接…")
                            .icon(IconName::Settings)
                            .outline()
                            .small()
                            .clicked()
                        {
                            manage_profiles = true;
                        }
                    });
                    let choices = profile_choices(&view.profiles, "选择连接");
                    if ui
                        .select(&mut view.profile_name, &choices)
                        .aria_label("PostgreSQL 连接")
                        .w_fill()
                        .changed()
                    {
                        view.database_password.clear();
                        view.remember_password = false;
                    }
                    ui.text_input(&mut view.database_password)
                        .placeholder("密码（留空则使用系统凭据）")
                        .aria_label("导入密码")
                        .password()
                        .w_fill();
                    ui.checkbox(&mut view.remember_password, "记住本次密码到系统凭据");
                    ui.separator();
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.column().w(140).gap(4).children(|ui| {
                            ui.text("Schema").text_sm().muted();
                            ui.text_input(&mut view.schema)
                                .placeholder("public")
                                .aria_label("目标 Schema")
                                .w_fill();
                        });
                        ui.column().w_fill().gap(4).children(|ui| {
                            ui.text("目标表名").text_sm().muted();
                            ui.text_input(&mut view.table)
                                .placeholder("例如：customer_data")
                                .aria_label("目标表名")
                                .w_fill();
                        });
                    });
                    ui.text("目标表已存在时").text_sm().muted();
                    ui.select(&mut view.strategy, &STRATEGIES)
                        .aria_label("目标表已存在时")
                        .w_fill();
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.column().w_fill().gap(4).children(|ui| {
                            ui.text("COPY 格式").text_sm().muted();
                            ui.select(
                                &mut view.format,
                                &[("binary", "二进制 COPY（推荐）"), ("text", "文本 COPY")],
                            )
                            .aria_label("COPY 格式")
                            .w_fill();
                        });
                        ui.column().w_fill().gap(4).children(|ui| {
                            ui.text("表持久性").text_sm().muted();
                            ui.select(
                                &mut view.persistence,
                                &[("logged", "持久表"), ("unlogged", "UNLOGGED 表")],
                            )
                            .aria_label("表持久性")
                            .w_fill();
                        });
                    });
                    ui.row().w_fill().gap(14).children(|ui| {
                        ui.checkbox(&mut view.empty_as_null, "空值写入 NULL").tooltip("关闭后保留 CSV 空字符串。缺少的列始终写入 NULL。");
                        ui.checkbox(&mut view.fast_mode, "快速模式")
                            .tooltip("启用异步提交，意外停机时可能丢失最近提交。新建或重建表时自动使用 COPY FREEZE，与此开关无关。");
                    });
                    ui.row().w_fill().justify_end().children(|ui| {
                        if ui.button("完成").primary().clicked() {
                            ui.close_dialog("database-target");
                        }
                    });
                });
            });
        if manage_profiles {
            ui.close_dialog("database-target");
            self.open_profiles_manager(ui);
        }
    }

    fn profile_editor(&mut self, ui: &mut Ui<'_>) {
        let busy = self.is_busy();
        let view = &mut self.output_view;
        let mut test = false;
        let mut save = false;
        let mut delete = false;
        let mut set_wal = false;
        let mut switched = false;
        let mut close = false;
        ui.sheet("profiles")
            .side(Side::Right)
            .size(450)
            .title("管理数据库连接")
            .children(|ui| {
                ui.scroll().fill().children(|ui| {
                    ui.column().w_fill().gap(8).disabled(busy).children(|ui| {
                        let choices = profile_choices(&view.profiles, "新建连接");
                        let mut selected = view.editor.selected.clone();
                        if ui.select(&mut selected, &choices).w_fill().changed() {
                            view.select_profile_editor(selected);
                            switched = true;
                        }
                        let editor = &mut view.editor;
                        if editor.wal_confirm && editor.saved_target(&view.profiles) {
                            let profile = &editor.profile;
                            ui.text("将 WAL 缓冲区设置为 64 MB？").w_fill();
                            ui.text(format_args!(
                                "连接「{}」\n{}@{}:{}/{}",
                                editor.selected, profile.user, profile.host, profile.port, profile.database
                            )).w_fill().selectable();
                            ui.text("此设置影响该 PostgreSQL 实例上的所有数据库，需要服务器配置权限。当前值已达到或超过 64 MB 时不会修改。").w_fill();
                            ui.text("写入后需管理员安排重启才会生效。SheetForge 不会重启服务。").w_fill();
                            ui.row().gap(8).children(|ui| {
                                if ui.button("取消").outline().clicked() {
                                    editor.wal_confirm = false;
                                }
                                set_wal = ui.button("确认写入 64 MB").primary().clicked();
                            });
                            return;
                        }
                        ui.text("连接名称").text_sm().muted();
                        if ui
                            .text_input(&mut editor.name)
                            .aria_label("连接名称")
                            .w_fill()
                            .changed()
                        {
                            editor.overwrite_confirm = false;
                        }
                        let previous_profile = editor.profile.clone();
                        ui.text("主机 / 端口").text_sm().muted();
                        ui.row().w_fill().gap(8).children(|ui| {
                            ui.text_input(&mut editor.profile.host)
                                .aria_label("主机")
                                .w_fill();
                            ui.number_input(&mut editor.profile.port, 1..=u16::MAX)
                                .aria_label("端口")
                                .w(110);
                        });
                        ui.text("数据库").text_sm().muted();
                        ui.text_input(&mut editor.profile.database)
                            .aria_label("数据库")
                            .w_fill();
                        ui.text("用户名").text_sm().muted();
                        ui.text_input(&mut editor.profile.user)
                            .aria_label("用户名")
                            .w_fill();
                        ui.text("SSL 模式").text_sm().muted();
                        let mut ssl = SSL
                            .iter()
                            .find(|(mode, _)| *mode == editor.profile.sslmode)
                            .map_or("prefer", |(mode, _)| *mode);
                        if ui
                            .select(&mut ssl, &SSL)
                            .aria_label("SSL 模式")
                            .w_fill()
                            .changed()
                        {
                            editor.profile.sslmode = ssl.into();
                        }
                        if editor.profile != previous_profile {
                            editor.password.clear();
                            editor.wal_confirm = false;
                        }
                        ui.text_input(&mut editor.password)
                            .placeholder("密码（留空使用系统凭据）")
                            .password()
                            .w_fill();
                        ui.checkbox(&mut editor.remember, "在系统凭据中记住密码");
                        if editor.delete_confirm {
                            ui.text(format_args!(
                                "删除连接「{}」及其系统凭据？",
                                editor.selected
                            ))
                            .w_fill();
                            ui.row().gap(8).children(|ui| {
                                if ui.button("取消").outline().clicked() {
                                    editor.delete_confirm = false;
                                }
                                delete = ui.button("确认删除").danger().clicked();
                            });
                        } else {
                            let name = editor.name.trim();
                            let overwriting =
                                name != editor.selected && view.profiles.contains_key(name);
                            if overwriting && editor.overwrite_confirm {
                                ui.text(format_args!("再次保存将覆盖连接「{name}」。"))
                                    .muted();
                            }
                            ui.row().gap(8).children(|ui| {
                                test = ui.button("测试连接").outline().clicked();
                                if ui
                                    .button("保存连接")
                                    .primary()
                                    .disabled(name.is_empty())
                                    .clicked()
                                {
                                    save = !overwriting || editor.overwrite_confirm;
                                    editor.overwrite_confirm = overwriting && !save;
                                }
                                if ui
                                    .button("删除")
                                    .ghost()
                                    .disabled(editor.selected.is_empty())
                                    .clicked()
                                {
                                    editor.delete_confirm = true;
                                }
                            });
                            let saved = editor.saved_target(&view.profiles);
                            if ui.button("设置 WAL 缓冲区为 64 MB").outline().disabled(!saved).clicked() {
                                editor.wal_confirm = true;
                                self.error = None;
                                self.status.clear();
                            }
                            if !saved {
                                ui.text("请先选择已保存的连接，或保存连接更改。").text_sm().muted();
                            }
                        }
                        ui.text(&view.profiles_path)
                            .text_sm()
                            .muted()
                            .w_fill()
                            .truncate()
                            .tooltip(&view.profiles_path);
                    });
                });
                if let Some(error) = &self.error {
                    let danger = ui.theme().danger;
                    ui.scroll().w_fill().max_h(105).children(|ui| {
                        ui.text(error).w_fill().selectable().text_color(danger);
                    });
                } else if !self.status.is_empty() {
                    ui.text(&self.status).w_fill().muted();
                }
                ui.row().w_fill().justify_end().children(|ui| {
                    close = ui.button("完成").outline().clicked();
                });
            });
        if switched {
            self.status.clear();
            self.error = None;
        }
        if close {
            ui.close_dialog("profiles");
        }
        if set_wal && !busy && view.editor.saved_target(&view.profiles) {
            view.editor.wal_confirm = false;
            let name = view.editor.selected.clone();
            let profile = view.editor.profile.clone();
            let password = optional_password(&view.editor.password).or_else(|| {
                (name == view.profile_name)
                    .then(|| optional_password(&view.database_password))
                    .flatten()
            });
            self.start_write(ui, "正在写入 PostgreSQL 配置…", move |_| {
                jobs::runtime()?
                    .block_on(database::set_wal_buffers(name, profile, password))
                    .map(Completed::Status)
            });
        } else if test {
            let name = view
                .editor
                .saved_target(&view.profiles)
                .then(|| view.editor.selected.clone());
            let profile = view.editor.profile.clone();
            let password = optional_password(&view.editor.password);
            self.start(ui, "正在连接 PostgreSQL…", move |_| {
                let info = jobs::runtime()?
                    .block_on(database::test_connection(name, profile, password))?;
                Ok(Completed::Status(format!(
                    "连接成功 · {} @ {} · {} ms",
                    info.user, info.database, info.elapsed_ms
                )))
            });
        } else if save {
            let name = view.editor.name.trim().to_owned();
            let profile = view.editor.profile.clone();
            let password = optional_password(&view.editor.password);
            let remember = view.editor.remember;
            self.start_write(ui, "正在保存连接…", move |_| {
                let status =
                    database::save_profile(name.clone(), profile, password.clone(), remember)?;
                Ok(Completed::Profiles {
                    profiles: database::get_profiles()?,
                    selected: name,
                    status: status.unwrap_or_else(|| "连接已保存".into()),
                    session_password: password,
                })
            });
        } else if delete {
            let name = view.editor.selected.clone();
            self.start_write(ui, "正在删除连接…", move |_| {
                database::delete_profile(name)?;
                Ok(Completed::Profiles {
                    profiles: database::get_profiles()?,
                    selected: String::new(),
                    status: "连接已删除".into(),
                    session_password: None,
                })
            });
        } else if !busy && !ui.is_dialog_open("profiles") {
            view.editor.password.clear();
        }
    }
}

fn issue_card(ui: &mut Ui<'_>, level: &str, badge_color: cpui::Color, title: &str, detail: &str) {
    ui.column()
        .w_fill()
        .p(10)
        .gap(4)
        .bg_muted()
        .bordered()
        .rounded_md()
        .children(|ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text(format_args!("[{level}]"))
                    .text_sm()
                    .font_bold()
                    .text_color(badge_color);
                ui.text(title).font_semibold().w_fill();
            });
            ui.text(detail).text_sm().w_fill().selectable();
        });
}

fn optional_password(password: &str) -> Option<String> {
    (!password.is_empty()).then(|| password.to_owned())
}

fn profile_choices(
    profiles: &BTreeMap<String, ConnectionProfile>,
    placeholder: &str,
) -> Vec<(String, String)> {
    std::iter::once((String::new(), placeholder.to_owned()))
        .chain(profiles.keys().map(|name| (name.clone(), name.clone())))
        .collect()
}

fn tab(active: bool) -> ButtonVariant {
    if active {
        ButtonVariant::Primary
    } else {
        ButtonVariant::Outline
    }
}

fn issue_level(level: IssueLevel) -> &'static str {
    match level {
        IssueLevel::Error => "阻断",
        IssueLevel::Warning => "警告",
        IssueLevel::Info => "提示",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_identity_and_workspace_boundaries_clear_transient_credentials() {
        let mut view = OutputView {
            postgres: true,
            table: "target".into(),
            strategy: "append",
            ..Default::default()
        };
        let make = |host: &str| DatabaseProfilesDto {
            profiles: BTreeMap::from([(
                "A".into(),
                ConnectionProfile {
                    host: host.into(),
                    ..Default::default()
                },
            )]),
            config_path: "".into(),
        };
        view.profiles_updated(make("first.invalid"), "A".into(), Some("dummy".into()));
        view.profiles_updated(make("first.invalid"), "A".into(), None);
        assert_eq!(view.database_password, "dummy");
        view.profiles_updated(make("second.invalid"), "A".into(), None);
        let Destination::Postgres { request, .. } = view.request().unwrap() else {
            panic!()
        };
        assert!(request.password.is_none());
        view.reset_workspace(None);
        assert!(!view.database_ready() && !view.postgres);
        assert_eq!(view.strategy, "abort");
        assert!(view.profiles.contains_key("A"));
    }

    #[test]
    fn wal_confirmation_tracks_only_the_selected_saved_server() {
        use cpui::{App, Context, Offscreen};
        #[derive(Default)]
        struct Host(SheetForge);
        impl App for Host {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                if !ui.is_dialog_open("profiles") {
                    ui.open_dialog("profiles");
                }
                self.0.profile_editor(ui);
            }
        }
        let mut host = Host::default();
        let view = &mut host.0.output_view;
        assert!(!view.editor.saved_target(&view.profiles));
        let first = ConnectionProfile {
            host: "db.example".into(),
            port: 6543,
            ..Default::default()
        };
        view.profiles.insert("一".into(), first);
        view.profiles
            .insert("二".into(), ConnectionProfile::default());
        view.select_profile_editor("一".into());
        assert!(view.editor.saved_target(&view.profiles));
        view.editor.profile.port = 4321;
        assert!(!view.editor.saved_target(&view.profiles));
        view.select_profile_editor("一".into());
        let mut target = Offscreen::new(1024.0, 800.0, 1.0).unwrap();
        let mut context = Context::new(Theme {
            motion: 0.,
            ..Theme::light()
        });
        let mut render = |host: &mut Host| {
            context.frame(&mut target, host);
            context
                .accessibility()
                .nodes
                .into_iter()
                .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_owned))
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert!(render(&mut host).contains("设置 WAL 缓冲区为 64 MB"));
        host.0.output_view.editor.wal_confirm = true;
        let labels = render(&mut host);
        for text in [
            "db.example:6543",
            "所有数据库",
            "管理员安排重启",
            "确认写入 64 MB",
            "取消",
        ] {
            assert!(labels.contains(text), "{labels}");
        }
        host.0.output_view.select_profile_editor("二".into());
        assert!(!host.0.output_view.editor.wal_confirm);
        assert!(!render(&mut host).contains("确认写入"));
        assert!(!host.0.is_busy());
    }

    #[test]
    fn database_request_keeps_the_displayed_target_and_session_password() {
        let selected = "test".to_owned();
        let mut view = OutputView {
            postgres: true,
            table: "target".into(),
            strategy: "replace",
            ..OutputView::default()
        };
        let profile = ConnectionProfile {
            host: "old-db.example".into(),
            ..ConnectionProfile::default()
        };
        let profiles = DatabaseProfilesDto {
            profiles: BTreeMap::from([(selected.clone(), profile)]),
            config_path: String::new(),
        };
        view.profiles_updated(profiles, selected.clone(), Some("sample".into()));
        let Destination::Postgres { request, profile } = view.request().unwrap() else {
            panic!("expected a PostgreSQL request");
        };
        view.profiles.get_mut(&selected).unwrap().host = "new-db.example".into();
        assert_eq!(profile.host, "old-db.example");
        assert_eq!(request.if_exists, "replace");
        assert_eq!(request.password.as_deref(), Some("sample"));
        assert!(!request.remember_password);
    }

    #[test]
    fn excel_request_reads_and_normalizes_inline_path_text() {
        let mut view = OutputView {
            path_text: "  C:\\tmp\\report  ".into(),
            ..OutputView::default()
        };
        view.sync_path_from_text();
        let Destination::Excel { path, overwrite } = view.request().unwrap() else {
            panic!("expected Excel destination");
        };
        assert_eq!(path, PathBuf::from("C:\\tmp\\report.xlsx"));
        assert!(!overwrite);
    }
}
