use super::{
    workspace::{self, Change, Field, FieldGroup},
    Page, SheetForge,
};
use crate::model::{header_key, MergeMode, SourceTable, TransformOp};
use cpui::{IconName, Side, TableColumn, Ui};
use std::collections::BTreeSet;

const TRANSFORMS: [(Option<TransformOp>, &str); 5] = [
    (None, "多种清洗规则"),
    (Some(TransformOp::None), "保持原值"),
    (Some(TransformOp::Trim), "去首尾空格"),
    (Some(TransformOp::Uppercase), "转大写"),
    (Some(TransformOp::Lowercase), "转小写"),
];

#[derive(Default)]
pub(super) struct MappingView {
    groups: Vec<FieldGroup>,
    visible: Vec<usize>,
    query: String,
    source_query: String,
    only_shared: bool,
    scope: Option<usize>,
    selected: Option<usize>,
    checked_members: BTreeSet<usize>,
    target: String,
    transform_draft: Option<TransformOp>,
    order_selected: Option<usize>,
}

impl MappingView {
    pub fn rebuild(&mut self, tables: &[SourceTable], headers: &[String], mode: MergeMode) {
        let selected = self.first_selected_field();
        self.groups = if mode == MergeMode::Manual {
            workspace::group_fields(tables, headers)
        } else {
            Vec::new()
        };
        self.filter_to(tables, selected);
    }

    fn filter(&mut self, tables: &[SourceTable]) {
        self.filter_to(tables, self.first_selected_field());
    }

    fn filter_to(&mut self, tables: &[SourceTable], selected: Option<Field>) {
        let query = self.query.trim().to_lowercase();
        let source_query = self.source_query.trim().to_lowercase();
        self.visible = self
            .groups
            .iter()
            .enumerate()
            .filter(|(_, group)| {
                let shared = group
                    .members
                    .first()
                    .is_some_and(|first| group.members.iter().any(|field| field.0 != first.0));
                (!self.only_shared || shared)
                    && (source_query.is_empty()
                        || group.members.iter().any(|field| {
                            tables[field.0]
                                .display_name()
                                .to_lowercase()
                                .contains(&source_query)
                        }))
                    && (group.name.to_lowercase().contains(&query)
                        || group.target.to_lowercase().contains(&query))
            })
            .map(|(index, _)| index)
            .collect();
        self.select_field(selected);
    }

    fn select(&mut self, row: Option<usize>) {
        self.selected = row;
        self.checked_members.clear();
        self.scope = None;
        self.transform_draft = None;
        self.target = self
            .group_index()
            .map_or_else(String::new, |index| self.groups[index].target.clone());
    }

    fn first_selected_field(&self) -> Option<Field> {
        self.group_index()
            .and_then(|index| self.groups[index].members.first().copied())
    }

    fn select_field(&mut self, field: Option<Field>) {
        let position = field.and_then(|field| {
            self.visible
                .iter()
                .position(|index| self.groups[*index].members.contains(&field))
        });
        self.select(position);
    }

    fn restore_scope(&mut self, fields: &[Field]) {
        if let Some(index) = self.group_index() {
            let chosen: BTreeSet<_> = fields.iter().copied().collect();
            self.checked_members = self.groups[index]
                .members
                .iter()
                .enumerate()
                .filter_map(|(position, field)| chosen.contains(field).then_some(position))
                .collect();
            self.scope = self.checked_members.first().copied();
        }
    }

    pub fn clear_selection(&mut self) {
        self.select(None);
    }

    fn group_index(&self) -> Option<usize> {
        self.selected.and_then(|row| self.visible.get(row)).copied()
    }
}

