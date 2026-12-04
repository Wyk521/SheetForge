use super::{
    workspace::{self, Change, Field, FieldGroup},
    Page, SheetForge,
};
use crate::model::{header_key, MergeMode, SourceTable, TransformOp};
use cpui::{IconName, Side, TableColumn, Ui};
use std::collections::{BTreeSet, HashMap};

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
    matching: Vec<(usize, Field)>,
    conflicts: BTreeSet<Field>,
    query: String,
    source_query: String,
    only_shared: bool,
    selected: Option<usize>,
    checked_members: BTreeSet<usize>,
    target: String,
    transform_draft: Option<TransformOp>,
    order_selected: Option<usize>,
}

impl MappingView {
    pub fn rebuild(&mut self, tables: &[SourceTable], headers: &[String], mode: MergeMode) {
        let selected = self.first_selected_field();
        self.conflicts = find_same_table_conflicts(tables);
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
        self.select_field(tables, selected);
    }

    fn select(&mut self, tables: &[SourceTable], row: Option<usize>) {
        self.selected = row;
        self.checked_members.clear();
        self.transform_draft = None;
        self.target = self
            .group_index()
            .map_or_else(String::new, |index| self.groups[index].target.clone());
        self.refresh_matching(tables);
    }

    fn refresh_matching(&mut self, tables: &[SourceTable]) {
        let Some(index) = self.group_index() else {
            self.matching.clear();
            return;
        };
        let queried = self.source_query.trim().to_lowercase();
        self.matching = self.groups[index]
            .members
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, field)| {
                queried.is_empty()
                    || tables[field.0]
                        .display_name()
                        .to_lowercase()
                        .contains(&queried)
            })
            .collect();
    }

    fn first_selected_field(&self) -> Option<Field> {
        self.group_index()
            .and_then(|index| self.groups[index].members.first().copied())
    }

    fn select_field(&mut self, tables: &[SourceTable], field: Option<Field>) -> bool {
        let position = field.and_then(|field| {
            self.visible
                .iter()
                .position(|index| self.groups[*index].members.contains(&field))
        });
        self.select(tables, position);
        position.is_some()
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
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected = None;
        self.checked_members.clear();
        self.matching.clear();
        self.transform_draft = None;
        self.target.clear();
    }

    fn group_index(&self) -> Option<usize> {
        self.selected.and_then(|row| self.visible.get(row)).copied()
    }
}

