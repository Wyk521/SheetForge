use super::{
    format_count,
    grid::{FastGridState, TAG_SOURCE_PREVIEW},
    jobs, Completed, DialogKind, Page, SheetForge, EXTENSIONS,
};
use crate::{model::SourceTable, scan};
use cpui::{Frame, IconName, Key, Rect, Side, Theme, Ui};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
};

type HeaderChanges = BTreeMap<(usize, usize), Vec<(usize, SourceTable)>>;

struct SourceGroup {
    path: PathBuf,
    name: String,
    members: Vec<usize>,
    matching: Vec<usize>,
}

#[derive(Clone, Copy)]
enum SourceRow {
    Group(usize),
    Table(usize),
}

#[derive(Clone)]
enum Removal {
    Group(PathBuf),
    Table(usize),
}

#[derive(Default)]
pub(super) struct SourceView {
    groups: Vec<SourceGroup>,
    rows: Vec<SourceRow>,
    collapsed: HashSet<PathBuf>,
    query: String,
    header_drafts: HashMap<usize, (usize, usize)>,
    removal: Option<Removal>,
    preview_grid: FastGridState,
}

impl SourceView {
    pub fn rebuild(&mut self, sources: &[SourceTable]) {
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for (index, source) in sources.iter().enumerate() {
            groups.entry(source.path.clone()).or_default().push(index);
        }
        self.groups = groups
            .into_iter()
            .map(|(path, members)| SourceGroup {
                name: path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                path,
                members,
                matching: Vec::new(),
            })
            .collect();
        self.groups.sort_by(|a, b| {
            a.path
                .to_string_lossy()
                .to_lowercase()
                .cmp(&b.path.to_string_lossy().to_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        });
        self.header_drafts.retain(|&index, _| index < sources.len());
        self.filter(sources);
    }

    fn take_header_changes(&mut self, sources: &[SourceTable]) -> HeaderChanges {
        let mut groups = BTreeMap::new();
        for (index, target) in self.header_drafts.drain() {
            if let Some(table) = sources.get(index) {
                if (table.header_row, table.header_rows) != target {
                    groups
                        .entry(target)
                        .or_insert_with(Vec::new)
                        .push((index, table.clone()));
                }
            }
        }
        groups
    }

    pub fn paint_preview(
        &mut self,
        frame: &mut Frame<'_>,
        rect: Rect,
        theme: Theme,
        headers: &[String],
        rows: &[Vec<String>],
    ) {
        self.preview_grid.paint(frame, rect, theme, headers, rows);
    }

    fn filter(&mut self, sources: &[SourceTable]) {
        let query = self.query.trim().to_lowercase();
        self.rows.clear();
        for (index, group) in self.groups.iter_mut().enumerate() {
            let file_match = query.is_empty()
                || group.name.to_lowercase().contains(&query)
                || group.path.to_string_lossy().to_lowercase().contains(&query);
            group.matching = group
                .members
                .iter()
                .copied()
                .filter(|&member| {
                    file_match || sources[member].sheet_name.to_lowercase().contains(&query)
                })
                .collect();
            if !group.matching.is_empty() {
                self.rows.push(SourceRow::Group(index));
                if !query.is_empty() || !self.collapsed.contains(&group.path) {
                    self.rows
                        .extend(group.matching.iter().copied().map(SourceRow::Table));
                }
            }
        }
    }

    fn matching(&self) -> impl Iterator<Item = usize> + '_ {
        self.groups
            .iter()
            .flat_map(|group| group.matching.iter().copied())
    }

    fn set_matching_enabled(&self, sources: &mut [SourceTable], enabled: bool) {
        for index in self.matching() {
            sources[index].enabled = enabled;
        }
    }
}

