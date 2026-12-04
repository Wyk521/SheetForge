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
}

#[derive(Clone, Copy)]
enum SourceRow {
    Group(usize),
    Table(usize),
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
            })
            .collect();
        self.filter(sources);
    }

    fn filter(&mut self, sources: &[SourceTable]) {
        let query = self.query.trim().to_lowercase();
        self.rows.clear();
        for (index, group) in self.groups.iter().enumerate() {
            let file_match = group.name.to_lowercase().contains(&query);
            let members: Vec<_> = group
                .members
                .iter()
                .copied()
                .filter(|&member| {
                    file_match || sources[member].sheet_name.to_lowercase().contains(&query)
                })
                .collect();
            if !members.is_empty() {
                self.rows.push(SourceRow::Group(index));
                if !query.is_empty() || !self.collapsed.contains(&group.path) {
                    self.rows.extend(members.into_iter().map(SourceRow::Table));
                }
            }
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
                        if ui
                            .button("全选")
                            .small()
                            .ghost()
                            .disabled(busy || selected == self.sources.len())
                            .clicked()
                        {
                            self.sources
                                .iter_mut()
                                .for_each(|table| table.enabled = true);
                            self.refresh_plan();
                        }
                        if ui
                            .button("取消全选")
                            .small()
                            .ghost()
                            .disabled(busy || selected == 0)
                            .clicked()
                        {
                            self.sources
                                .iter_mut()
                                .for_each(|table| table.enabled = false);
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
                        ui.text("操作").muted().text_sm().w(121);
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
        if self.source_view.rows.is_empty() {
            ui.text("没有匹配的文件或工作表").muted();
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
                        .members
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
                            let mut all = count == group.members.len();
                            let partial = count > 0 && !all;
                            if ui
                                .checkbox(&mut all, "")
                                .indeterminate(partial)
                                .tooltip("选择此文件中的所有工作表")
                                .disabled(busy)
                                .changed()
                            {
                                for &member in &group.members {
                                    self.sources[member].enabled = all;
                                }
                                changed = true;
                            }
                            ui.text(&group.name)
                                .font_semibold()
                                .w_fill()
                                .truncate()
                                .tooltip(group.path.display());
                            ui.text(format_args!("{count} / {} 表", group.members.len()))
                                .text_sm()
                                .muted();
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
                            changed |= ui
                                .checkbox(&mut table.enabled, "")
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
                            ui.row().w(121).gap(4).children(|ui| {
                                if ui.button("表头").small().ghost().disabled(busy).clicked() {
                                    header = Some(table_index);
                                }
                                if ui.button("预览").small().outline().disabled(busy).clicked() {
                                    preview = Some(table_index);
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
    }

    pub(super) fn show_source_preview(&mut self, ui: &mut Ui<'_>, index: usize, refresh: bool) {
        if self.job.is_some() {
            return;
        }
        let table = self.sources[index].clone();
        self.source_preview = None;
        self.source_preview_index = Some(index);
        self.source_columns_page = 0;
        self.start(ui, "正在读取源表预览…", move |_| {
            jobs::source_preview(table, refresh)
        });
        ui.open_dialog("source-preview");
    }

    pub(super) fn source_dialogs(&mut self, ui: &mut Ui<'_>) {
        let view = &mut self.source_view;
        if let Some(table) = self.sources.get(view.header_index) {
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
                ui.checkbox(&mut view.apply_to_group, "同时应用到同一文件中的其他工作表");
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
                    });
                    if let Some(preview) = &self.source_preview {
                        preview_grid(
                            ui,
                            &preview.headers,
                            &preview.rows,
                            &mut self.source_columns_page,
                        );
                    } else if let Some(error) = &self.error {
                        ui.text(error).w_fill();
                    } else {
                        ui.text("正在读取前 30 行…").muted();
                    }
                });
            if refresh {
                self.show_source_preview(ui, index, true);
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
    page: &mut usize,
) {
    const PAGE_SIZE: usize = 6;
    if headers.is_empty() {
        ui.text("没有可预览的字段").muted();
        return;
    }
    let pages = headers.len().div_ceil(PAGE_SIZE);
    *page = (*page).min(pages - 1);
    ui.row().w_fill().items_center().gap(6).children(|ui| {
        ui.text(format_args!("{} 行样本 · {} 列", rows.len(), headers.len()))
            .text_sm()
            .muted();
        ui.spacer();
        if pages > 1 {
            if ui
                .button("上一组列")
                .small()
                .outline()
                .disabled(*page == 0)
                .clicked()
            {
                *page -= 1;
            }
            ui.text(format_args!("{} / {pages}", *page + 1))
                .text_sm()
                .muted();
            if ui
                .button("下一组列")
                .small()
                .outline()
                .disabled(*page + 1 == pages)
                .clicked()
            {
                *page += 1;
            }
        }
    });
    let offset = *page * PAGE_SIZE;
    let columns: Vec<_> = std::iter::once(TableColumn::new("#").w(40))
        .chain(
            headers
                .iter()
                .skip(offset)
                .take(PAGE_SIZE)
                .map(|header| TableColumn::new(header).w_fill()),
        )
        .collect();
    ui.table(&columns, rows.len()).h_fill().show(|row, index| {
        row.text(index + 1).mono().muted();
        for column in offset..(offset + PAGE_SIZE).min(headers.len()) {
            let value = rows[index].get(column).map_or("", String::as_str);
            row.text(value).selectable().tooltip(value);
        }
    });
}