fn find_same_table_conflicts(tables: &[SourceTable]) -> BTreeSet<Field> {
    let mut conflicts = BTreeSet::new();
    for (table_index, table) in tables.iter().enumerate().filter(|(_, table)| table.enabled) {
        let mut counts = HashMap::<String, usize>::new();
        for mapping in &table.mappings {
            if !mapping.enabled {
                continue;
            }
            let key = header_key(&mapping.target_name);
            if !key.is_empty() {
                *counts.entry(key).or_default() += 1;
            }
        }
        for (field_index, mapping) in table.mappings.iter().enumerate() {
            if !mapping.enabled {
                continue;
            }
            let key = header_key(&mapping.target_name);
            if counts.get(&key).copied().unwrap_or(0) > 1 {
                conflicts.insert((table_index, field_index));
            }
        }
    }
    conflicts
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
                    view.select(&self.sources, view.selected);
                }
            });
            self.group_details(ui, busy);
        });
    }

    fn group_details(&mut self, ui: &mut Ui<'_>, busy: bool) {
        let Some(index) = self.mapping_view.group_index() else {
            ui.column()
                .w(340)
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
        let total_members = group.members.len();
        let matching_len = view.matching.len();
        let mut rename = false;
        let mut current_transforms = view
            .matching
            .iter()
            .filter_map(|&(position, field)| {
                (view.checked_members.is_empty() || view.checked_members.contains(&position))
                    .then_some(field)
            })
            .map(|(table, field)| self.sources[table].mappings[field].transform);
        let current_transform = current_transforms
            .next()
            .filter(|first| current_transforms.all(|transform| transform == *first));
        let mut chosen_transform = view.transform_draft.or(current_transform);
        let mut transform = None;
        let mut enabled = None;
        let mut reset = false;
        let mut preview = None;
        let danger = ui.theme().danger;
        ui.column()
            .w(340)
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
                let effective_count = if count > 0 { count } else { matching_len };
                let partial = effective_count < total_members;
                ui.text(if count > 0 {
                    format!("已勾选 {count} / {total_members} 个来源")
                } else if matching_len < total_members {
                    format!("当前筛选 {matching_len} / {total_members} 个来源")
                } else {
                    format!("当前范围 {total_members} 个来源")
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
                        .button(if partial {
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
                ui.separator();
                ui.list(matching_len)
                    .fill()
                    .row_height(36)
                    .show(|ui, position| {
                        let (member, (table_index, field_index)) = view.matching[position];
                        let table = &self.sources[table_index];
                        let field = &table.mappings[field_index];
                        let conflict = view.conflicts.contains(&(table_index, field_index));
                        ui.row().fill().items_center().gap(4).children(|ui| {
                            let mut checked = view.checked_members.contains(&member);
                            if ui
                                .checkbox(&mut checked, "")
                                .aria_label(format_args!(
                                    "编辑来源 {} 第 {} 列",
                                    table.display_name(),
                                    field.source_index + 1
                                ))
                                .tooltip("将此来源纳入编辑范围")
                                .disabled(busy)
                                .changed()
                            {
                                if checked {
                                    view.checked_members.insert(member);
                                } else {
                                    view.checked_members.remove(&member);
                                }
                                view.transform_draft = None;
                            }
                            let name = table.display_name();
                            ui.text(&name)
                                .text_sm()
                                .truncate()
                                .w_fill()
                                .tooltip(format_args!(
                                    "{name} · 第 {} 列 · {}",
                                    field.source_index + 1,
                                    field.target_name
                                ));
                            ui.text(format_args!("第{}列", field.source_index + 1))
                                .text_sm()
                                .mono()
                                .muted();
                            if conflict {
                                ui.text("重复")
                                    .text_sm()
                                    .text_color(danger)
                                    .tooltip("同表存在重复目标字段");
                            }
                            ui.text(if field.enabled { "保留" } else { "排除" })
                                .text_sm()
                                .muted();
                            if ui
                                .button("预览源表")
                                .icon(IconName::Eye)
                                .icon_only()
                                .ghost()
                                .small()
                                .tooltip(format_args!("预览 {name}"))
                                .disabled(busy)
                                .clicked()
                            {
                                preview = Some(table_index);
                            }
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
            let fields: Vec<_> = view
                .matching
                .iter()
                .filter_map(|&(position, field)| {
                    (view.checked_members.is_empty() || view.checked_members.contains(&position))
                        .then_some(field)
                })
                .collect();
            match workspace::apply_fields(&mut self.sources, &mut self.options, &fields, change) {
                Ok(()) => {
                    self.error = None;
                    self.status = format!("已更新 {} 个来源字段", fields.len());
                    self.refresh_plan();
                    let target_field = fields.first().copied();
                    if !self.mapping_view.select_field(&self.sources, target_field)
                        && self.mapping_view.only_shared
                    {
                        self.mapping_view.only_shared = false;
                        self.mapping_view.filter_to(&self.sources, target_field);
                    }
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
                    let (columns, missing) =
                        filter_column_choices(&self.headers, &mut self.options.filter_column);
                    changed |= ui
                        .select(&mut self.options.filter_column, &columns)
                        .aria_label("筛选字段")
                        .w_fill()
                        .changed();
                    if missing && ui.button("清除缺失字段").outline().small().clicked() {
                        self.options.filter_column.clear();
                        changed = true;
                    }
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

fn filter_column_choices(
    headers: &[String],
    current: &mut String,
) -> (Vec<(String, String)>, bool) {
    if !current.is_empty() {
        let key = header_key(current);
        if let Some(canonical) = headers.iter().find(|name| header_key(name) == key) {
            if *current != *canonical {
                *current = canonical.clone();
            }
        }
    }
    let mut columns = Vec::with_capacity(headers.len() + 2);
    columns.push((String::new(), "不限字段".to_owned()));
    let missing = !current.is_empty()
        && !headers
            .iter()
            .any(|name| header_key(name) == header_key(current));
    if missing {
        columns.push((current.clone(), format!("{current}（字段已不存在）")));
    }
    columns.extend(headers.iter().map(|name| (name.clone(), name.clone())));
    (columns, missing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan;

    #[test]
    fn filter_column_choices_normalizes_case_and_keeps_missing_in_one_select() {
        let headers = vec!["Amount".to_owned(), "Customer".to_owned()];
        let mut current = "amount".to_owned();
        let (choices, missing) = filter_column_choices(&headers, &mut current);
        assert!(!missing);
        assert_eq!(current, "Amount");
        assert_eq!(choices.len(), 3);

        let mut ghost = "已删除列".to_owned();
        let (choices, missing) = filter_column_choices(&headers, &mut ghost);
        assert!(missing);
        assert_eq!(choices.len(), 4);
        assert_eq!(choices[1].0, "已删除列");
        assert!(choices[1].1.contains("字段已不存在"));
    }

    #[test]
    fn cleaning_sheet_renders_single_filter_select_when_column_is_missing() {
        use cpui::{accesskit::Role, App, Context, Offscreen, Theme};

        let app = SheetForge {
            headers: vec!["金额".into()],
            options: crate::model::MergeOptions {
                filter_column: "缺失字段".into(),
                ..crate::model::MergeOptions::default()
            },
            ..SheetForge::default()
        };

        struct SheetHost(SheetForge);
        impl App for SheetHost {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.open_dialog("cleaning");
                self.0.cleaning_sheet(ui, false);
            }
        }

        let mut host = SheetHost(app);
        let mut target = Offscreen::new(640.0, 480.0, 1.0).unwrap();
        let mut context = Context::new(Theme::light());
        let mut now = std::time::Instant::now();
        for _ in 0..8 {
            now += std::time::Duration::from_millis(50);
            context.input.time = Some(now);
            context.frame(&mut target, &mut host);
        }
        let selects: Vec<_> = context
            .accessibility()
            .nodes
            .into_iter()
            .filter(|(_, node)| node.role() == Role::ComboBox)
            .collect();
        assert_eq!(selects.len(), 1);
        assert_eq!(selects[0].1.value(), Some("缺失字段（字段已不存在）"));
    }

    #[test]
    fn mapping_view_detects_conflicts_and_keeps_split_field_visible_under_only_shared() {
        let directory = tempfile::tempdir().unwrap();
        let a_path = directory.path().join("a.csv");
        let b_path = directory.path().join("b.csv");
        std::fs::write(&a_path, "金额,备注\n100,x\n").unwrap();
        std::fs::write(&b_path, "金额,备注\n200,y\n").unwrap();
        let mut a = scan::scan_file(&a_path).unwrap().0.remove(0);
        a.mappings[1].target_name = "金额".into();
        let b = scan::scan_file(&b_path).unwrap().0.remove(0);
        let mut tables = vec![a, b];

        let mut view = MappingView {
            only_shared: true,
            ..MappingView::default()
        };
        let headers = vec!["金额".into(), "备注".into()];
        view.rebuild(&tables, &headers, MergeMode::Manual);
        assert!(view.conflicts.contains(&(0, 0)));
        assert!(view.conflicts.contains(&(0, 1)));

        tables[0].mappings[1].target_name = "备注".into();
        let mut options = crate::model::MergeOptions::default();
        workspace::apply_fields(&mut tables, &mut options, &[(1, 0)], Change::Rename("实收"))
            .unwrap();
        let headers = crate::model::build_output_plan(&tables, &options).headers;
        view.rebuild(&tables, &headers, MergeMode::Manual);
        assert!(!view.select_field(&tables, Some((1, 0))));
        view.only_shared = false;
        view.filter_to(&tables, Some((1, 0)));
        assert_eq!(view.target, "实收");
        assert_eq!(view.matching.len(), 1);
    }
}