impl SheetForge {
    pub(super) fn sources_page(&mut self, ui: &mut Ui<'_>) {
        let busy = self.is_busy();
        let selected = self.sources.iter().filter(|table| table.enabled).count();
        let mut pick_folder = false;
        let mut pick_files = false;
        let mut open_recent_folder = None;
        let mut open_recent_scheme = None;

        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui
                .button("选择文件夹")
                .icon(IconName::FolderOpen)
                .primary()
                .disabled(busy)
                .clicked()
            {
                pick_folder = true;
            }
            if ui
                .button("选择多个文件")
                .icon(IconName::Plus)
                .outline()
                .disabled(busy)
                .clicked()
            {
                pick_files = true;
            }
            if !self.settings.recent_folders.is_empty() {
                let mut chosen = String::new();
                let options: Vec<(String, String)> =
                    std::iter::once((String::new(), "最近文件夹…".to_owned()))
                        .chain(
                            self.settings
                                .recent_folders
                                .iter()
                                .map(|path| (path.clone(), short_path(path))),
                        )
                        .collect();
                if ui
                    .select(&mut chosen, &options)
                    .aria_label("最近文件夹")
                    .w(180)
                    .disabled(busy)
                    .changed()
                    && !chosen.is_empty()
                {
                    open_recent_folder = Some(PathBuf::from(chosen));
                }
            }
            if !self.settings.recent_schemes.is_empty() {
                let mut chosen = String::new();
                let options: Vec<(String, String)> =
                    std::iter::once((String::new(), "最近方案…".to_owned()))
                        .chain(
                            self.settings
                                .recent_schemes
                                .iter()
                                .map(|path| (path.clone(), short_path(path))),
                        )
                        .collect();
                if ui
                    .select(&mut chosen, &options)
                    .aria_label("最近方案")
                    .w(170)
                    .disabled(busy)
                    .changed()
                    && !chosen.is_empty()
                {
                    open_recent_scheme = Some(PathBuf::from(chosen));
                }
            }
            ui.spacer();
            if !self.sources.is_empty()
                && ui
                    .button("下一步：合并规则")
                    .icon_end(IconName::ArrowRight)
                    .outline()
                    .small()
                    .disabled(selected == 0)
                    .clicked()
            {
                self.switch_page(ui, Page::Mapping);
            }
        });

        if pick_folder {
            self.choose_folder(ui);
        } else if pick_files {
            self.choose_files(ui);
        } else if let Some(path) = open_recent_folder {
            self.scan(ui, vec![path]);
        } else if let Some(path) = open_recent_scheme {
            self.open_scheme(ui, path);
        }

        if self.sources.is_empty() {
            self.empty_sources(ui, busy);
            return;
        }

        ui.column()
            .fill()
            .bg_surface()
            .bordered()
            .rounded_lg()
            .overflow_hidden()
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .h(48)
                    .px(12)
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        if ui
                            .text_input(&mut self.source_view.query)
                            .placeholder("搜索文件名、工作表或路径")
                            .icon(IconName::Search)
                            .w(260)
                            .changed()
                        {
                            self.source_view.filter(&self.sources);
                        }
                        let filtered = !self.source_view.query.trim().is_empty();
                        let (mut matching, mut enabled) = (0, 0);
                        for index in self.source_view.matching() {
                            matching += 1;
                            enabled += usize::from(self.sources[index].enabled);
                        }
                        ui.text(if filtered {
                            format!("匹配 {matching} 张 · 已选 {enabled} 张")
                        } else {
                            format!(
                                "共 {} 个文件 · {matching} 张表 · 已选 {enabled} 张",
                                self.source_view.groups.len()
                            )
                        })
                        .text_sm()
                        .muted();
                        ui.spacer();
                        if ui
                            .button(if filtered {
                                "选中匹配项"
                            } else {
                                "全选"
                            })
                            .small()
                            .ghost()
                            .disabled(busy || enabled == matching)
                            .clicked()
                        {
                            self.source_view
                                .set_matching_enabled(&mut self.sources, true);
                            self.refresh_plan();
                        }
                        if ui
                            .button(if filtered {
                                "取消匹配项"
                            } else {
                                "全不选"
                            })
                            .small()
                            .ghost()
                            .disabled(busy || enabled == 0)
                            .clicked()
                        {
                            self.source_view
                                .set_matching_enabled(&mut self.sources, false);
                            self.refresh_plan();
                        }
                        if ui.button("清空").small().outline().disabled(busy).clicked() {
                            ui.open_dialog("clear");
                        }
                    });
                ui.separator();
                ui.row()
                    .w_fill()
                    .bg_muted()
                    .px(14)
                    .h(30)
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        ui.text("文件 / 工作表").font_semibold().text_sm().w_fill();
                        ui.text("规模").muted().text_sm().w(120);
                        ui.text("表头开始行").muted().text_sm().w(124);
                        ui.text("占用行数").muted().text_sm().w(104);
                        ui.text("操作").muted().text_sm().w(116);
                    });
                self.source_list(ui, busy);
            });
    }

    fn empty_sources(&mut self, ui: &mut Ui<'_>, busy: bool) {
        let theme = ui.theme();
        let mut pick_folder = false;
        let mut pick_files = false;
        ui.column()
            .fill()
            .center()
            .gap(13)
            .p(30)
            .bg(theme.surface.mix(theme.accent, 0.025))
            .border(1, theme.border)
            .rounded(14)
            .children(|ui| {
                ui.row()
                    .size(58, 58)
                    .center()
                    .bg_muted()
                    .rounded(15)
                    .children(|ui| {
                        ui.icon(IconName::Table).size(28).text_color(theme.accent);
                    });
                ui.text("把要合并的表格拖到这里").text_size(24).font_bold();
                ui.text("拖入文件夹或多个表格文件，导入后可直接在底栏点击「开始合并」。")
                    .muted();
                ui.row().gap(10).children(|ui| {
                    if ui
                        .button("选择文件夹")
                        .icon(IconName::FolderOpen)
                        .primary()
                        .disabled(busy)
                        .clicked()
                    {
                        pick_folder = true;
                    }
                    if ui
                        .button("选择多个文件")
                        .icon(IconName::Plus)
                        .outline()
                        .disabled(busy)
                        .clicked()
                    {
                        pick_files = true;
                    }
                });
                ui.text("支持 XLSX / XLSM / XLS / XLSB / ODS / CSV / TSV · 全部本地处理不上传")
                    .text_sm()
                    .muted();
            });
        if pick_folder {
            self.choose_folder(ui);
        } else if pick_files {
            self.choose_files(ui);
        }
    }

    fn choose_files(&mut self, ui: &Ui<'_>) {
        self.open_picker(ui, DialogKind::OpenFiles, || {
            jobs::open_files_dialog(EXTENSIONS)
        });
    }

    fn choose_folder(&mut self, ui: &Ui<'_>) {
        self.open_picker(ui, DialogKind::OpenFolder, jobs::open_folder_dialog);
    }

    pub(super) fn flush_header_drafts(&mut self, ui: &mut Ui<'_>) -> bool {
        if self.is_busy() {
            return false;
        }
        let changes = self.source_view.take_header_changes(&self.sources);
        if changes.is_empty() {
            return false;
        }
        self.start(ui, "正在重读表头…", move |_| {
            let mut result = scan::TablesReloadedDto {
                tables: Vec::new(),
                failures: Vec::new(),
            };
            for ((start, count), tables) in changes {
                let batch = scan::reload_tables(tables, start, count);
                result.tables.extend(batch.tables);
                result.failures.extend(batch.failures);
            }
            Ok(Completed::Reload(result))
        });
        true
    }

    fn apply_group_header(&mut self, ui: &mut Ui<'_>, group_index: usize) {
        if self.is_busy() {
            return;
        }
        let Some(group) = self.source_view.groups.get(group_index) else {
            return;
        };
        let Some(&first_index) = group.members.first() else {
            return;
        };
        let first = &self.sources[first_index];
        let (start, count) = self
            .source_view
            .header_drafts
            .get(&first_index)
            .copied()
            .unwrap_or((first.header_row, first.header_rows));
        for index in &group.members {
            self.source_view.header_drafts.remove(index);
        }
        let tables: Vec<_> = group
            .members
            .iter()
            .copied()
            .map(|index| (index, self.sources[index].clone()))
            .collect();
        let label = format!(
            "正在将「{}」统一为第 {start} 行起、占 {count} 行表头…",
            group.name
        );
        self.start(ui, &label, move |_| {
            Ok(Completed::Reload(scan::reload_tables(tables, start, count)))
        });
    }

    fn source_list(&mut self, ui: &mut Ui<'_>, busy: bool) {
        let theme = ui.theme();
        let mut changed = false;
        let mut collapse = None;
        let mut unify_group = None;
        let mut commit_headers = false;
        let mut preview = None;
        let mut removal = None;
        if self.source_view.rows.is_empty() {
            ui.column().fill().center().p(24).children(|ui| {
                ui.text("没有匹配的文件或工作表").muted();
            });
            return;
        }
        ui.list(self.source_view.rows.len())
            .fill()
            .row_height(42)
            .show(|ui, index| match self.source_view.rows[index] {
                SourceRow::Group(group_index) => {
                    let group = &self.source_view.groups[group_index];
                    let group_path = group.path.clone();
                    let collapsed = self.source_view.collapsed.contains(&group.path)
                        && self.source_view.query.trim().is_empty();
                    let count = group
                        .matching
                        .iter()
                        .filter(|&&member| self.sources[member].enabled)
                        .count();
                    let first_header = group.members.first().map(|&idx| {
                        let table = &self.sources[idx];
                        (table.header_row, table.header_rows)
                    });
                    ui.key(("src-group", &group_path), |ui| {
                        ui.row()
                            .fill()
                            .px(14)
                            .gap(8)
                            .items_center()
                            .bg(theme.muted)
                            .children(|ui| {
                                let icon = if collapsed {
                                    IconName::ChevronRight
                                } else {
                                    IconName::ChevronDown
                                };
                                if ui
                                    .button(if collapsed { "展开" } else { "折叠" })
                                    .icon(icon)
                                    .icon_only()
                                    .small()
                                    .ghost()
                                    .tooltip(if collapsed {
                                        "展开工作表"
                                    } else {
                                        "折叠工作表"
                                    })
                                    .disabled(!self.source_view.query.trim().is_empty())
                                    .clicked()
                                {
                                    collapse = Some(group_index);
                                }
                                let mut all = count == group.matching.len();
                                let partial = count > 0 && !all;
                                if ui
                                    .checkbox(&mut all, "")
                                    .aria_label(format_args!("选择 {} 中的匹配工作表", group.name))
                                    .indeterminate(partial)
                                    .tooltip("选择此文件中匹配的工作表")
                                    .disabled(busy)
                                    .changed()
                                {
                                    for &member in &group.matching {
                                        self.sources[member].enabled = all;
                                    }
                                    changed = true;
                                }
                                ui.text(&group.name)
                                    .font_semibold()
                                    .w_fill()
                                    .truncate()
                                    .tooltip(group.path.display());
                                ui.text(format_args!("{count} / {} 表", group.matching.len()))
                                    .text_sm()
                                    .muted();
                                if group.members.len() > 1 {
                                    let tip = first_header.map_or_else(
                                        || "将首张表的表头设置应用到整簿".into(),
                                        |(row, rows)| {
                                            format!(
                                                "按首张表设置（第 {row} 行起，占 {rows} 行）统一整簿表头"
                                            )
                                        },
                                    );
                                    if ui
                                        .button("统一表头")
                                        .small()
                                        .outline()
                                        .tooltip(tip)
                                        .disabled(busy)
                                        .clicked()
                                    {
                                        unify_group = Some(group_index);
                                    }
                                }
                                if ui
                                    .button("移除整簿")
                                    .small()
                                    .ghost()
                                    .disabled(busy)
                                    .clicked()
                                {
                                    removal = Some(Removal::Group(group.path.clone()));
                                }
                            });
                    });
                }
                SourceRow::Table(table_index) => {
                    let row_key = (
                        self.sources[table_index].path.clone(),
                        self.sources[table_index].sheet_name.clone(),
                    );
                    let table = &mut self.sources[table_index];
                    let saved = (table.header_row, table.header_rows);
                    let mut draft = self
                        .source_view
                        .header_drafts
                        .get(&table_index)
                        .copied()
                        .unwrap_or(saved);
                    let background = if index % 2 == 0 {
                        theme.surface
                    } else {
                        theme.surface.mix(theme.muted, 0.33)
                    };
                    ui.key(("src-table", &row_key), |ui| {
                        ui.row()
                            .fill()
                            .px(14)
                            .pl(40)
                            .gap(8)
                            .items_center()
                            .bg(background)
                            .children(|ui| {
                                let source_name = table.display_name();
                                changed |= ui
                                    .checkbox(&mut table.enabled, "")
                                    .aria_label(format_args!("合并 {source_name}"))
                                    .tooltip("纳入合并")
                                    .disabled(busy)
                                    .changed();
                                ui.row().w_fill().gap(6).items_center().children(|ui| {
                                    ui.text(&table.sheet_name)
                                        .w_fill()
                                        .truncate()
                                        .tooltip(&table.sheet_name);
                                    if table.suggested_header_row > 0
                                        && (table.suggested_header_row != table.header_row
                                            || table.header_rows != 1)
                                        && ui
                                            .button(format_args!(
                                                "用第{}行",
                                                table.suggested_header_row
                                            ))
                                            .small()
                                            .ghost()
                                            .tooltip(format_args!(
                                                "采用系统建议的表头行（第 {} 行）",
                                                table.suggested_header_row
                                            ))
                                            .disabled(busy)
                                            .clicked()
                                    {
                                        draft = (table.suggested_header_row, 1);
                                        commit_headers = true;
                                    }
                                });
                                ui.text(format_args!(
                                    "{}行 · {}列",
                                    format_count(table.estimated_rows),
                                    table.headers.len()
                                ))
                                .text_sm()
                                .mono()
                                .muted()
                                .w(120);
                                let row_resp = ui
                                    .number_input(&mut draft.0, 1..=100_000)
                                    .small()
                                    .w(54)
                                    .aria_label(format_args!("{source_name} 表头开始行"))
                                    .tooltip("表头起始行（点 +/- 或按回车生效）")
                                    .disabled(busy)
                                    .response();
                                let count_resp = ui
                                    .number_input(&mut draft.1, 1..=3)
                                    .small()
                                    .w(36)
                                    .aria_label(format_args!("{source_name} 表头占用行数"))
                                    .tooltip("表头占用行数（1-3 行）")
                                    .disabled(busy)
                                    .response();
                                let any_focused = row_resp.focused() || count_resp.focused();
                                let enter_pressed = (row_resp.focused()
                                    && ui.key_pressed_on(&row_resp, Key::Enter))
                                    || (count_resp.focused()
                                        && ui.key_pressed_on(&count_resp, Key::Enter));
                                if draft != saved {
                                    self.source_view.header_drafts.insert(table_index, draft);
                                    commit_headers |= !any_focused || enter_pressed;
                                } else {
                                    self.source_view.header_drafts.remove(&table_index);
                                }
                                ui.row().w(116).gap(4).children(|ui| {
                                    if ui.button("预览").small().outline().disabled(busy).clicked() {
                                        preview = Some(table_index);
                                    }
                                    if ui.button("移除").small().ghost().disabled(busy).clicked() {
                                        removal = Some(Removal::Table(table_index));
                                    }
                                });
                            });
                    });
                }
            });
        if let Some(index) = collapse {
            let path = &self.source_view.groups[index].path;
            if !self.source_view.collapsed.remove(path) {
                self.source_view.collapsed.insert(path.clone());
            }
            self.source_view.filter(&self.sources);
        }
        if changed {
            self.refresh_plan();
        }
        if let Some(group_index) = unify_group {
            self.apply_group_header(ui, group_index);
        } else if commit_headers {
            self.flush_header_drafts(ui);
        }
        if let Some(index) = preview {
            self.show_source_preview(ui, index, false);
        }
        if let Some(removal) = removal {
            self.source_view.removal = Some(removal);
            ui.open_dialog("remove-source");
        }
    }

    fn remove_source_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(removal) = self.source_view.removal.clone() else {
            return;
        };
        let subject = match &removal {
            Removal::Group(path) => path.display().to_string(),
            Removal::Table(index) => match self.sources.get(*index) {
                Some(table) => table.display_name(),
                None => {
                    self.source_view.removal = None;
                    ui.close_dialog("remove-source");
                    return;
                }
            },
        };
        if ui
            .dialog("remove-source")
            .title("从工作区移除数据源？")
            .children(|ui| {
                ui.text(subject).w_fill().selectable();
                ui.row().w_fill().justify_end().gap(8).children(|ui| {
                    if ui.button("取消").outline().clicked() {
                        ui.close_dialog("remove-source");
                    }
                    ui.button("移除").danger().clicked()
                })
            })
            == Some(true)
        {
            let old_count = self.sources.len();
            let drafts = std::mem::take(&mut self.source_view.header_drafts);
            let mut remaining = HashMap::new();
            let mut next = 0;
            for (i, table) in self.sources.iter().enumerate() {
                let removed = match &removal {
                    Removal::Group(p) => &table.path == p,
                    Removal::Table(index) => i == *index,
                };
                if !removed {
                    if let Some(draft) = drafts.get(&i) {
                        remaining.insert(next, *draft);
                    }
                    next += 1;
                }
            }
            match removal {
                Removal::Group(path) => {
                    self.source_view.collapsed.remove(&path);
                    self.sources.retain(|source| source.path != path);
                }
                Removal::Table(index) => {
                    if index < self.sources.len() {
                        self.sources.remove(index);
                    }
                }
            }
            self.source_preview = None;
            self.source_preview_index = None;
            self.mapping_view.clear_selection();
            self.source_view.header_drafts = remaining;
            self.source_view.rebuild(&self.sources);
            self.refresh_plan();
            self.status = format!("已移除 {} 张表", old_count - self.sources.len());
            ui.close_dialog("remove-source");
        }
        if !ui.is_dialog_open("remove-source") {
            self.source_view.removal = None;
        }
    }

    pub(super) fn show_source_preview(&mut self, ui: &mut Ui<'_>, index: usize, refresh: bool) {
        if self.is_busy() {
            return;
        }
        let table = self.sources[index].clone();
        if refresh {
            self.invalidate_results();
        }
        self.source_preview = None;
        self.source_preview_index = Some(index);
        self.source_view.preview_grid.reset();
        self.start(ui, "正在读取源表预览…", move |_| {
            jobs::source_preview(table, refresh)
        });
        ui.open_dialog("source-preview");
    }

    pub(super) fn source_dialogs(&mut self, ui: &mut Ui<'_>) {
        self.remove_source_dialog(ui);
        if let Some(index) = self.source_preview_index {
            let Some(table) = self.sources.get(index) else {
                self.source_preview = None;
                self.source_preview_index = None;
                self.source_view.preview_grid.reset();
                ui.close_dialog("source-preview");
                return;
            };
            let busy = self.is_busy();
            let mut refresh = false;
            ui.sheet("source-preview")
                .side(Side::Right)
                .size(770)
                .title("源表预览")
                .children(|ui| {
                    ui.row().w_fill().gap(10).items_center().children(|ui| {
                        ui.text(table.display_name())
                            .w_fill()
                            .truncate()
                            .tooltip(table.path.display());
                        refresh = ui
                            .button("重新读取")
                            .icon(IconName::Refresh)
                            .outline()
                            .disabled(busy)
                            .clicked();
                        if ui.button("关闭").ghost().clicked() {
                            ui.close_dialog("source-preview");
                        }
                    });
                    if let Some(preview) = &self.source_preview {
                        let grid_state = &mut self.source_view.preview_grid;
                        ui.key(index, |ui| {
                            grid_state.show(
                                ui,
                                TAG_SOURCE_PREVIEW,
                                &preview.headers,
                                &preview.rows,
                            );
                        });
                    } else if let Some(error) = &self.error {
                        ui.text(error).w_fill();
                    } else {
                        ui.text("正在读取前 30 行…").muted();
                    }
                });
            if refresh {
                self.show_source_preview(ui, index, true);
            } else if !ui.is_dialog_open("source-preview") && self.job.is_none() {
                self.source_preview = None;
                self.source_preview_index = None;
                self.source_view.preview_grid.reset();
            }
        }
    }
}