impl SheetForge {
    pub(super) fn mapping_page(&mut self, ui: &mut Ui<'_>) {
        let busy = self.job.is_some();
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.title("合并规则");
            ui.spacer();
            if ui
                .select(
                    &mut self.options.mode,
                    &[
                        (MergeMode::Manual, "修正表头"),
                        (MergeMode::Intersection, "列名交集"),
                    ],
                )
                .w(135)
                .disabled(busy)
                .changed()
            {
                self.refresh_plan();
            }
            if ui
                .button("清洗与筛选")
                .icon(IconName::Filter)
                .outline()
                .disabled(busy)
                .clicked()
            {
                ui.open_dialog("cleaning");
            }
        });
        let any_enabled = self.sources.iter().any(|table| table.enabled);
        if !any_enabled {
            ui.column()
                .fill()
                .center()
                .gap(9)
                .bg_surface()
                .bordered()
                .rounded_lg()
                .children(|ui| {
                    ui.heading("选择要合并的工作表");
                    if ui.button("前往数据源").outline().clicked() {
                        self.page = Page::Sources;
                    }
                });
        } else {
            match self.options.mode {
                MergeMode::Manual => self.mapping_editor(ui, busy),
                MergeMode::Intersection => self.output_order(ui, busy),
            }
        }
        self.cleaning_sheet(ui, busy);
        self.order_sheet(ui, busy);
    }

    fn mapping_editor(&mut self, ui: &mut Ui<'_>, busy: bool) {
        ui.row().w_fill().items_center().gap(7).children(|ui| {
            let mut changed = ui
                .text_input(&mut self.mapping_view.query)
                .placeholder("查找源字段或目标字段")
                .icon(IconName::Search)
                .w_fill()
                .changed();
            changed |= ui
                .text_input(&mut self.mapping_view.source_query)
                .placeholder("筛选来源工作表")
                .w(166)
                .changed();
            changed |= ui
                .checkbox(&mut self.mapping_view.only_shared, "仅多表")
                .changed();
            if changed {
                self.mapping_view.filter(&self.sources);
            }
            if ui
                .button("输出列顺序")
                .outline()
                .disabled(self.headers.is_empty())
                .clicked()
            {
                ui.open_dialog("output-order");
            }
        });
        ui.row().fill().gap(12).children(|ui| {
            ui.column().fill().gap(8).children(|ui| {
                ui.text(format_args!(
                    "{} 组字段 · {} 列输出",
                    self.mapping_view.visible.len(),
                    self.headers.len()
                ))
                .text_sm()
                .muted();
                let view = &mut self.mapping_view;
                let cols = [
                    TableColumn::new("源字段").w_fill(),
                    TableColumn::new("目标字段").w_fill(),
                    TableColumn::new("来源").w(51),
                ];
                if ui
                    .table(&cols, view.visible.len())
                    .h_fill()
                    .selected(&mut view.selected)
                    .show(|row, position| {
                        let group = &view.groups[view.visible[position]];
                        row.text(&group.name).tooltip(&group.name);
                        row.text(&group.target).tooltip(&group.target);
                        row.text(group.members.len()).muted();
                    })
                    .changed()
                {
                    view.select(view.selected);
                }
            });
            self.group_details(ui, busy);
        });
    }

    fn group_details(&mut self, ui: &mut Ui<'_>, busy: bool) {
        let Some(index) = self.mapping_view.group_index() else {
            ui.column()
                .w(320)
                .h_fill()
                .center()
                .gap(7)
                .p(16)
                .bg_surface()
                .bordered()
                .rounded_lg()
                .children(|ui| {
                    ui.text("选择字段组").font_semibold();
                    ui.text("调整目标字段名、清洗方式或应用范围。")
                        .text_sm()
                        .muted();
                });
            return;
        };
        let view = &mut self.mapping_view;
        let group = &view.groups[index];
        let queried = view.source_query.trim().to_lowercase();
        let matching: Vec<_> = group
            .members
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, field)| {
                queried.is_empty()
                    || self.sources[field.0]
                        .display_name()
                        .to_lowercase()
                        .contains(&queried)
            })
            .collect();
        let mut rename = false;
        let selected_fields = || {
            matching.iter().filter_map(|&(position, field)| {
                (view.checked_members.is_empty() || view.checked_members.contains(&position))
                    .then_some(field)
            })
        };
        let mut current_transforms =
            selected_fields().map(|(table, field)| self.sources[table].mappings[field].transform);
        let current_transform = current_transforms
            .next()
            .filter(|first| current_transforms.all(|transform| transform == *first));
        let mut chosen_transform = view.transform_draft.or(current_transform);
        let mut transform = None;
        let mut enabled = None;
        let mut reset = false;
        let mut preview = None;
        ui.column()
            .w(320)
            .h_fill()
            .p(13)
            .gap(8)
            .bg_surface()
            .bordered()
            .rounded_lg()
            .children(|ui| {
                ui.text(&group.name)
                    .font_bold()
                    .text_size(16)
                    .w_fill()
                    .truncate()
                    .tooltip(&group.name);
                let count = view.checked_members.len();
                ui.text(if count == 0 {
                    format!("当前范围 {} 个来源", matching.len())
                } else {
                    format!("已勾选 {count} 个来源")
                })
                .text_sm()
                .muted();
                ui.row().w_fill().gap(6).children(|ui| {
                    let edit = ui
                        .text_input(&mut view.target)
                        .aria_label("目标字段名")
                        .placeholder("目标字段名")
                        .w_fill()
                        .disabled(busy)
                        .response();
                    rename = ui
                        .button(if count > 0 && count < matching.len() {
                            "拆出改名"
                        } else {
                            "应用名称"
                        })
                        .primary()
                        .small()
                        .disabled(busy)
                        .clicked()
                        || (edit.focused() && ui.key_pressed_on(&edit, cpui::Key::Enter) && !busy);
                });
                ui.row().w_fill().gap(6).children(|ui| {
                    let choices = if current_transform.is_none() {
                        &TRANSFORMS[..]
                    } else {
                        &TRANSFORMS[1..]
                    };
                    if ui
                        .select(&mut chosen_transform, choices)
                        .aria_label("清洗规则")
                        .w_fill()
                        .disabled(busy)
                        .changed()
                    {
                        view.transform_draft = chosen_transform;
                    }
                    if ui
                        .button("应用清洗")
                        .outline()
                        .small()
                        .disabled(busy || chosen_transform.is_none())
                        .clicked()
                    {
                        transform = chosen_transform;
                    }
                });
                ui.row().w_fill().gap(6).children(|ui| {
                    if ui
                        .button("保留字段")
                        .outline()
                        .small()
                        .disabled(busy)
                        .clicked()
                    {
                        enabled = Some(true);
                    }
                    if ui
                        .button("排除字段")
                        .outline()
                        .small()
                        .disabled(busy)
                        .clicked()
                    {
                        enabled = Some(false);
                    }
                    reset = ui
                        .button("恢复默认")
                        .ghost()
                        .small()
                        .disabled(busy)
                        .clicked();
                });
                if let Some(member) = view.scope {
                    if ui
                        .button("预览源表")
                        .ghost()
                        .small()
                        .disabled(busy)
                        .clicked()
                    {
                        preview = Some(group.members[member].0);
                    }
                }
                ui.separator();
                ui.list(matching.len())
                    .fill()
                    .row_height(36)
                    .show(|ui, position| {
                        let (member, (table_index, field_index)) = matching[position];
                        let table = &self.sources[table_index];
                        let field = &table.mappings[field_index];
                        ui.row().fill().items_center().gap(4).children(|ui| {
                            let mut checked = view.checked_members.contains(&member);
                            if ui
                                .checkbox(&mut checked, "")
                                .aria_label(format_args!("编辑来源 {}", table.display_name()))
                                .tooltip("将此来源纳入编辑范围")
                                .disabled(busy)
                                .changed()
                            {
                                if checked {
                                    view.checked_members.insert(member);
                                } else {
                                    view.checked_members.remove(&member);
                                }
                                view.scope = Some(member);
                                view.transform_draft = None;
                            }
                            let name = table.display_name();
                            ui.text(&name)
                                .text_sm()
                                .truncate()
                                .w_fill()
                                .tooltip(format_args!("{name} · {}", field.target_name));
                            ui.text(if field.enabled { "保留" } else { "排除" })
                                .text_sm()
                                .muted();
                        });
                    });
            });
        if let Some(table) = preview {
            self.show_source_preview(ui, table, false);
            return;
        }
        let target = view.target.clone();
        let change = if rename {
            Some(Change::Rename(&target))
        } else if let Some(transform) = transform {
            Some(Change::Transform(transform))
        } else if reset {
            Some(Change::Reset)
        } else {
            enabled.map(Change::Enabled)
        };
        if let Some(change) = change {
            let scoped = !view.checked_members.is_empty();
            let fields: Vec<_> = matching
                .into_iter()
                .filter_map(|(position, field)| {
                    (view.checked_members.is_empty() || view.checked_members.contains(&position))
                        .then_some(field)
                })
                .collect();
            match workspace::apply_fields(&mut self.sources, &mut self.options, &fields, change) {
                Ok(()) => {
                    self.error = None;
                    self.status = format!("已更新 {} 个来源字段", fields.len());
                    self.refresh_plan();
                    self.mapping_view.select_field(fields.first().copied());
                    if scoped {
                        self.mapping_view.restore_scope(&fields);
                    }
                }
                Err(error) => self.report_error(error.to_string()),
            }
        }
    }

    fn cleaning_sheet(&mut self, ui: &mut Ui<'_>, busy: bool) {
        let mut rebuild = false;
        let mut changed = false;
        ui.sheet("cleaning")
            .side(Side::Right)
            .size(385)
            .title("清洗与筛选")
            .children(|ui| {
                ui.column().w_fill().gap(12).disabled(busy).children(|ui| {
                    rebuild |= ui
                        .checkbox(&mut self.options.include_source_file, "附加来源文件列")
                        .changed();
                    rebuild |= ui
                        .checkbox(&mut self.options.include_source_sheet, "附加来源工作表列")
                        .changed();
                    changed |= ui
                        .checkbox(&mut self.options.deduplicate, "整行去重")
                        .changed();
                    ui.separator();
                    ui.heading("按字段筛选");
                    let mut columns = vec![(String::new(), "不限字段")];
                    columns.extend(
                        self.headers
                            .iter()
                            .map(|name| (name.clone(), name.as_str())),
                    );
                    if !self.options.filter_column.is_empty()
                        && !columns.iter().any(|(key, _)| {
                            header_key(key) == header_key(&self.options.filter_column)
                        })
                    {
                        let missing = self.options.filter_column.clone();
                        changed |= ui
                            .select(
                                &mut self.options.filter_column,
                                &[(missing, "字段已不存在")],
                            )
                            .w_fill()
                            .changed();
                        if ui.button("清除缺失字段").outline().clicked() {
                            self.options.filter_column.clear();
                            changed = true;
                        }
                    }
                    changed |= ui
                        .select(&mut self.options.filter_column, &columns)
                        .aria_label("筛选字段")
                        .w_fill()
                        .changed();
                    changed |= ui
                        .text_input(&mut self.options.filter_text)
                        .placeholder("输入要匹配的文本")
                        .aria_label("筛选文本")
                        .w_fill()
                        .changed();
                    changed |= ui
                        .checkbox(&mut self.options.filter_exclude, "排除匹配行")
                        .changed();
                });
            });
        if rebuild {
            self.refresh_plan();
        } else if changed {
            self.invalidate_results();
        }
    }

    fn order_sheet(&mut self, ui: &mut Ui<'_>, busy: bool) {
        ui.sheet("output-order")
            .side(Side::Right)
            .size(445)
            .title("输出列顺序")
            .children(|ui| {
                self.output_order(ui, busy);
            });
    }

    fn output_order(&mut self, ui: &mut Ui<'_>, busy: bool) {
        if self.headers.is_empty() {
            ui.text("没有公共字段可输出。").muted();
            return;
        }
        let mut move_to = None;
        let mut reset = false;
        let view = &mut self.mapping_view;
        let len = self.headers.len();
        view.order_selected = view.order_selected.filter(|index| *index < len);
        let columns = [
            TableColumn::new("顺序").w(62),
            TableColumn::new("字段").w_fill(),
        ];
        let style = ui.theme();
        ui.column()
            .fill()
            .gap(8)
            .p(12)
            .bg(style.surface)
            .bordered()
            .rounded_lg()
            .children(|ui| {
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    ui.text(format_args!("{len} 个输出字段")).font_semibold();
                    ui.spacer();
                    if let Some(index) = view.order_selected {
                        if ui
                            .button("上移")
                            .outline()
                            .small()
                            .disabled(busy || index == 0)
                            .clicked()
                        {
                            move_to = Some((index, index - 1));
                        }
                        if ui
                            .button("下移")
                            .outline()
                            .small()
                            .disabled(busy || index + 1 >= len)
                            .clicked()
                        {
                            move_to = Some((index, index + 1));
                        }
                    }
                    reset = ui
                        .button("恢复默认")
                        .ghost()
                        .small()
                        .disabled(busy || self.options.output_order.is_empty())
                        .clicked();
                });
                ui.table(&columns, self.headers.len())
                    .h_fill()
                    .selected(&mut view.order_selected)
                    .show(|row, index| {
                        row.text(index + 1).mono().muted();
                        row.text(&self.headers[index]).tooltip(&self.headers[index]);
                    });
            });
        if let Some((from, to)) = move_to {
            self.options.output_order = self.headers.clone();
            self.options.output_order.swap(from, to);
            view.order_selected = Some(to);
            self.refresh_plan();
        } else if reset {
            self.options.output_order.clear();
            view.order_selected = None;
            self.refresh_plan();
        }
    }
}
