use super::{
    jobs,
    sources::{preview_grid, PreviewGridState},
    Completed, Destination, SheetForge,
};
use crate::{
    database::{self, DatabaseImportRequest, DatabaseProfilesDto},
    inspect::{self, IssueLevel},
    pg_import::config::ConnectionProfile,
};
use anyhow::{bail, Result};
use cpui::{FileDialog, IconName, Side, TableColumn, Ui};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const STRATEGIES: [(&str, &str); 4] = [
    ("abort", "目标存在时中止"),
    ("append", "追加"),
    ("truncate", "清空后导入"),
    ("replace", "重建目标表"),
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
}

pub(super) struct OutputView {
    pub postgres: bool,
    pub path: Option<PathBuf>,
    pub show_checks: bool,
    pub pending_report: Option<String>,
    preview_group: usize,
    preview_group_options: Vec<(usize, String)>,
    preview_grid: PreviewGridState,
    selected_issue: Option<usize>,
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
            show_checks: false,
            pending_report: None,
            preview_group: 0,
            preview_group_options: Vec::new(),
            preview_grid: PreviewGridState::default(),
            selected_issue: None,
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
    pub fn select_first_issue(&mut self) {
        self.selected_issue = Some(0);
    }

    pub fn set_preview(&mut self, preview: &inspect::MergedPreview) {
        self.show_checks = false;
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
    }

    pub fn reset_workspace(&mut self, default_path: Option<PathBuf>) {
        self.path = default_path;
        self.show_checks = false;
        self.pending_report = None;
        self.preview_group = 0;
        self.preview_group_options.clear();
        self.preview_grid.reset();
        self.selected_issue = None;
        self.overwrite_path = None;
    }

    pub fn profiles_updated(
        &mut self,
        profiles: DatabaseProfilesDto,
        selected: String,
        session_password: Option<String>,
    ) {
        self.database_password = session_password.unwrap_or_else(|| {
            if !selected.is_empty() && selected == self.profile_name {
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
                bail!("请先选择 PostgreSQL 连接");
            };
            if self.schema.trim().is_empty() || self.table.trim().is_empty() {
                bail!("请填写 schema 和目标表名");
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
            let Some(path) = &self.path else {
                bail!("请选择 Excel 输出位置")
            };
            Ok(Destination::Excel {
                path: path.clone(),
                overwrite: false,
            })
        }
    }
}

impl SheetForge {
    pub(super) fn output_page(&mut self, ui: &mut Ui<'_>) {
        let busy = self.job.is_some();
        let selected = self.sources.iter().filter(|table| table.enabled).count();
        let output_ready = selected > 0 && !self.headers.is_empty();
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.title("预览与输出");
            ui.spacer();
            if ui
                .button("生成样本")
                .icon(IconName::Eye)
                .outline()
                .disabled(busy || !output_ready)
                .clicked()
            {
                let tables = self.sources.clone();
                let options = self.options.clone();
                self.start(ui, "正在生成合并样本…", move |_| {
                    Ok(Completed::Preview(inspect::preview_merged(
                        &tables, &options, 5,
                    )?))
                });
            }
            if ui
                .button("合并前检查")
                .icon(IconName::List)
                .outline()
                .disabled(busy || selected == 0)
                .clicked()
            {
                self.check(ui, None);
            }
        });
        ui.row().fill().gap(13).children(|ui| {
            ui.column().fill().gap(8).children(|ui| self.results(ui));
            ui.scroll().w(283).h_fill().children(|ui| {
                self.destination_panel(ui, busy, output_ready);
            });
        });
    }