fn short_path(path: &str) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    let leaf = trimmed
        .rsplit(['\\', '/'])
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(path);
    if leaf == trimmed {
        leaf.to_owned()
    } else {
        format!("{leaf} ({trimmed})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submit_all_header_drafts_including_offscreen_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sheet.csv");
        std::fs::write(&path, "A,B\nx,y\n1,2\n").unwrap();
        let table = scan::scan_file(&path).unwrap().0.remove(0);
        let sources = [table.clone(), table.clone(), table];
        let mut view = SourceView::default();
        view.header_drafts
            .extend([(0, (2, 1)), (1, (1, 2)), (2, (2, 1))]);
        let changes = view.take_header_changes(&sources);
        assert_eq!(changes[&(2, 1)].len(), 2);
        assert_eq!(changes[&(1, 2)][0].0, 1);
        assert!(view.header_drafts.is_empty());
    }

    #[test]
    fn bulk_selection_targets_matches_even_when_a_workbook_is_collapsed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("book.csv");
        std::fs::write(&path, "金额\n100\n").unwrap();
        let mut first = scan::scan_file(&path).unwrap().0.remove(0);
        first.sheet_name = "一月".into();
        let mut second = first.clone();
        second.sheet_name = "二月".into();
        let mut sources = [first, second];
        let mut view = SourceView::default();
        view.collapsed.insert(path);
        view.rebuild(&sources);
        assert_eq!(view.rows.len(), 1);
        assert_eq!(view.matching().count(), 2);

        view.query = "二月".into();
        view.filter(&sources);
        assert_eq!(view.groups[0].matching, [1]);
        view.set_matching_enabled(&mut sources, false);
        assert!(sources[0].enabled);
        assert!(!sources[1].enabled);
        view.set_matching_enabled(&mut sources, true);
        assert!(sources[1].enabled);
    }

    #[test]
    fn source_groups_sort_case_insensitively() {
        let directory = tempfile::tempdir().unwrap();
        let upper = directory.path().join("B_book.csv");
        let lower = directory.path().join("a_book.csv");
        std::fs::write(&upper, "金额\n1\n").unwrap();
        std::fs::write(&lower, "金额\n2\n").unwrap();
        let first = scan::scan_file(&upper).unwrap().0.remove(0);
        let second = scan::scan_file(&lower).unwrap().0.remove(0);
        let mut view = SourceView::default();
        view.rebuild(&[first, second]);
        let names: Vec<_> = view
            .groups
            .iter()
            .map(|group| group.name.as_str())
            .collect();
        assert_eq!(names, ["a_book.csv", "B_book.csv"]);
    }

    #[test]
    fn source_dialogs_recover_safely_from_stale_table_indices() {
        use cpui::{App, Context, Offscreen, Theme};

        struct DialogHost(SheetForge);
        impl App for DialogHost {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                self.0.source_dialogs(ui);
            }
        }

        let mut app = SheetForge::default();
        app.source_view.removal = Some(Removal::Table(99));
        app.source_preview_index = Some(42);
        let mut host = DialogHost(app);
        let mut target = Offscreen::new(800.0, 600.0, 1.0).unwrap();
        let mut context = Context::new(Theme {
            motion: 0.0,
            ..Theme::light()
        });
        context.frame(&mut target, &mut host);
        assert!(host.0.source_view.removal.is_none());
        assert!(host.0.source_preview_index.is_none());
    }
}
