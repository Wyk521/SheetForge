use super::{jobs, Completed, Page, SheetForge, EXTENSIONS};
use crate::{model::SourceTable, scan};
use cpui::{FileDialog, IconName, Side, TableColumn, Ui};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
};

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
pub(super) struct PreviewGridState {
    scroll_x: f32,
    viewport_w: f32,
}

impl PreviewGridState {
    pub fn reset(&mut self) {
        self.scroll_x = 0.0;
        self.viewport_w = 0.0;
    }
}

#[derive(Default)]
pub(super) struct SourceView {
    groups: Vec<SourceGroup>,
    rows: Vec<SourceRow>,
    collapsed: HashSet<PathBuf>,
    query: String,
    header_index: usize,
    header_start: usize,
    header_count: usize,
    apply_to_group: bool,
    removal: Option<Removal>,
    preview_grid: PreviewGridState,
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
        self.filter(sources);
    }

    fn filter(&mut self, sources: &[SourceTable]) {
        let query = self.query.trim().to_lowercase();
        self.rows.clear();
        for (index, group) in self.groups.iter_mut().enumerate() {
            let file_match = group.name.to_lowercase().contains(&query);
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
        let busy = self.job.is_some();
        let selected = self.sources.iter().filter(|table| table.enabled).count();
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            ui.title("数据源");
            ui.spacer();
            if !self.sources.is_empty() {
                if ui
                    .button("添加文件夹")
                    .icon(IconName::FolderPlus)
                    .outline()
                    .disabled(busy)
                    .clicked()
                {
                    self.choose_folder(ui);
                }
                if ui
                    .button("添加文件")
                    .icon(IconName::Plus)
                    .primary()
                    .disabled(busy)
                    .clicked()
                {
                    self.choose_files(ui);
                }
            }
        });
        if self.sources.is_empty() {
            self.empty_sources(ui, busy);
            return;
        }
        ui.row().w_fill().gap(10).children(|ui| {
            metric(ui, self.source_view.groups.len(), "文件");
            metric(ui, selected, "已选数据表");
            metric(ui, self.headers.len(), "输出字段");
        });
        ui.column()
            .fill()
            .bg_surface()
            .bordered()
            .rounded_lg()
            .overflow_hidden()
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .h(52)
                    .px(12)
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        if ui
                            .text_input(&mut self.source_view.query)
                            .placeholder("搜索文件或工作表")
                            .icon(IconName::Search)
                            .w(235)
                            .changed()
                        {
                            self.source_view.filter(&self.sources);
                        }
                        ui.spacer();
                        let filtered = !self.source_view.query.trim().is_empty();
                        let (mut matching, mut enabled) = (0, 0);
                        for index in self.source_view.matching() {
                            matching += 1;
                            enabled += usize::from(self.sources[index].enabled);
                        }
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
                                "取消全选"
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
                    .h(31)
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        ui.text("文件 / 工作表").font_semibold().text_sm().w_fill();
                        ui.text("预计行数").muted().text_sm().w(90);
                        ui.text("字段").muted().text_sm().w(50);
                        ui.text("表头").muted().text_sm().w(80);
                        ui.text("操作").muted().text_sm().w(170);
                    });
                self.source_list(ui, busy);
            });
        ui.row().w_fill().justify_end().children(|ui| {
            if ui
                .button("设置合并规则")
                .icon_end(IconName::ArrowRight)
                .outline()
                .disabled(selected == 0)
                .clicked()
            {
                self.page = Page::Mapping;
            }
        });
    }

    fn empty_sources(&mut self, ui: &mut Ui<'_>, busy: bool) {
        let theme = ui.theme();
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
                ui.text("添加要合并的表格").text_size(25).font_bold();
                ui.text("拖入文件或文件夹，也可以从本机选择。").muted();
                ui.row().gap(10).children(|ui| {
                    if ui
                        .button("选择文件")
                        .icon(IconName::Plus)
                        .primary()
                        .disabled(busy)
                        .clicked()
                    {
                        self.choose_files(ui);
                    }
                    if ui
                        .button("选择文件夹")
                        .icon(IconName::FolderOpen)
                        .outline()
                        .disabled(busy)
                        .clicked()
                    {
                        self.choose_folder(ui);
                    }
                });
                ui.text("XLSX / XLSM / XLS / XLSB / ODS / CSV / TSV")
                    .text_sm()
                    .muted();
            });
    }

    fn choose_files(&self, ui: &mut Ui<'_>) {
        ui.show_file_dialog(
            "files",
            FileDialog::open_files()
                .title("选择表格文件")
                .filter("表格", EXTENSIONS),
        );
    }

    fn choose_folder(&self, ui: &mut Ui<'_>) {
        ui.show_file_dialog(
            "folder",
            FileDialog::open_folder().title("选择表格所在的文件夹"),
        );
    }

    fn source_list(&mut self, ui: &mut Ui<'_>, busy: bool) {
        let theme = ui.theme();
        let mut changed = false;
        let mut collapse = None;
        let mut header = None;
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
            .row_height(38)
            .show(|ui, index| match self.source_view.rows[index] {
                SourceRow::Group(group_index) => {
                    let group = &self.source_view.groups[group_index];
                    let collapsed = self.source_view.collapsed.contains(&group.path)
                        && self.source_view.query.trim().is_empty();
                    let count = group
                        .matching
                        .iter()
                        .filter(|&&member| self.sources[member].enabled)
                        .count();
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
                }
                SourceRow::Table(table_index) => {
                    let table = &mut self.sources[table_index];
                    let background = if index % 2 == 0 {
                        theme.surface
                    } else {
                        theme.surface.mix(theme.muted, 0.33)
                    };
                    ui.row()
                        .fill()
                        .px(14)
                        .pl(44)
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
                            ui.text(&table.sheet_name)
                                .w_fill()
                                .truncate()
                                .tooltip(&table.sheet_name);
                            ui.text(table.estimated_rows).mono().w(90);
                            ui.text(table.headers.len()).mono().w(50);
                            ui.text(format_args!("{} + {}", table.header_row, table.header_rows))
                                .mono()
                                .w(80)
                                .tooltip(format_args!(
                                    "表头从第 {} 行开始，占 {} 行",
                                    table.header_row, table.header_rows
                                ));
                            ui.row().w(170).gap(4).children(|ui| {
                                if ui.button("表头").small().ghost().disabled(busy).clicked() {
                                    header = Some(table_index);
                                }
                                if ui.button("预览").small().outline().disabled(busy).clicked() {
                                    preview = Some(table_index);
                                }
                                if ui.button("移除").small().ghost().disabled(busy).clicked() {
                                    removal = Some(Removal::Table(table_index));
                                }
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
        if let Some(index) = header {
            let table = &self.sources[index];
            self.source_view.header_index = index;
            self.source_view.header_start = table.header_row;
            self.source_view.header_count = table.header_rows;
            self.source_view.apply_to_group = false;
            ui.open_dialog("header");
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
            Removal::Table(index) => self.sources[*index].display_name(),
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
            match removal {
                Removal::Group(path) => {
                    self.source_view.collapsed.remove(&path);
                    self.sources.retain(|source| source.path != path);
                }
                Removal::Table(index) => {
                    self.sources.remove(index);
                }
            }
            self.source_preview = None;
            self.source_preview_index = None;
            self.mapping_view.clear_selection();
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
        if self.job.is_some() {
            return;
        }
        let table = self.sources[index].clone();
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
        let view = &mut self.source_view;
        if let Some(table) = self.sources.get(view.header_index) {
            let same_file_count = self
                .sources
                .iter()
                .filter(|source| source.path == table.path)
                .count();
            if same_file_count <= 1 {
                view.apply_to_group = false;
            }
            if ui.dialog("header").title("设置表头").children(|ui| {
                ui.text(table.display_name()).muted().truncate();
                ui.row().gap(12).children(|ui| {
                    ui.column().gap(5).children(|ui| {
                        ui.text("开始行").text_sm().muted();
                        ui.number_input(&mut view.header_start, 1..=usize::MAX)
                            .w(130);
                    });
                    ui.column().gap(5).children(|ui| {
                        ui.text("占用行数").text_sm().muted();
                        ui.number_input(&mut view.header_count, 1..=3).w(130);
                    });
                });
                if table.suggested_header_row > 0
                    && ui
                        .button(format_args!("采用建议行 {}", table.suggested_header_row))
                        .ghost()
                        .small()
                        .clicked()
                {
                    view.header_start = table.suggested_header_row;
                    view.header_count = 1;
                }
                if same_file_count > 1 {
                    ui.checkbox(&mut view.apply_to_group, "同时应用到同一文件中的其他工作表");
                }
                ui.row()
                    .w_fill()
                    .justify_end()
                    .children(|ui| ui.button("重读表头").primary().clicked())
            }) == Some(true)
            {
                ui.close_dialog("header");
                let start = view.header_start;
                let count = view.header_count;
                let tables = self
                    .sources
                    .iter()
                    .enumerate()
                    .filter(|(index, source)| {
                        *index == view.header_index
                            || (view.apply_to_group && source.path == table.path)
                    })
                    .map(|(index, table)| (index, table.clone()))
                    .collect();
                self.start(ui, "正在重读表头…", move |_| {
                    Ok(Completed::Reload(scan::reload_tables(tables, start, count)))
                });
            }
        }
        if let Some(index) = self.source_preview_index {
            let table = &self.sources[index];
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
                            .disabled(self.job.is_some())
                            .clicked();
                        if ui.button("关闭").ghost().clicked() {
                            ui.close_dialog("source-preview");
                        }
                    });
                    if let Some(preview) = &self.source_preview {
                        let grid_state = &mut self.source_view.preview_grid;
                        ui.key(index, |ui| {
                            preview_grid(ui, &preview.headers, &preview.rows, grid_state)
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

fn metric(ui: &mut Ui<'_>, value: usize, label: &str) {
    ui.column()
        .w_fill()
        .gap(2)
        .px(15)
        .py(10)
        .bg_surface()
        .bordered()
        .rounded_lg()
        .children(|ui| {
            ui.text(value).text_size(21).font_bold();
            ui.text(label).text_sm().muted();
        });
}

pub(super) fn preview_grid(
    ui: &mut Ui<'_>,
    headers: &[String],
    rows: &[Vec<String>],
    state: &mut PreviewGridState,
) {
    const ROW_NUMBER_WIDTH: f32 = 45.0;
    const MIN_COLUMN_WIDTH: f32 = 116.0;
    const TABLE_CELL_GAP: f32 = 12.0;
    const TABLE_FRAME_X: f32 = 28.0;
    const VIRTUALIZE_THRESHOLD: usize = 24;
    const COLUMN_OVERSCAN: usize = 4;
    if headers.is_empty() {
        ui.text("没有可预览的字段").muted();
        return;
    }
    ui.text(format_args!("{} 行样本 · {} 列", rows.len(), headers.len()))
        .text_sm()
        .muted();
    if headers.len() <= VIRTUALIZE_THRESHOLD {
        let grid_width =
            (ROW_NUMBER_WIDTH + headers.len() as f32 * MIN_COLUMN_WIDTH).max(ui.available_width());
        let columns: Vec<_> = std::iter::once(TableColumn::new("#").w(ROW_NUMBER_WIDTH))
            .chain(
                headers
                    .iter()
                    .map(|header| TableColumn::new(header).w_fill()),
            )
            .collect();
        ui.scroll().flex_row().fill().children(|ui| {
            ui.column().w(grid_width).h_fill().pb(10).children(|ui| {
                ui.table(&columns, rows.len()).h_fill().show(|row, index| {
                    row.text(index + 1).mono().muted();
                    for column in 0..headers.len() {
                        let value = rows[index].get(column).map_or("", String::as_str);
                        row.text(value).selectable().tooltip(value);
                    }
                });
            });
        });
        return;
    }

    let col_step = MIN_COLUMN_WIDTH + TABLE_CELL_GAP;
    let total_width = (TABLE_FRAME_X + ROW_NUMBER_WIDTH + headers.len() as f32 * col_step)
        .max(ui.available_width());
    let viewport_w = if state.viewport_w > 0.0 {
        state.viewport_w
    } else {
        ui.available_width().max(MIN_COLUMN_WIDTH)
    };
    let data_start = TABLE_FRAME_X * 0.5 + ROW_NUMBER_WIDTH + TABLE_CELL_GAP;
    let visible_left = (state.scroll_x - data_start).max(0.0);
    let visible_right = (state.scroll_x + viewport_w - data_start).max(0.0);
    let first_col = ((visible_left / col_step).floor() as usize)
        .saturating_sub(COLUMN_OVERSCAN)
        .min(headers.len() - 1);
    let last_col = (((visible_right / col_step).ceil() as usize) + COLUMN_OVERSCAN + 1)
        .clamp(first_col + 1, headers.len());

    let (content_rect, viewport_resp) = ui.column().fill().children_with_response(|ui| {
        ui.scroll().flex_row().fill().children(|ui| {
            let (_, content_resp) = ui
                .row()
                .w(total_width)
                .h_fill()
                .pb(10)
                .children_with_response(|ui| {
                    let include_row_number = first_col == 0;
                    let left_px = if include_row_number {
                        0.0
                    } else {
                        ROW_NUMBER_WIDTH + TABLE_CELL_GAP + first_col as f32 * col_step
                    };
                    let slice_len = last_col - first_col;
                    let table_w = if include_row_number {
                        TABLE_FRAME_X + ROW_NUMBER_WIDTH + slice_len as f32 * col_step
                    } else {
                        TABLE_FRAME_X + slice_len as f32 * col_step - TABLE_CELL_GAP
                    };
                    let right_px = (total_width - left_px - table_w).max(0.0);
                    ui.column().w(left_px).h_fill().children(|_| {});
                    ui.column().w(table_w).h_fill().children(|ui| {
                        let mut columns =
                            Vec::with_capacity(slice_len + usize::from(include_row_number));
                        if include_row_number {
                            columns.push(TableColumn::new("#").w(ROW_NUMBER_WIDTH));
                        }
                        columns.extend(
                            headers[first_col..last_col]
                                .iter()
                                .map(|header| TableColumn::new(header).w(MIN_COLUMN_WIDTH)),
                        );
                        ui.key("preview-table", |ui| {
                            ui.table(&columns, rows.len()).h_fill().show(|row, index| {
                                if include_row_number {
                                    row.text(index + 1).mono().muted();
                                }
                                for column in first_col..last_col {
                                    let value = rows[index].get(column).map_or("", String::as_str);
                                    row.text(value).selectable().tooltip(value);
                                }
                            });
                        });
                    });
                    ui.column().w(right_px).h_fill().children(|_| {});
                });
            content_resp.rect()
        })
    });
    let viewport_rect = viewport_resp.rect();
    if viewport_rect.w > 0.0 && content_rect.w > 0.0 {
        let next_scroll_x = (viewport_rect.x - content_rect.x).max(0.0);
        if (next_scroll_x - state.scroll_x).abs() > 0.5
            || (viewport_rect.w - state.viewport_w).abs() > 0.5
        {
            state.scroll_x = next_scroll_x;
            state.viewport_w = viewport_rect.w;
            ui.waker().wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_scrollbar_drags_to_the_last_column() {
        use cpui::{accesskit::Role, App, Context, Offscreen, Theme};
        use std::time::{Duration, Instant};

        struct Preview {
            headers: Vec<String>,
            rows: Vec<Vec<String>>,
            grid: PreviewGridState,
        }

        impl App for Preview {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.open_dialog("preview");
                ui.sheet("preview")
                    .side(Side::Right)
                    .size(450)
                    .children(|ui| {
                        preview_grid(ui, &self.headers, &self.rows, &mut self.grid);
                    });
            }
        }

        let headers: Vec<_> = (1..=13).map(|column| format!("Column {column}")).collect();
        let mut app = Preview {
            rows: vec![headers.clone()],
            headers,
            grid: PreviewGridState::default(),
        };
        let mut target = Offscreen::new(520.0, 280.0, 1.0).unwrap();
        let mut context = Context::new(Theme::light());
        let mut now = Instant::now();
        let mut frame = |context: &mut Context| {
            now += Duration::from_millis(50);
            context.input.time = Some(now);
            context.frame(&mut target, &mut app);
        };
        for _ in 0..8 {
            frame(&mut context);
        }
        let bounds = |context: &Context, label: &str| {
            context
                .accessibility()
                .nodes
                .into_iter()
                .find(|(_, node)| node.value() == Some(label) || node.label() == Some(label))
                .and_then(|(_, node)| node.bounds())
                .unwrap_or_else(|| panic!("missing bounds for {label}"))
        };
        let table = context
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, node)| node.role() == Role::Table)
            .and_then(|(_, node)| node.bounds())
            .unwrap();
        let before = bounds(&context, "Column 13");
        assert!(before.x0 > 520.0);

        let drag_y = (table.y1 + 4.0) as f32;
        context.input.pointer = Some(((table.x0 + 40.0) as f32, drag_y));
        for _ in 0..8 {
            frame(&mut context);
        }
        context.input.pressed = true;
        context.input.down = true;
        frame(&mut context);
        context.input.pointer = Some((503.0, drag_y));
        frame(&mut context);
        context.input.released = true;
        context.input.down = false;
        frame(&mut context);

        let after = bounds(&context, "Column 13");
        assert!(after.x0 >= table.x0 && after.x1 <= 520.0, "{after:?}");

        context.input.pointer = Some(((table.x0 + 40.0) as f32, (table.y0 + 20.0) as f32));
        context.input.scroll_x = -2_000.0;
        frame(&mut context);
        assert_eq!(bounds(&context, "Column 13"), before);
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
    fn wide_preview_virtualizes_columns_and_drags_to_last_column() {
        use cpui::{accesskit::Role, App, Context, Offscreen, Theme};
        use std::time::{Duration, Instant};

        struct Preview {
            headers: Vec<String>,
            rows: Vec<Vec<String>>,
            grid: PreviewGridState,
        }

        impl App for Preview {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.open_dialog("preview");
                ui.sheet("preview")
                    .side(Side::Right)
                    .size(450)
                    .children(|ui| {
                        preview_grid(ui, &self.headers, &self.rows, &mut self.grid);
                    });
            }
        }

        let headers: Vec<_> = (1..=512).map(|column| format!("Column {column}")).collect();
        let mut app = Preview {
            rows: vec![headers.clone()],
            headers,
            grid: PreviewGridState::default(),
        };
        let mut target = Offscreen::new(520.0, 280.0, 1.0).unwrap();
        let mut context = Context::new(Theme::light());
        let mut now = Instant::now();
        let mut frame = |context: &mut Context| {
            now += Duration::from_millis(50);
            context.input.time = Some(now);
            context.frame(&mut target, &mut app);
        };
        for _ in 0..8 {
            frame(&mut context);
        }
        let find_bounds = |context: &Context, label: &str| {
            context
                .accessibility()
                .nodes
                .into_iter()
                .find(|(_, node)| node.value() == Some(label) || node.label() == Some(label))
                .and_then(|(_, node)| node.bounds())
        };
        let header_count = |context: &Context| {
            context
                .accessibility()
                .nodes
                .into_iter()
                .filter(|(_, node)| node.role() == Role::ColumnHeader)
                .count()
        };
        assert!(find_bounds(&context, "Column 1").is_some());
        assert!(find_bounds(&context, "Column 512").is_none());
        assert!(
            header_count(&context) < 25,
            "expected virtualized header slice, got {}",
            header_count(&context)
        );

        let table = context
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, node)| node.role() == Role::Table)
            .and_then(|(_, node)| node.bounds())
            .unwrap();
        let drag_y = (table.y1 + 4.0) as f32;
        context.input.pointer = Some(((table.x0 + 16.0) as f32, drag_y));
        for _ in 0..8 {
            frame(&mut context);
        }
        context.input.pressed = true;
        context.input.down = true;
        frame(&mut context);
        context.input.pointer = Some((503.0, drag_y));
        frame(&mut context);
        context.input.released = true;
        context.input.down = false;
        for _ in 0..4 {
            frame(&mut context);
        }

        let last = find_bounds(&context, "Column 512").expect("Column 512 should be mounted");
        assert!(last.x0 >= table.x0 && last.x1 <= 520.0, "{last:?}");
        assert!(find_bounds(&context, "Column 1").is_none());
        assert!(header_count(&context) < 25);

        context.input.pointer = Some(((table.x0 + 40.0) as f32, (table.y0 + 20.0) as f32));
        context.input.scroll_x = -80_000.0;
        for _ in 0..4 {
            frame(&mut context);
        }
        assert!(find_bounds(&context, "Column 1").is_some());
        assert!(find_bounds(&context, "Column 512").is_none());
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
}