    fn results(&mut self, ui: &mut Ui<'_>) {
        ui.row().w_fill().gap(6).items_center().children(|ui| {
            if ui
                .button("合并样本")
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
            let check = if errors == 0 {
                "检查报告".into()
            } else {
                format!("检查报告 · {errors} 项阻断")
            };
            if ui
                .button(check)
                .variant(tab(self.output_view.show_checks))
                .small()
                .clicked()
            {
                self.output_view.show_checks = true;
            }
        });
        ui.column()
            .fill()
            .p(14)
            .gap(8)
            .bg_surface()
            .bordered()
            .rounded_lg()
            .children(|ui| {
                if self.output_view.show_checks {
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
                        if ui
                            .select(
                                &mut self.output_view.preview_group,
                                &self.output_view.preview_group_options,
                            )
                            .w_fill()
                            .changed()
                        {
                            self.output_view.preview_grid.reset();
                        }
                        if let Some(group) = preview.groups.get(self.output_view.preview_group) {
                            let grid_state = &mut self.output_view.preview_grid;
                            ui.key(group.source_index, |ui| {
                                preview_grid(ui, &preview.headers, &group.rows, grid_state);
                            });
                        }
                    }
                } else {
                    ui.column().fill().center().gap(8).children(|ui| {
                        let accent = ui.theme().accent;
                        ui.icon(IconName::Table).size(25).text_color(accent);
                        ui.heading("合并样本");
                        ui.text("生成样本后，可查看每个来源的前 5 行输出。")
                            .text_sm()
                            .muted();
                    });
                }
            });
    }

    fn show_issues(&mut self, ui: &mut Ui<'_>) {
        let checked = self.issues.is_some();
        if !checked && self.warnings.is_empty() {
            ui.text("运行合并前检查，查看字段差异与输出限制。").muted();
            return;
        }
        let checks = self.issues.as_deref().unwrap_or_default();
        let total = checks.len() + self.warnings.len();
        ui.row().w_fill().justify_end().children(|ui| {
            if ui
                .button("导出报告")
                .outline()
                .small()
                .disabled(self.job.is_some())
                .clicked()
            {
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
                ui.show_file_dialog(
                    "save-report",
                    FileDialog::save_file()
                        .title("导出检查报告")
                        .file_name("合并检查报告.txt")
                        .filter("文本报告", &["txt"]),
                );
            }
        });
        if total == 0 {
            ui.heading("检查通过");
            return;
        }
        let columns = [
            TableColumn::new("级别").w(68),
            TableColumn::new("检查项").w_fill(),
        ];
        ui.table(&columns, total)
            .h_fill()
            .selected(&mut self.output_view.selected_issue)
            .show(|row, index| {
                if let Some(issue) = checks.get(index) {
                    row.text(issue_level(issue.level));
                    row.text(&issue.title).tooltip(&issue.detail);
                } else {
                    row.text("警告");
                    row.text("读取提示")
                        .tooltip(&self.warnings[index - checks.len()]);
                }
            });
        let detail = self.output_view.selected_issue.and_then(|index| {
            checks
                .get(index)
                .map(|issue| &issue.detail)
                .or_else(|| self.warnings.get(index.saturating_sub(checks.len())))
        });
        if let Some(detail) = detail {
            ui.scroll().w_fill().max_h(130).children(|ui| {
                ui.text(detail).w_fill().selectable();
            });
        }
    }

    fn destination_panel(&mut self, ui: &mut Ui<'_>, busy: bool, ready: bool) {
        ui.column()
            .w_fill()
            .gap(9)
            .p(12)
            .bg_surface()
            .bordered()
            .rounded_lg()
            .disabled(busy)
            .children(|ui| {
                ui.heading("输出目标");
                if ui
                    .select(
                        &mut self.output_view.postgres,
                        &[(false, "Excel 文件"), (true, "PostgreSQL")],
                    )
                    .w_fill()
                    .changed()
                {
                    self.issues = None;
                }
                if self.output_view.postgres {
                    self.database_target(ui);
                } else {
                    ui.text("保存位置").text_sm().muted();
                    let path = self.output_view.path.as_ref().map_or_else(
                        || "请选择输出文件".into(),
                        |path| path.display().to_string(),
                    );
                    ui.text(&path).w_fill().text_sm().truncate().tooltip(&path);
                    if ui
                        .button("选择输出文件")
                        .icon(IconName::FolderOpen)
                        .outline()
                        .w_fill()
                        .clicked()
                    {
                        let mut dialog = FileDialog::save_file()
                            .title("保存合并后的 Excel 文件")
                            .file_name("合并结果.xlsx")
                            .filter("Excel 文件", &["xlsx"]);
                        if let Some(path) = &self.output_view.path {
                            if let Some(directory) = path.parent() {
                                dialog = dialog.directory(directory);
                            }
                            if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                                dialog = dialog.file_name(name);
                            }
                        }
                        ui.show_file_dialog("xlsx-output", dialog);
                    }
                }
                ui.separator();
                let label = if self.output_view.postgres {
                    "检查并导入"
                } else {
                    "检查并导出"
                };
                if ui
                    .button(label)
                    .primary()
                    .w_fill()
                    .disabled(!ready)
                    .clicked()
                {
                    self.start_output(ui);
                }
            });
    }

    fn database_target(&mut self, ui: &mut Ui<'_>) {
        if !self.output_view.profiles_loaded {
            self.load_profiles();
        }
        let view = &mut self.output_view;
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
        if ui
            .button("管理数据库连接")
            .icon(IconName::Settings)
            .outline()
            .w_fill()
            .clicked()
        {
            view.select_profile_editor(view.profile_name.clone());
            self.status.clear();
            self.error = None;
            ui.open_dialog("profiles");
        }
        ui.text_input(&mut view.database_password)
            .placeholder("密码（留空使用系统凭据）")
            .aria_label("导入密码")
            .password()
            .w_fill();
        ui.checkbox(&mut view.remember_password, "记住本次密码");
        ui.text_input(&mut view.schema)
            .placeholder("Schema")
            .aria_label("目标 Schema")
            .w_fill();
        ui.text_input(&mut view.table)
            .placeholder("目标表名")
            .aria_label("目标表名")
            .w_fill();
        ui.select(&mut view.strategy, &STRATEGIES)
            .aria_label("目标表已存在时")
            .w_fill();
        ui.select(
            &mut view.format,
            &[("binary", "二进制 COPY"), ("text", "文本 COPY")],
        )
        .aria_label("COPY 格式")
        .w_fill();
        ui.select(
            &mut view.persistence,
            &[("logged", "持久表"), ("unlogged", "UNLOGGED 表")],
        )
        .aria_label("表持久性")
        .w_fill();
        ui.checkbox(&mut view.empty_as_null, "空值写入 NULL");
        ui.checkbox(&mut view.fast_mode, "快速模式")
            .tooltip("新建或清空表时尝试 COPY FREEZE，并使用异步提交");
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
        self.output_view.path = Some(path);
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

    fn start_output(&mut self, ui: &mut Ui<'_>) {
        match self.output_view.request() {
            Ok(Destination::Excel { path, overwrite }) => {
                if let Err(error) = self.validate_excel_output(&path) {
                    self.report_error(error.to_string());
                } else {
                    self.check(ui, Some(Destination::Excel { path, overwrite }));
                }
            }
            Ok(destination) => self.check(ui, Some(destination)),
            Err(error) => self.report_error(error.to_string()),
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
                    "{}.{} 中的原数据将被移除。",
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
        self.profile_editor(ui);
    }

    fn profile_editor(&mut self, ui: &mut Ui<'_>) {
        let view = &mut self.output_view;
        let busy = self.job.is_some();
        let mut test = false;
        let mut save = false;
        let mut delete = false;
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
                        ui.text("连接名称").text_sm().muted();
                        if ui
                            .text_input(&mut editor.name)
                            .aria_label("连接名称")
                            .w_fill()
                            .changed()
                        {
                            editor.overwrite_confirm = false;
                        }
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
        if test {
            let name = (!view.editor.selected.is_empty()).then(|| view.editor.selected.clone());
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

fn tab(active: bool) -> cpui::ButtonVariant {
    if active {
        cpui::ButtonVariant::Secondary
    } else {
        cpui::ButtonVariant::Ghost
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
}
