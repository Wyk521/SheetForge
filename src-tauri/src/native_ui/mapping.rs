use super::{
    workspace::{self, Change, ConflictResolution, Field, FieldGroup, RenameConflictPlan},
    Page, SheetForge,
};
use crate::model::{header_key, MergeMode, SourceTable, TransformOp};
use cpui::{ButtonVariant, IconName, Key, Ui};
use std::collections::{BTreeSet, HashMap, HashSet};

const TRANSFORMS: [(Option<TransformOp>, &str); 5] = [
    (None, "多种规则"),
    (Some(TransformOp::None), "不处理"),
    (Some(TransformOp::Trim), "去空格"),
    (Some(TransformOp::Uppercase), "转大写"),
    (Some(TransformOp::Lowercase), "转小写"),
];

type GroupKey = (String, String);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum StatusFilter {
    #[default]
    All,
    Enabled,
    Excluded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FlatRow {
    Group(usize),
    ExpandToolbar(usize),
    SourceMember { group_index: usize, field: Field },
}

#[derive(Default)]
struct SplitDialogState {
    group_key: Option<GroupKey>,
    group_name: String,
    group_target: String,
    members: Vec<Field>,
    target: String,
    error: Option<String>,
}

#[derive(Default)]
struct ConflictDialogState {
    group_key: Option<GroupKey>,
    members: Vec<Field>,
    target: String,
    preserve_expanded: bool,
    clear_only_shared: bool,
    clear_checked: bool,
    plan: Option<RenameConflictPlan>,
}

enum MappingAction {
    ToggleGroup {
        key: GroupKey,
        members: Vec<Field>,
        enabled: bool,
    },
    ToggleMember {
        field: Field,
        enabled: bool,
    },
    RenameGroup {
        key: GroupKey,
        members: Vec<Field>,
        target: String,
    },
    RenameMember {
        group_key: GroupKey,
        field: Field,
        target: String,
    },
    TransformGroup {
        members: Vec<Field>,
        transform: TransformOp,
    },
    ResetGroup {
        key: GroupKey,
        members: Vec<Field>,
    },
    BulkEnabled {
        members: Vec<Field>,
        enabled: bool,
    },
    MoveOutputColumn {
        from: usize,
        to: usize,
    },
    ResetOrder,
    PreviewSource(usize),
    OpenSplit {
        key: GroupKey,
        group_name: String,
        group_target: String,
        members: Vec<Field>,
    },
}

#[derive(Default)]
pub(super) struct MappingView {
    groups: Vec<FieldGroup>,
    visible: Vec<usize>,
    flat_rows: Vec<FlatRow>,
    conflicts: BTreeSet<Field>,
    query: String,
    only_shared: bool,
    status_filter: StatusFilter,
    expanded: HashSet<GroupKey>,
    checked_sources: HashMap<GroupKey, BTreeSet<Field>>,
    target_drafts: HashMap<GroupKey, String>,
    source_target_drafts: HashMap<Field, String>,
    focused_group_input: Option<GroupKey>,
    focused_source_input: Option<Field>,
    split_dialog: SplitDialogState,
    conflict_dialog: ConflictDialogState,
}

impl MappingView {
    pub fn rebuild(&mut self, tables: &[SourceTable], headers: &[String], mode: MergeMode) {
        let previous = std::mem::take(&mut self.groups);
        self.conflicts = find_same_table_conflicts(tables);
        self.groups = if mode == MergeMode::Manual {
            workspace::group_fields(tables, headers)
        } else {
            Vec::new()
        };
        let valid_keys: HashSet<GroupKey> = self.groups.iter().map(group_key).collect();
        self.expanded.retain(|key| valid_keys.contains(key));
        // A draft belongs to the original field(s), not to a reusable row index.
        self.target_drafts.retain(|key, _| {
            let old = previous.iter().find(|g| group_key(g) == *key);
            let new = self.groups.iter().find(|g| group_key(g) == *key);
            matches!((old,new),(Some(a), Some(b)) if a.members == b.members)
        });
        self.source_target_drafts.retain(|field, _| {
            let old = previous.iter().find(|g| g.members.contains(field));
            let new = self.groups.iter().find(|g| g.members.contains(field));
            matches!((old,new),(Some(a), Some(b)) if group_key(a) == group_key(b))
        });
        self.focused_group_input = None;
        self.focused_source_input = None;
        self.checked_sources.retain(|key, members| {
            let Some(group) = self.groups.iter().find(|group| group_key(group) == *key) else {
                return false;
            };
            members.retain(|field| group.members.contains(field));
            !members.is_empty()
        });
        self.filter(tables);
    }

    fn filter(&mut self, tables: &[SourceTable]) {
        let query = self.query.trim().to_lowercase();
        self.visible = self
            .groups
            .iter()
            .enumerate()
            .filter(|(_, group)| {
                let table_count = distinct_table_count(&group.members);
                if self.only_shared && table_count < 2 {
                    return false;
                }
                let (enabled_count, total) = enabled_stats(tables, &group.members);
                match self.status_filter {
                    StatusFilter::All => {}
                    StatusFilter::Enabled if enabled_count == 0 => return false,
                    StatusFilter::Excluded if enabled_count == total => return false,
                    StatusFilter::Enabled | StatusFilter::Excluded => {}
                }
                query.is_empty()
                    || group.name.to_lowercase().contains(&query)
                    || group.target.to_lowercase().contains(&query)
                    || group.members.iter().any(|&(table_index, _)| {
                        tables[table_index]
                            .display_name()
                            .to_lowercase()
                            .contains(&query)
                    })
            })
            .map(|(index, _)| index)
            .collect();
        self.rebuild_flat_rows();
    }

    fn rebuild_flat_rows(&mut self) {
        self.flat_rows.clear();
        for &group_index in &self.visible {
            self.flat_rows.push(FlatRow::Group(group_index));
            let key = group_key(&self.groups[group_index]);
            if self.expanded.contains(&key) {
                self.flat_rows.push(FlatRow::ExpandToolbar(group_index));
                for &field in &self.groups[group_index].members {
                    self.flat_rows
                        .push(FlatRow::SourceMember { group_index, field });
                }
            }
        }
    }

    fn toggle_expanded(&mut self, key: GroupKey) {
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        self.rebuild_flat_rows();
    }

    fn counts(&self, tables: &[SourceTable]) -> (usize, usize, usize) {
        let mut enabled_groups = 0;
        let mut excluded_groups = 0;
        for group in &self.groups {
            let (enabled_count, total) = enabled_stats(tables, &group.members);
            if enabled_count > 0 {
                enabled_groups += 1;
            }
            if enabled_count < total {
                excluded_groups += 1;
            }
        }
        (self.groups.len(), enabled_groups, excluded_groups)
    }

    pub fn clear_selection(&mut self) {
        self.expanded.clear();
        self.checked_sources.clear();
        self.target_drafts.clear();
        self.source_target_drafts.clear();
        self.focused_group_input = None;
        self.focused_source_input = None;
        self.split_dialog = SplitDialogState::default();
        self.conflict_dialog = ConflictDialogState::default();
        self.rebuild_flat_rows();
    }
}

fn group_key(group: &FieldGroup) -> GroupKey {
    (header_key(&group.name), header_key(&group.target))
}

fn distinct_table_count(members: &[Field]) -> usize {
    let mut seen = HashSet::with_capacity(members.len());
    for &(table_index, _) in members {
        seen.insert(table_index);
    }
    seen.len()
}

fn enabled_stats(tables: &[SourceTable], members: &[Field]) -> (usize, usize) {
    let enabled = members
        .iter()
        .filter(|&&(table_index, field_index)| tables[table_index].mappings[field_index].enabled)
        .count();
    (enabled, members.len())
}

fn uniform_transform(tables: &[SourceTable], members: &[Field]) -> Option<TransformOp> {
    let mut iter = members
        .iter()
        .map(|&(table_index, field_index)| tables[table_index].mappings[field_index].transform);
    let first = iter.next()?;
    iter.all(|op| op == first).then_some(first)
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
        let busy = self.is_busy();
        self.rules_strip(ui, busy);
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
                    ui.heading("请先在「01 数据源」选择要合并的工作表");
                    if ui.button("前往数据源").outline().clicked() {
                        self.page = Page::Sources;
                    }
                });
            return;
        }
        match self.options.mode {
            MergeMode::Manual => self.mapping_table(ui, busy),
            MergeMode::Intersection => self.intersection_order(ui, busy),
        }
    }

    fn rules_strip(&mut self, ui: &mut Ui<'_>, busy: bool) {
        let mut rebuild = false;
        let mut changed = false;
        let mut go_preview = false;
        let any_enabled = self.sources.iter().any(|table| table.enabled);
        ui.column()
            .w_fill()
            .px(14)
            .py(10)
            .gap(8)
            .bg_surface()
            .bordered()
            .rounded_lg()
            .disabled(busy)
            .children(|ui| {
                ui.row().w_fill().gap(12).items_center().children(|ui| {
                    ui.text("合并方式").text_sm().font_semibold();
                    ui.row().gap(4).items_center().children(|ui| {
                        for (mode, label, tip) in [
                            (
                                MergeMode::Manual,
                                "修正表头",
                                "按字段名对齐所有启用表，可直接开关保留/排除、改名、清洗与调序",
                            ),
                            (
                                MergeMode::Intersection,
                                "列名交集",
                                "只保留所有启用表共同拥有的列",
                            ),
                        ] {
                            let active = self.options.mode == mode;
                            if ui
                                .button(label)
                                .variant(if active {
                                    ButtonVariant::Primary
                                } else {
                                    ButtonVariant::Outline
                                })
                                .small()
                                .tooltip(tip)
                                .clicked()
                                && !active
                            {
                                self.options.mode = mode;
                                rebuild = true;
                            }
                        }
                    });
                    let border = ui.theme().border;
                    ui.column().w(1).h(18).bg(border).children(|_| {});
                    rebuild |= ui
                        .switch(&mut self.options.include_source_file, "来源文件列")
                        .tooltip("在输出中附加「来源文件」列")
                        .changed();
                    rebuild |= ui
                        .switch(&mut self.options.include_source_sheet, "来源工作表列")
                        .tooltip("在输出中附加「来源工作表」列")
                        .changed();
                    changed |= ui
                        .switch(&mut self.options.deduplicate, "删除重复行")
                        .tooltip("合并结果中去除完全相同的重复行")
                        .changed();
                    ui.spacer();
                    if ui
                        .button("下一步：输出预览")
                        .icon_end(IconName::ArrowRight)
                        .outline()
                        .small()
                        .disabled(!any_enabled)
                        .clicked()
                    {
                        go_preview = true;
                    }
                });
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("行筛选").text_sm().font_semibold();
                    let (columns, missing) =
                        filter_column_choices(&self.headers, &mut self.options.filter_column);
                    changed |= ui
                        .select(&mut self.options.filter_column, &columns)
                        .aria_label("筛选字段")
                        .small()
                        .w(210)
                        .changed();
                    if missing && ui.button("清除缺失").outline().small().clicked() {
                        self.options.filter_column.clear();
                        changed = true;
                    }
                    changed |= ui
                        .text_input(&mut self.options.filter_text)
                        .placeholder("包含文本（留空表示不筛选）")
                        .aria_label("筛选文本")
                        .small()
                        .w(230)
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
        if go_preview {
            self.switch_page(ui, Page::Output);
        }
    }

    fn mapping_table(&mut self, ui: &mut Ui<'_>, busy: bool) {
        let mut actions: Vec<MappingAction> = Vec::new();
        let mut filter_dirty = false;
        let mut toggle_expand: Option<GroupKey> = None;
        let mut next_focused_group: Option<GroupKey> = None;
        let mut next_focused_source: Option<Field> = None;

        let (total_groups, enabled_groups, excluded_groups) =
            self.mapping_view.counts(&self.sources);
        let has_conflicts = !self.mapping_view.conflicts.is_empty();

        // Collect currently visible members for bulk keep/exclude buttons.
        let visible_members: Vec<Field> = self
            .mapping_view
            .visible
            .iter()
            .flat_map(|&index| self.mapping_view.groups[index].members.iter().copied())
            .collect();
        let any_visible_excluded = visible_members
            .iter()
            .any(|&(t, f)| !self.sources[t].mappings[f].enabled);
        let any_visible_enabled = visible_members
            .iter()
            .any(|&(t, f)| self.sources[t].mappings[f].enabled);

        let theme = ui.theme();
        let header_positions: HashMap<String, usize> = self
            .headers
            .iter()
            .enumerate()
            .map(|(index, name)| (header_key(name), index))
            .collect();
        let header_len = self.headers.len();

        ui.column()
            .fill()
            .bg_surface()
            .bordered()
            .rounded_lg()
            .children(|ui| {
                // Toolbar
                ui.row()
                    .w_fill()
                    .px(12)
                    .py(10)
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        filter_dirty |= ui
                            .text_input(&mut self.mapping_view.query)
                            .placeholder("搜索源字段、目标字段或来源表")
                            .icon(IconName::Search)
                            .small()
                            .w(230)
                            .changed();
                        filter_dirty |= ui
                            .checkbox(&mut self.mapping_view.only_shared, "只看多表字段")
                            .changed();
                        ui.row().gap(4).items_center().children(|ui| {
                            for (filter, label, tip) in [
                                (
                                    StatusFilter::All,
                                    format!("全部 ({total_groups})"),
                                    "显示所有字段",
                                ),
                                (
                                    StatusFilter::Enabled,
                                    format!("已保留 ({enabled_groups})"),
                                    "显示全部或部分来源已保留的字段",
                                ),
                                (
                                    StatusFilter::Excluded,
                                    format!("含排除 ({excluded_groups})"),
                                    "显示已完全排除或部分来源被排除的字段",
                                ),
                            ] {
                                let active = self.mapping_view.status_filter == filter;
                                if ui
                                    .button(label)
                                    .variant(if active {
                                        ButtonVariant::Secondary
                                    } else {
                                        ButtonVariant::Ghost
                                    })
                                    .small()
                                    .tooltip(tip)
                                    .clicked()
                                    && !active
                                {
                                    self.mapping_view.status_filter = filter;
                                    filter_dirty = true;
                                }
                            }
                        });
                        if has_conflicts {
                            ui.badge("同表冲突")
                                .danger()
                                .tooltip("同一张表的多个启用列指向相同目标，请改名或关闭其中一列");
                        }
                        ui.spacer();
                        if ui
                            .button("全部保留")
                            .outline()
                            .small()
                            .tooltip("保留当前列表中的所有字段")
                            .disabled(busy || !any_visible_excluded)
                            .clicked()
                        {
                            actions.push(MappingAction::BulkEnabled {
                                members: visible_members.clone(),
                                enabled: true,
                            });
                        }
                        if ui
                            .button("全部排除")
                            .outline()
                            .small()
                            .tooltip("排除当前列表中的所有字段，方便只打开需要的几个字段")
                            .disabled(busy || !any_visible_enabled)
                            .clicked()
                        {
                            actions.push(MappingAction::BulkEnabled {
                                members: visible_members.clone(),
                                enabled: false,
                            });
                        }
                        if ui
                            .button("重置顺序")
                            .ghost()
                            .small()
                            .tooltip("恢复默认输出列顺序")
                            .disabled(busy || self.options.output_order.is_empty())
                            .clicked()
                        {
                            actions.push(MappingAction::ResetOrder);
                        }
                    });

                ui.separator();

                // Column Headers
                ui.row()
                    .w_fill()
                    .px(12)
                    .py(7)
                    .gap(8)
                    .items_center()
                    .bg_muted()
                    .children(|ui| {
                        ui.column().w(28).children(|_| {});
                        ui.text("源字段").text_sm().font_semibold().muted().w_fill();
                        ui.text("来源").text_sm().font_semibold().muted().w(58);
                        ui.text("顺序").text_sm().font_semibold().muted().w(60);
                        ui.text("目标字段")
                            .text_sm()
                            .font_semibold()
                            .muted()
                            .w_fill();
                        ui.text("保留/排除")
                            .text_sm()
                            .font_semibold()
                            .muted()
                            .w(88);
                        ui.text("清洗").text_sm().font_semibold().muted().w(112);
                        ui.text("操作").text_sm().font_semibold().muted().w(52);
                    });

                ui.separator();

                if self.mapping_view.flat_rows.is_empty() {
                    ui.column().fill().center().gap(6).children(|ui| {
                        ui.text(if self.mapping_view.groups.is_empty() {
                            "暂无启用表字段"
                        } else {
                            "没有匹配的字段"
                        })
                        .muted();
                        if !self.mapping_view.groups.is_empty()
                            && ui.button("清空筛选条件").outline().small().clicked()
                        {
                            self.mapping_view.query.clear();
                            self.mapping_view.only_shared = false;
                            self.mapping_view.status_filter = StatusFilter::All;
                            filter_dirty = true;
                        }
                    });
                } else {
                    let row_count = self.mapping_view.flat_rows.len();
                    let sources = &self.sources;
                    let view = &mut self.mapping_view;
                    ui.list(row_count).fill().row_height(40).show(|ui, index| {
                        let flat = view.flat_rows[index].clone();
                        match flat {
                            FlatRow::Group(group_index) => {
                                let group = &view.groups[group_index];
                                let key = group_key(group);
                                let expanded = view.expanded.contains(&key);
                                let table_count = distinct_table_count(&group.members);
                                let (enabled_count, total_members) =
                                    enabled_stats(sources, &group.members);
                                let all_enabled = enabled_count == total_members;
                                let none_enabled = enabled_count == 0;
                                let partial = !all_enabled && !none_enabled;
                                let has_conflict = group
                                    .members
                                    .iter()
                                    .any(|field| view.conflicts.contains(field));
                                let current_transform = uniform_transform(sources, &group.members);
                                let is_default = all_enabled
                                    && current_transform == Some(TransformOp::None)
                                    && group.name == group.target;
                                let output_pos =
                                    header_positions.get(&header_key(&group.target)).copied();
                                let row_bg = if none_enabled {
                                    theme.muted
                                } else {
                                    theme.surface
                                };

                                ui.key(("group", &key), |ui| {
                                    ui.column().fill().bg(row_bg).children(|ui| {
                                        ui.row()
                                            .fill()
                                            .px(12)
                                            .gap(8)
                                            .items_center()
                                            .children(|ui| {
                                                // Expand button
                                                if ui
                                                    .button(if expanded {
                                                        "收起来源"
                                                    } else {
                                                        "展开来源"
                                                    })
                                                    .icon(if expanded {
                                                        IconName::ChevronDown
                                                    } else {
                                                        IconName::ChevronRight
                                                    })
                                                    .icon_only()
                                                    .ghost()
                                                    .small()
                                                    .w(28)
                                                    .tooltip(if expanded {
                                                        "收起来源表详情"
                                                    } else {
                                                        "展开查看来源表、单个开关与拆出改名"
                                                    })
                                                    .clicked()
                                                {
                                                    toggle_expand = Some(key.clone());
                                                }

                                                // Source field name + badges
                                                ui.row()
                                                    .w_fill()
                                                    .gap(6)
                                                    .items_center()
                                                    .children(|ui| {
                                                        let name = ui
                                                            .text(&group.name)
                                                            .text_sm()
                                                            .truncate()
                                                            .w_fill()
                                                            .tooltip(&group.name);
                                                        if none_enabled {
                                                            name.muted();
                                                        } else {
                                                            name.font_semibold();
                                                        }
                                                        if has_conflict {
                                                            ui.badge("冲突").danger().tooltip(
                                                                "同表存在重复目标字段，请改名或关闭其中一列",
                                                            );
                                                        }
                                                    });

                                                // Source count (clickable to expand/collapse per-table details)
                                                ui.row().w(58).items_center().children(|ui| {
                                                    if ui
                                                        .button(format_args!("{table_count} 张"))
                                                        .variant(if expanded {
                                                            ButtonVariant::Secondary
                                                        } else {
                                                            ButtonVariant::Outline
                                                        })
                                                        .small()
                                                        .tooltip(format_args!(
                                                            "{table_count} 张表 · {} 个来源列（点击展开按单表改名或开关）",
                                                            group.members.len()
                                                        ))
                                                        .clicked()
                                                    {
                                                        toggle_expand = Some(key.clone());
                                                    }
                                                });

                                                // Inline output order ↑ ↓
                                                ui.row()
                                                    .w(60)
                                                    .gap(2)
                                                    .items_center()
                                                    .children(|ui| {
                                                        let can_up =
                                                            !busy && output_pos.is_some_and(|p| p > 0);
                                                        let can_down = !busy
                                                            && output_pos
                                                                .is_some_and(|p| p + 1 < header_len);
                                                        if ui
                                                            .button(format_args!(
                                                                "上移输出字段：{}",
                                                                group.target
                                                            ))
                                                            .icon(IconName::ArrowUp)
                                                            .icon_only()
                                                            .ghost()
                                                            .small()
                                                            .tooltip("在输出列中上移")
                                                            .disabled(!can_up)
                                                            .clicked()
                                                        {
                                                            if let Some(pos) = output_pos {
                                                                actions.push(
                                                                    MappingAction::MoveOutputColumn {
                                                                        from: pos,
                                                                        to: pos - 1,
                                                                    },
                                                                );
                                                            }
                                                        }
                                                        if ui
                                                            .button(format_args!(
                                                                "下移输出字段：{}",
                                                                group.target
                                                            ))
                                                            .icon(IconName::ArrowDown)
                                                            .icon_only()
                                                            .ghost()
                                                            .small()
                                                            .tooltip("在输出列中下移")
                                                            .disabled(!can_down)
                                                            .clicked()
                                                        {
                                                            if let Some(pos) = output_pos {
                                                                actions.push(
                                                                    MappingAction::MoveOutputColumn {
                                                                        from: pos,
                                                                        to: pos + 1,
                                                                    },
                                                                );
                                                            }
                                                        }
                                                    });

                                                // Inline target field input (only store draft when edited)
                                                let mut draft = view
                                                    .target_drafts
                                                    .get(&key)
                                                    .cloned()
                                                    .unwrap_or_else(|| group.target.clone());
                                                let input_resp = ui
                                                    .text_input(&mut draft)
                                                    .aria_label(format_args!(
                                                        "{} 的目标字段",
                                                        group.name
                                                    ))
                                                    .placeholder("目标字段名")
                                                    .small()
                                                    .w_fill()
                                                    .disabled(busy)
                                                    .response();
                                                if input_resp.focused() {
                                                    next_focused_group = Some(key.clone());
                                                }
                                                if input_resp.focused()
                                                    && ui.key_pressed_on(&input_resp, Key::Escape)
                                                {
                                                    view.target_drafts.remove(&key);
                                                } else if input_resp.submitted() {
                                                    actions.push(MappingAction::RenameGroup {
                                                        key: key.clone(),
                                                        members: group.members.clone(),
                                                        target: draft,
                                                    });
                                                } else if input_resp.changed() {
                                                    if draft == group.target {
                                                        view.target_drafts.remove(&key);
                                                    } else {
                                                        view.target_drafts.insert(key.clone(), draft);
                                                    }
                                                }

                                                // Prominent enable/exclude Switch!
                                                ui.row().w(88).items_center().children(|ui| {
                                                    let mut switch_on = all_enabled;
                                                    let label = if all_enabled {
                                                        "保留"
                                                    } else if partial {
                                                        "部分"
                                                    } else {
                                                        "排除"
                                                    };
                                                    if ui
                                                        .switch(&mut switch_on, label)
                                                        .aria_label(format_args!(
                                                            "启用字段：{}",
                                                            group.name
                                                        ))
                                                        .tooltip(if all_enabled {
                                                            "已保留：点击关闭以排除该字段"
                                                        } else if partial {
                                                            "部分来源启用：点击全部保留（展开可单独控制每个来源）"
                                                        } else {
                                                            "已排除：点击打开以保留该字段"
                                                        })
                                                        .disabled(busy)
                                                        .changed()
                                                    {
                                                        actions.push(MappingAction::ToggleGroup {
                                                            key: key.clone(),
                                                            members: group.members.clone(),
                                                            enabled: switch_on,
                                                        });
                                                    }
                                                });

                                                // Inline transform select (applies immediately)
                                                let mut chosen = current_transform;
                                                let choices = if current_transform.is_none() {
                                                    &TRANSFORMS[..]
                                                } else {
                                                    &TRANSFORMS[1..]
                                                };
                                                if ui
                                                    .select(&mut chosen, choices)
                                                    .aria_label(format_args!(
                                                        "{} 的清洗规则",
                                                        group.name
                                                    ))
                                                    .small()
                                                    .w(112)
                                                    .disabled(busy)
                                                    .changed()
                                                {
                                                    if let Some(op) = chosen {
                                                        actions.push(
                                                            MappingAction::TransformGroup {
                                                                members: group.members.clone(),
                                                                transform: op,
                                                            },
                                                        );
                                                    }
                                                }

                                                // Inline reset button
                                                if ui
                                                    .button("恢复")
                                                    .ghost()
                                                    .small()
                                                    .w(52)
                                                    .tooltip("恢复为源字段名、保留并清除清洗规则")
                                                    .disabled(busy || is_default)
                                                    .clicked()
                                                {
                                                    actions.push(MappingAction::ResetGroup {
                                                        key: key.clone(),
                                                        members: group.members.clone(),
                                                    });
                                                }
                                            });
                                        ui.separator();
                                    });
                                });
                            }
                            FlatRow::ExpandToolbar(group_index) => {
                                let group = &view.groups[group_index];
                                let key = group_key(group);
                                let table_count = distinct_table_count(&group.members);
                                let total_members = group.members.len();
                                let checked_count = view
                                    .checked_sources
                                    .get(&key)
                                    .map_or(0, BTreeSet::len);
                                ui.key(("expand-bar", &key), |ui| {
                                    ui.column().fill().bg_muted().children(|ui| {
                                        ui.row()
                                            .fill()
                                            .px(12)
                                            .gap(8)
                                            .items_center()
                                            .children(|ui| {
                                                ui.column().w(24).children(|_| {});
                                                ui.column()
                                                    .w(2)
                                                    .h(20)
                                                    .bg(theme.accent)
                                                    .children(|_| {});
                                                ui.text(format_args!(
                                                    "{table_count} 张表 · {total_members} 个来源字段"
                                                ))
                                                .text_sm()
                                                .muted();
                                                if total_members > 1 {
                                                    ui.text("（可单独改名、单独开关，或勾选多个后拆出）")
                                                        .text_sm()
                                                        .muted();
                                                }
                                                ui.spacer();
                                                if total_members > 1 {
                                                    let split_label = if checked_count > 0 {
                                                        format!("拆出并改名（{checked_count}）")
                                                    } else {
                                                        "拆出并改名".to_owned()
                                                    };
                                                    let can_split = !busy
                                                        && checked_count > 0
                                                        && checked_count < total_members;
                                                    if ui
                                                        .button(split_label)
                                                        .outline()
                                                        .small()
                                                        .tooltip("勾选部分来源后，拆分为独立的目标字段")
                                                        .disabled(!can_split)
                                                        .clicked()
                                                    {
                                                        let members: Vec<Field> = view
                                                            .checked_sources
                                                            .get(&key)
                                                            .into_iter()
                                                            .flatten()
                                                            .copied()
                                                            .collect();
                                                        actions.push(MappingAction::OpenSplit {
                                                            key: key.clone(),
                                                            group_name: group.name.clone(),
                                                            group_target: group.target.clone(),
                                                            members,
                                                        });
                                                    }
                                                }
                                            });
                                        ui.separator();
                                    });
                                });
                            }
                            FlatRow::SourceMember { group_index, field } => {
                                let group = &view.groups[group_index];
                                let key = group_key(group);
                                let multi = group.members.len() > 1;
                                let (table_index, field_index) = field;
                                let table = &sources[table_index];
                                let mapping = &table.mappings[field_index];
                                let conflict = view.conflicts.contains(&field);
                                let name = table.display_name();

                                ui.key(("member", &key, field), |ui| {
                                    ui.column().fill().bg_muted().children(|ui| {
                                        ui.row()
                                            .fill()
                                            .px(12)
                                            .gap(8)
                                            .items_center()
                                            .children(|ui| {
                                                ui.column().w(24).children(|_| {});
                                                ui.column()
                                                    .w(2)
                                                    .h(22)
                                                    .bg(if conflict {
                                                        theme.danger
                                                    } else {
                                                        theme.border_strong
                                                    })
                                                    .children(|_| {});

                                                if multi {
                                                    let mut checked = view
                                                        .checked_sources
                                                        .get(&key)
                                                        .is_some_and(|set| set.contains(&field));
                                                    if ui
                                                        .checkbox(&mut checked, "")
                                                        .aria_label(format_args!(
                                                            "选择来源：{name} 第 {} 列",
                                                            mapping.source_index + 1
                                                        ))
                                                        .tooltip("勾选用于「拆出并改名」")
                                                        .disabled(busy)
                                                        .changed()
                                                    {
                                                        let set = view
                                                            .checked_sources
                                                            .entry(key.clone())
                                                            .or_default();
                                                        if checked {
                                                            set.insert(field);
                                                        } else {
                                                            set.remove(&field);
                                                        }
                                                    }
                                                }

                                                ui.text(&name)
                                                    .text_sm()
                                                    .truncate()
                                                    .w_fill()
                                                    .tooltip(format_args!(
                                                        "{name} · 第 {} 列 · 当前目标：{}",
                                                        mapping.source_index + 1,
                                                        mapping.target_name
                                                    ));
                                                ui.text(format_args!(
                                                    "第 {} 列",
                                                    mapping.source_index + 1
                                                ))
                                                .text_sm()
                                                .mono()
                                                .muted();
                                                if conflict {
                                                    ui.badge("同表重复").danger().tooltip(
                                                        "同一张表的多个启用列指向相同目标",
                                                    );
                                                }

                                                if multi {
                                                    let mut draft = view
                                                        .source_target_drafts
                                                        .get(&field)
                                                        .cloned()
                                                        .unwrap_or_else(|| {
                                                            mapping.target_name.clone()
                                                        });
                                                    let resp = ui
                                                        .text_input(&mut draft)
                                                        .aria_label(format_args!(
                                                            "{name} 的目标字段"
                                                        ))
                                                        .placeholder("单独改名")
                                                        .small()
                                                        .w(180)
                                                        .disabled(busy)
                                                        .response();
                                                    if resp.focused() {
                                                        next_focused_source = Some(field);
                                                    }
                                                    if resp.focused()
                                                        && ui.key_pressed_on(&resp, Key::Escape)
                                                    {
                                                        view.source_target_drafts.remove(&field);
                                                    } else if resp.submitted() {
                                                        actions.push(MappingAction::RenameMember {
                                                            group_key: key.clone(),
                                                            field,
                                                            target: draft,
                                                        });
                                                    } else if resp.changed() {
                                                        if draft == mapping.target_name {
                                                            view.source_target_drafts
                                                                .remove(&field);
                                                        } else {
                                                            view.source_target_drafts
                                                                .insert(field, draft);
                                                        }
                                                    }
                                                }

                                                // Per-source switch
                                                let mut member_enabled = mapping.enabled;
                                                let member_label = if member_enabled {
                                                    "保留"
                                                } else {
                                                    "排除"
                                                };
                                                ui.row().w(88).items_center().children(|ui| {
                                                    if ui
                                                        .switch(&mut member_enabled, member_label)
                                                        .aria_label(format_args!(
                                                            "启用来源列：{name} 第 {} 列",
                                                            mapping.source_index + 1
                                                        ))
                                                        .disabled(busy)
                                                        .changed()
                                                    {
                                                        actions.push(MappingAction::ToggleMember {
                                                            field,
                                                            enabled: member_enabled,
                                                        });
                                                    }
                                                });

                                                if ui
                                                    .button("预览")
                                                    .icon(IconName::Eye)
                                                    .ghost()
                                                    .small()
                                                    .w(64)
                                                    .tooltip(format_args!("预览源表 {name}"))
                                                    .disabled(busy)
                                                    .clicked()
                                                {
                                                    actions.push(MappingAction::PreviewSource(
                                                        table_index,
                                                    ));
                                                }
                                            });
                                        ui.separator();
                                    });
                                });
                            }
                        }
                    });
                }
            });

        // Commit inline target rename on blur,
        // skipping when the same row was just reset or a modal action was triggered.
        let opens_modal = actions.iter().any(|action| {
            matches!(
                action,
                MappingAction::PreviewSource(_) | MappingAction::OpenSplit { .. }
            )
        });
        let prev_group_focus = self.mapping_view.focused_group_input.clone();
        self.mapping_view.focused_group_input = next_focused_group.clone();
        if let Some(prev_key) = prev_group_focus {
            let suppressed = opens_modal
                || actions.iter().any(|action| match action {
                    MappingAction::RenameGroup { key, .. }
                    | MappingAction::ResetGroup { key, .. } => *key == prev_key,
                    _ => false,
                });
            if next_focused_group.as_ref() != Some(&prev_key) && !suppressed {
                if let Some(draft) = self.mapping_view.target_drafts.get(&prev_key).cloned() {
                    if let Some(group) = self
                        .mapping_view
                        .groups
                        .iter()
                        .find(|group| group_key(group) == prev_key)
                    {
                        if draft.trim() != group.target.trim() {
                            actions.push(MappingAction::RenameGroup {
                                key: prev_key,
                                members: group.members.clone(),
                                target: draft,
                            });
                        } else {
                            self.mapping_view.target_drafts.remove(&prev_key);
                        }
                    }
                }
            }
        }

        let prev_source_focus = self.mapping_view.focused_source_input;
        self.mapping_view.focused_source_input = next_focused_source;
        if let Some(prev_field) = prev_source_focus {
            let suppressed = opens_modal
                || actions.iter().any(|action| match action {
                    MappingAction::RenameMember { field, .. } => *field == prev_field,
                    MappingAction::ResetGroup { members, .. } => members.contains(&prev_field),
                    _ => false,
                });
            if next_focused_source != Some(prev_field) && !suppressed {
                if let Some(draft) = self
                    .mapping_view
                    .source_target_drafts
                    .get(&prev_field)
                    .cloned()
                {
                    if let Some(mapping) = self
                        .sources
                        .get(prev_field.0)
                        .and_then(|table| table.mappings.get(prev_field.1))
                    {
                        if draft.trim() != mapping.target_name.trim() {
                            let group_key = (
                                header_key(&mapping.source_name),
                                header_key(&mapping.target_name),
                            );
                            actions.push(MappingAction::RenameMember {
                                group_key,
                                field: prev_field,
                                target: draft,
                            });
                        } else {
                            self.mapping_view.source_target_drafts.remove(&prev_field);
                        }
                    }
                }
            }
        }

        if let Some(key) = toggle_expand {
            self.mapping_view.toggle_expanded(key);
        }
        if filter_dirty {
            self.mapping_view.filter(&self.sources);
        }
        for action in actions {
            self.apply_mapping_action(ui, action);
        }
    }

    fn apply_mapping_action(&mut self, ui: &mut Ui<'_>, action: MappingAction) {
        match action {
            MappingAction::ToggleGroup {
                key,
                members,
                enabled,
            } => {
                self.mapping_view.target_drafts.remove(&key);
                match workspace::apply_fields(
                    &mut self.sources,
                    &mut self.options,
                    &members,
                    Change::Enabled(enabled),
                ) {
                    Ok(()) => {
                        self.error = None;
                        self.status = if enabled {
                            format!("已保留字段（{} 个来源）", members.len())
                        } else {
                            format!("已排除字段（{} 个来源）", members.len())
                        };
                        self.refresh_plan();
                    }
                    Err(error) => self.report_error(error.to_string()),
                }
            }
            MappingAction::ToggleMember { field, enabled } => {
                match workspace::apply_fields(
                    &mut self.sources,
                    &mut self.options,
                    &[field],
                    Change::Enabled(enabled),
                ) {
                    Ok(()) => {
                        self.error = None;
                        self.status = if enabled {
                            "已保留该来源列".into()
                        } else {
                            "已排除该来源列".into()
                        };
                        self.refresh_plan();
                    }
                    Err(error) => self.report_error(error.to_string()),
                }
            }
            MappingAction::RenameGroup {
                key,
                members,
                target,
            } => {
                self.mapping_view.target_drafts.remove(&key);
                let trimmed = target.trim();
                if trimmed.is_empty() {
                    self.status =
                        "目标字段不能为空；如需排除该字段，请关闭「保留/排除」开关".into();
                    return;
                }
                let was_expanded = self.mapping_view.expanded.contains(&key);
                self.try_rename_fields(ui, Some(key), members, trimmed, was_expanded, false, false);
            }
            MappingAction::RenameMember {
                group_key,
                field,
                target,
            } => {
                self.mapping_view.source_target_drafts.remove(&field);
                let trimmed = target.trim();
                if trimmed.is_empty() {
                    self.status = "目标字段不能为空".into();
                    return;
                }
                let changed_target = header_key(trimmed) != group_key.1;
                self.try_rename_fields(
                    ui,
                    Some(group_key),
                    vec![field],
                    trimmed,
                    false,
                    changed_target,
                    false,
                );
            }
            MappingAction::TransformGroup { members, transform } => {
                match workspace::apply_fields(
                    &mut self.sources,
                    &mut self.options,
                    &members,
                    Change::Transform(transform),
                ) {
                    Ok(()) => {
                        self.error = None;
                        self.status = format!("已更新 {} 个来源列的清洗规则", members.len());
                        self.refresh_plan();
                    }
                    Err(error) => self.report_error(error.to_string()),
                }
            }
            MappingAction::ResetGroup { key, members } => {
                self.mapping_view.target_drafts.remove(&key);
                match workspace::apply_fields(
                    &mut self.sources,
                    &mut self.options,
                    &members,
                    Change::Reset,
                ) {
                    Ok(()) => {
                        self.error = None;
                        self.status = "已恢复默认字段设置".into();
                        self.refresh_plan();
                    }
                    Err(error) => self.report_error(error.to_string()),
                }
            }
            MappingAction::BulkEnabled { members, enabled } => {
                if members.is_empty() {
                    return;
                }
                if enabled {
                    let (changed, skipped) =
                        workspace::enable_non_conflicting(&mut self.sources, &members);
                    if changed > 0 {
                        self.error = None;
                        self.status = if skipped > 0 {
                            format!("已保留 {changed} 个来源列，跳过 {skipped} 个同表重名冲突列")
                        } else {
                            "已全部保留当前列表字段".into()
                        };
                        self.refresh_plan();
                    } else if skipped > 0 {
                        self.report_error(format!(
                            "有 {skipped} 个已排除列与同表其他启用列重名，请改名后再启用"
                        ));
                    }
                } else {
                    match workspace::apply_fields(
                        &mut self.sources,
                        &mut self.options,
                        &members,
                        Change::Enabled(false),
                    ) {
                        Ok(()) => {
                            self.error = None;
                            self.status = "已全部排除当前列表字段".into();
                            self.refresh_plan();
                        }
                        Err(error) => self.report_error(error.to_string()),
                    }
                }
            }
            MappingAction::MoveOutputColumn { from, to } => {
                if from < self.headers.len() && to < self.headers.len() {
                    self.options.output_order = self.headers.clone();
                    self.options.output_order.swap(from, to);
                    self.status = format!("已调整输出列「{}」的顺序", self.headers[from]);
                    self.refresh_plan();
                }
            }
            MappingAction::ResetOrder => {
                self.options.output_order.clear();
                self.status = "已恢复默认输出列顺序".into();
                self.refresh_plan();
            }
            MappingAction::PreviewSource(table_index) => {
                self.show_source_preview(ui, table_index, false);
            }
            MappingAction::OpenSplit {
                key,
                group_name,
                group_target,
                members,
            } => {
                self.mapping_view.split_dialog = SplitDialogState {
                    group_key: Some(key),
                    group_name,
                    group_target,
                    members,
                    target: String::new(),
                    error: None,
                };
                ui.open_dialog("split-field");
            }
        }
    }

    /// Flushes any uncommitted inline target-name drafts before leaving Step 2 or starting export.
    /// Returns `true` if a rename conflict dialog or validation error needs user attention first.
    pub(super) fn flush_mapping_drafts(&mut self, ui: &mut Ui<'_>) -> bool {
        let group_drafts = self.mapping_view.target_drafts.clone();
        for (key, draft) in group_drafts {
            self.mapping_view.target_drafts.remove(&key);
            let Some(group) = self
                .mapping_view
                .groups
                .iter()
                .find(|group| group_key(group) == key)
            else {
                continue;
            };
            let trimmed = draft.trim();
            if trimmed == group.target.trim() {
                continue;
            }
            if trimmed.is_empty() {
                self.status = "目标字段不能为空；如需排除该字段，请关闭「保留/排除」开关".into();
                return true;
            }
            let members = group.members.clone();
            let was_expanded = self.mapping_view.expanded.contains(&key);
            if !self.try_rename_fields(ui, Some(key), members, trimmed, was_expanded, false, false)
            {
                return true;
            }
        }

        let source_drafts = self.mapping_view.source_target_drafts.clone();
        for (field, draft) in source_drafts {
            self.mapping_view.source_target_drafts.remove(&field);
            let Some(mapping) = self
                .sources
                .get(field.0)
                .and_then(|table| table.mappings.get(field.1))
            else {
                continue;
            };
            let trimmed = draft.trim();
            if trimmed == mapping.target_name.trim() {
                continue;
            }
            if trimmed.is_empty() {
                self.status = "目标字段不能为空".into();
                return true;
            }
            let key = (
                header_key(&mapping.source_name),
                header_key(&mapping.target_name),
            );
            let changed_target = header_key(trimmed) != key.1;
            if !self.try_rename_fields(
                ui,
                Some(key),
                vec![field],
                trimmed,
                false,
                changed_target,
                false,
            ) {
                return true;
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn try_rename_fields(
        &mut self,
        ui: &mut Ui<'_>,
        group_key: Option<GroupKey>,
        members: Vec<Field>,
        trimmed: &str,
        preserve_expanded: bool,
        clear_only_shared: bool,
        clear_checked: bool,
    ) -> bool {
        match workspace::detect_rename_conflicts(&self.sources, &members, trimmed) {
            Ok(plan) if !plan.conflicts.is_empty() => {
                self.mapping_view.conflict_dialog = ConflictDialogState {
                    group_key,
                    members,
                    target: trimmed.to_owned(),
                    preserve_expanded,
                    clear_only_shared,
                    clear_checked,
                    plan: Some(plan),
                };
                ui.open_dialog("rename-conflict");
                false
            }
            Ok(_) => match workspace::apply_fields(
                &mut self.sources,
                &mut self.options,
                &members,
                Change::Rename(trimmed),
            ) {
                Ok(()) => {
                    self.error = None;
                    if let Some(key) = &group_key {
                        if preserve_expanded {
                            self.mapping_view.expanded.remove(key);
                            self.mapping_view
                                .expanded
                                .insert((key.0.clone(), header_key(trimmed)));
                        }
                        if clear_checked {
                            self.mapping_view.checked_sources.remove(key);
                        }
                    }
                    if clear_only_shared && self.mapping_view.only_shared {
                        self.mapping_view.only_shared = false;
                    }
                    self.status = format!("已将目标字段改为「{trimmed}」");
                    self.refresh_plan();
                    true
                }
                Err(error) => {
                    self.report_error(error.to_string());
                    false
                }
            },
            Err(error) => {
                self.report_error(error.to_string());
                false
            }
        }
    }

    pub(super) fn mapping_dialogs(&mut self, ui: &mut Ui<'_>) {
        self.split_field_dialog(ui);
        self.rename_conflict_dialog(ui);
    }

    fn split_field_dialog(&mut self, ui: &mut Ui<'_>) {
        if self.mapping_view.split_dialog.group_key.is_none() {
            return;
        }
        let busy = self.is_busy();
        let mut confirm = false;
        let mut cancel = false;
        let count = self.mapping_view.split_dialog.members.len();
        let group_name = self.mapping_view.split_dialog.group_name.clone();
        ui.dialog("split-field").title("拆出并改名").children(|ui| {
            ui.text(format_args!(
                "已选择 {count} 个来源字段，将从「{group_name}」拆出为独立目标字段："
            ))
            .text_sm()
            .muted();
            let input = ui
                .text_input(&mut self.mapping_view.split_dialog.target)
                .placeholder("请输入新的目标字段名")
                .aria_label("拆分后的目标字段名")
                .autofocus()
                .w_fill()
                .disabled(busy)
                .response();
            if input.changed() {
                self.mapping_view.split_dialog.error = None;
            }
            if let Some(error) = &self.mapping_view.split_dialog.error {
                let danger = ui.theme().danger;
                ui.text(error).text_sm().text_color(danger).w_fill();
            }
            if input.submitted() && !busy {
                confirm = true;
            }
            ui.row().w_fill().justify_end().gap(8).children(|ui| {
                if ui.button("取消").ghost().clicked() {
                    cancel = true;
                }
                if ui
                    .button("确定拆出")
                    .primary()
                    .disabled(busy || count == 0)
                    .clicked()
                {
                    confirm = true;
                }
            });
        });

        if cancel {
            ui.close_dialog("split-field");
            self.mapping_view.split_dialog = SplitDialogState::default();
        } else if confirm {
            let trimmed = self.mapping_view.split_dialog.target.trim().to_owned();
            if trimmed.is_empty() {
                self.mapping_view.split_dialog.error = Some("请输入拆分后的目标字段名".into());
                return;
            }
            if header_key(&trimmed) == header_key(&self.mapping_view.split_dialog.group_target) {
                self.mapping_view.split_dialog.error = Some("请使用与当前目标不同的字段名".into());
                return;
            }
            let members = self.mapping_view.split_dialog.members.clone();
            let group_key = self.mapping_view.split_dialog.group_key.clone();
            self.mapping_view.split_dialog = SplitDialogState::default();
            ui.close_dialog("split-field");
            if self.try_rename_fields(ui, group_key, members.clone(), &trimmed, false, true, true) {
                self.status = format!("已将 {} 个来源字段拆出为「{trimmed}」", members.len());
            }
        } else if !ui.is_dialog_open("split-field") {
            self.mapping_view.split_dialog = SplitDialogState::default();
        }
    }

    fn rename_conflict_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(plan) = self.mapping_view.conflict_dialog.plan.clone() else {
            return;
        };
        let busy = self.is_busy();
        let target = self.mapping_view.conflict_dialog.target.clone();
        let table_count = plan
            .conflicts
            .iter()
            .map(|c| c.table_index)
            .collect::<HashSet<_>>()
            .len();
        let mut choice: Option<ConflictResolution> = None;
        let mut cancel = false;

        ui.dialog("rename-conflict")
            .title("检测到同表字段重名")
            .children(|ui| {
                if plan.conflicts.len() == 1 {
                    let c = &plan.conflicts[0];
                    ui.text(format_args!(
                        "「{}」的第 {} 列（源字段「{}」）当前已经映射到「{}」。",
                        c.table_name, c.existing_column, c.existing_source_name, c.existing_target
                    ))
                    .text_sm();
                } else {
                    ui.text(format_args!(
                        "有 {table_count} 张表已存在映射到「{target}」的启用列，请选择处理方式："
                    ))
                    .text_sm();
                }

                ui.column()
                    .w_fill()
                    .p(10)
                    .gap(4)
                    .bg_muted()
                    .rounded(6)
                    .children(|ui| {
                        let shown = plan.conflicts.len().min(4);
                        for conflict in &plan.conflicts[..shown] {
                            let line = if plan.can_swap {
                                format!(
                                    "{}：第 {} 列「{}」→「{}」，同时第 {} 列「{}」→「{}」",
                                    conflict.table_name,
                                    conflict.source_column,
                                    conflict.source_name,
                                    target,
                                    conflict.existing_column,
                                    conflict.existing_source_name,
                                    conflict.old_target,
                                )
                            } else {
                                format!(
                                    "{}：第 {} 列「{}」与第 {} 列「{}」冲突（目标均为「{}」）",
                                    conflict.table_name,
                                    conflict.source_column,
                                    conflict.source_name,
                                    conflict.existing_column,
                                    conflict.existing_source_name,
                                    target,
                                )
                            };
                            ui.text(&line).text_sm().muted().truncate().tooltip(&line);
                        }
                        if plan.conflicts.len() > shown {
                            ui.text(format_args!(
                                "… 以及其余 {} 处同表冲突",
                                plan.conflicts.len() - shown
                            ))
                            .text_sm()
                            .muted();
                        }
                    });

                if !plan.can_swap {
                    ui.text("该表已有多个重复目标列，无法直接两两互换；可选择「排除原列」。")
                        .text_sm()
                        .muted();
                }

                ui.row().w_fill().justify_end().gap(8).children(|ui| {
                    if ui.button("取消").ghost().clicked() {
                        cancel = true;
                    }
                    if ui
                        .button(format_args!("改为「{target}」并排除原列"))
                        .outline()
                        .disabled(busy)
                        .clicked()
                    {
                        choice = Some(ConflictResolution::ExcludeExisting);
                    }
                    if plan.can_swap
                        && ui
                            .button(if table_count > 1 {
                                "批量互换目标名"
                            } else {
                                "直接互换目标名"
                            })
                            .primary()
                            .disabled(busy)
                            .clicked()
                    {
                        choice = Some(ConflictResolution::SwapTargets);
                    }
                });
            });

        if cancel {
            ui.close_dialog("rename-conflict");
            self.mapping_view.conflict_dialog = ConflictDialogState::default();
        } else if let Some(resolution) = choice {
            let state = std::mem::take(&mut self.mapping_view.conflict_dialog);
            ui.close_dialog("rename-conflict");
            match workspace::apply_rename_with_resolution(
                &mut self.sources,
                &mut self.options,
                &state.members,
                &state.target,
                resolution,
            ) {
                Ok(resolved_count) => {
                    self.error = None;
                    if let Some(key) = &state.group_key {
                        if state.preserve_expanded {
                            self.mapping_view.expanded.remove(key);
                            self.mapping_view
                                .expanded
                                .insert((key.0.clone(), header_key(&state.target)));
                        }
                        if state.clear_checked {
                            self.mapping_view.checked_sources.remove(key);
                        }
                    }
                    if state.clear_only_shared && self.mapping_view.only_shared {
                        self.mapping_view.only_shared = false;
                    }
                    self.status = match resolution {
                        ConflictResolution::SwapTargets => {
                            format!("已完成 {resolved_count} 组同表目标字段互换")
                        }
                        ConflictResolution::ExcludeExisting => {
                            format!(
                                "已改为「{}」，并自动排除 {resolved_count} 个原重名列",
                                state.target
                            )
                        }
                    };
                    self.refresh_plan();
                }
                Err(error) => self.report_error(error.to_string()),
            }
        } else if !ui.is_dialog_open("rename-conflict") {
            self.mapping_view.conflict_dialog = ConflictDialogState::default();
        }
    }

    fn intersection_order(&mut self, ui: &mut Ui<'_>, busy: bool) {
        let mut move_to = None;
        let mut reset = false;
        let len = self.headers.len();
        ui.column()
            .fill()
            .bg_surface()
            .bordered()
            .rounded_lg()
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .px(14)
                    .py(10)
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        ui.text(format_args!("输出字段 ({len})"))
                            .text_sm()
                            .font_semibold();
                        ui.text("列名交集模式仅保留所有启用表共同拥有的列，可直接上下调整输出顺序")
                            .text_sm()
                            .muted();
                        ui.spacer();
                        reset = ui
                            .button("重置顺序")
                            .ghost()
                            .small()
                            .tooltip("恢复默认列顺序")
                            .disabled(busy || self.options.output_order.is_empty())
                            .clicked();
                    });
                ui.separator();
                if self.headers.is_empty() {
                    ui.column().fill().center().children(|ui| {
                        ui.text("暂无共同输出字段").text_sm().muted();
                    });
                } else {
                    ui.list(len).fill().row_height(38).show(|ui, index| {
                        let header = &self.headers[index];
                        ui.key(("inter", header), |ui| {
                            ui.column().fill().children(|ui| {
                                ui.row().fill().px(14).gap(8).items_center().children(|ui| {
                                    ui.text(index + 1).w(32).text_sm().mono().muted();
                                    ui.text(header)
                                        .text_sm()
                                        .w_fill()
                                        .truncate()
                                        .tooltip(header);
                                    if ui
                                        .button(format_args!("上移输出字段：{header}"))
                                        .icon(IconName::ArrowUp)
                                        .icon_only()
                                        .outline()
                                        .small()
                                        .tooltip("上移此列")
                                        .disabled(busy || index == 0)
                                        .clicked()
                                    {
                                        move_to = Some((index, index - 1));
                                    }
                                    if ui
                                        .button(format_args!("下移输出字段：{header}"))
                                        .icon(IconName::ArrowDown)
                                        .icon_only()
                                        .outline()
                                        .small()
                                        .tooltip("下移此列")
                                        .disabled(busy || index + 1 >= len)
                                        .clicked()
                                    {
                                        move_to = Some((index, index + 1));
                                    }
                                });
                                ui.separator();
                            });
                        });
                    });
                }
            });
        if let Some((from, to)) = move_to {
            self.options.output_order = self.headers.clone();
            self.options.output_order.swap(from, to);
            self.refresh_plan();
        } else if reset {
            self.options.output_order.clear();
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
    fn rules_strip_renders_single_inline_filter_select_when_column_is_missing() {
        use cpui::{accesskit::Role, App, Context, Offscreen, Theme};

        let app = SheetForge {
            headers: vec!["金额".into()],
            options: crate::model::MergeOptions {
                filter_column: "缺失字段".into(),
                ..crate::model::MergeOptions::default()
            },
            ..SheetForge::default()
        };

        struct Host(SheetForge);
        impl App for Host {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                self.0.rules_strip(ui, false);
            }
        }

        let mut host = Host(app);
        let mut target = Offscreen::new(960.0, 240.0, 1.0).unwrap();
        let mut context = Context::new(Theme::light());
        context.frame(&mut target, &mut host);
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
    fn mapping_view_detects_conflicts_and_flattens_expanded_source_rows() {
        let directory = tempfile::tempdir().unwrap();
        let a_path = directory.path().join("a.csv");
        let b_path = directory.path().join("b.csv");
        std::fs::write(&a_path, "金额,备注\n100,x\n").unwrap();
        std::fs::write(&b_path, "金额,备注\n200,y\n").unwrap();
        let mut a = scan::scan_file(&a_path).unwrap().0.remove(0);
        a.mappings[1].target_name = "金额".into();
        let b = scan::scan_file(&b_path).unwrap().0.remove(0);
        let tables = vec![a, b];

        let mut view = MappingView {
            only_shared: true,
            ..MappingView::default()
        };
        let headers = vec!["金额".into(), "备注".into()];
        view.rebuild(&tables, &headers, MergeMode::Manual);
        assert!(view.conflicts.contains(&(0, 0)));
        assert!(view.conflicts.contains(&(0, 1)));
        assert_eq!(view.flat_rows.len(), 1);

        let key = group_key(&view.groups[view.visible[0]]);
        view.toggle_expanded(key);
        // 1 group row + 1 expand toolbar + 2 source member rows
        assert_eq!(view.flat_rows.len(), 4);
    }

    #[test]
    fn mapping_page_renders_inline_switches_for_every_field_and_toggles_exclude() {
        use cpui::{accesskit::Role, Context, Offscreen, Theme};

        let directory = tempfile::tempdir().unwrap();
        let a_path = directory.path().join("a.csv");
        std::fs::write(&a_path, "姓名,金额,备注\n甲,100,ok\n").unwrap();
        let table = scan::scan_file(&a_path).unwrap().0.remove(0);

        let mut app = SheetForge::default();
        app.replace_workspace(vec![table], crate::model::MergeOptions::default());
        app.page = Page::Mapping;

        let mut target = Offscreen::new(1200.0, 760.0, 1.0).unwrap();
        let mut context = Context::new(Theme::light());
        context.frame(&mut target, &mut app);

        let switches: Vec<(String, Option<cpui::accesskit::Toggled>)> = context
            .accessibility()
            .nodes
            .into_iter()
            .filter(|(_, node)| node.role() == Role::Switch)
            .map(|(_, node)| (node.label().unwrap_or_default().to_owned(), node.toggled()))
            .collect();
        // 3 top rules switches + 3 field enable switches
        assert!(
            switches.len() >= 6,
            "expected >= 6 switches (3 rules + 3 fields), got {switches:?}"
        );
        for field in ["姓名", "金额", "备注"] {
            assert!(
                switches.iter().any(|(label, toggled)| label.contains(field)
                    && *toggled == Some(cpui::accesskit::Toggled::True)),
                "missing ON switch for field {field} in {switches:?}"
            );
        }

        // Exclude "备注" and verify switch reflects OFF and status filter works.
        app.sources[0].mappings[2].enabled = false;
        app.refresh_plan();
        context.frame(&mut target, &mut app);
        let switches_after: Vec<(String, Option<cpui::accesskit::Toggled>)> = context
            .accessibility()
            .nodes
            .into_iter()
            .filter(|(_, node)| node.role() == Role::Switch)
            .map(|(_, node)| (node.label().unwrap_or_default().to_owned(), node.toggled()))
            .collect();
        assert!(
            switches_after
                .iter()
                .any(|(label, toggled)| label.contains("备注")
                    && *toggled == Some(cpui::accesskit::Toggled::False)),
            "expected OFF switch for excluded field 备注 in {switches_after:?}"
        );
        assert_eq!(app.mapping_view.counts(&app.sources), (3, 2, 1));
    }

    #[test]
    fn expanded_multi_source_group_shows_per_source_switches_and_partial_state() {
        use cpui::{accesskit::Role, Context, Offscreen, Theme};

        let directory = tempfile::tempdir().unwrap();
        let a_path = directory.path().join("a.csv");
        let b_path = directory.path().join("b.csv");
        std::fs::write(&a_path, "金额,备注\n100,a\n").unwrap();
        std::fs::write(&b_path, "金额,备注\n200,b\n").unwrap();
        let a = scan::scan_file(&a_path).unwrap().0.remove(0);
        let mut b = scan::scan_file(&b_path).unwrap().0.remove(0);
        // Disable 金额 only in table b -> partial state
        b.mappings[0].enabled = false;

        let mut app = SheetForge::default();
        app.replace_workspace(vec![a, b], crate::model::MergeOptions::default());
        app.page = Page::Mapping;
        let amount_key = group_key(&app.mapping_view.groups[0]);
        app.mapping_view.toggle_expanded(amount_key);

        let mut target = Offscreen::new(1200.0, 760.0, 1.0).unwrap();
        let mut context = Context::new(Theme::light());
        context.frame(&mut target, &mut app);

        let switches: Vec<(String, Option<cpui::accesskit::Toggled>)> = context
            .accessibility()
            .nodes
            .into_iter()
            .filter(|(_, node)| node.role() == Role::Switch)
            .map(|(_, node)| (node.label().unwrap_or_default().to_owned(), node.toggled()))
            .collect();
        // Top 3 rules + 2 field rows + 2 expanded member rows = 7 switches
        assert!(
            switches.len() >= 7,
            "expected >= 7 switches including expanded per-source switches, got {switches:?}"
        );
        assert!(switches
            .iter()
            .any(|(label, toggled)| label.contains("a.csv")
                && *toggled == Some(cpui::accesskit::Toggled::True)));
        assert!(switches
            .iter()
            .any(|(label, toggled)| label.contains("b.csv")
                && *toggled == Some(cpui::accesskit::Toggled::False)));
    }

    #[test]
    fn swapping_reversed_ab_columns_aligns_merged_preview_rows() {
        let directory = tempfile::tempdir().unwrap();
        let a_path = directory.path().join("表1.csv");
        let b_path = directory.path().join("表2.csv");
        std::fs::write(&a_path, "A,B\n张三,1380000\n").unwrap();
        std::fs::write(&b_path, "A,B\n1390000,李四\n").unwrap();
        let mut tables = vec![
            scan::scan_file(&a_path).unwrap().0.remove(0),
            scan::scan_file(&b_path).unwrap().0.remove(0),
        ];
        let mut options = crate::model::MergeOptions::default();

        let plan = workspace::detect_rename_conflicts(&tables, &[(1, 0)], "B").unwrap();
        assert!(plan.can_swap);
        assert_eq!(plan.conflicts.len(), 1);
        assert_eq!(plan.conflicts[0].existing_field, (1, 1));

        let resolved = workspace::apply_rename_with_resolution(
            &mut tables,
            &mut options,
            &[(1, 0)],
            "B",
            ConflictResolution::SwapTargets,
        )
        .unwrap();
        assert_eq!(resolved, 1);
        assert_eq!(tables[1].mappings[0].target_name, "B");
        assert_eq!(tables[1].mappings[1].target_name, "A");

        let preview = crate::inspect::preview_merged(&tables, &options, 5).unwrap();
        assert_eq!(preview.headers, ["A", "B"]);
        assert_eq!(preview.groups[0].rows, [["张三", "1380000"]]);
        assert_eq!(preview.groups[1].rows, [["李四", "1390000"]]);
    }

    #[test]
    fn excluding_conflicting_column_disables_old_target_and_keeps_renamed_column() {
        let directory = tempfile::tempdir().unwrap();
        let b_path = directory.path().join("表2.csv");
        std::fs::write(&b_path, "A,B\n1390000,李四\n").unwrap();
        let mut tables = vec![scan::scan_file(&b_path).unwrap().0.remove(0)];
        let mut options = crate::model::MergeOptions::default();

        let resolved = workspace::apply_rename_with_resolution(
            &mut tables,
            &mut options,
            &[(0, 0)],
            "B",
            ConflictResolution::ExcludeExisting,
        )
        .unwrap();
        assert_eq!(resolved, 1);
        assert_eq!(tables[0].mappings[0].target_name, "B");
        assert!(tables[0].mappings[0].enabled);
        assert!(!tables[0].mappings[1].enabled);
    }

    #[test]
    fn rename_conflict_dialog_renders_swap_and_exclude_buttons() {
        use cpui::{App, Context, Offscreen, Theme};

        let directory = tempfile::tempdir().unwrap();
        let a_path = directory.path().join("表1.csv");
        let b_path = directory.path().join("表2.csv");
        std::fs::write(&a_path, "A,B\n张三,1380000\n").unwrap();
        std::fs::write(&b_path, "A,B\n1390000,李四\n").unwrap();
        let tables = vec![
            scan::scan_file(&a_path).unwrap().0.remove(0),
            scan::scan_file(&b_path).unwrap().0.remove(0),
        ];

        let mut app = SheetForge::default();
        app.replace_workspace(tables, crate::model::MergeOptions::default());
        app.page = Page::Mapping;

        struct Host {
            app: SheetForge,
            triggered: bool,
        }
        impl App for Host {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                if !self.triggered {
                    self.triggered = true;
                    let key = ("a".to_owned(), "a".to_owned());
                    self.app.try_rename_fields(
                        ui,
                        Some(key),
                        vec![(1, 0)],
                        "B",
                        false,
                        true,
                        false,
                    );
                }
                self.app.mapping_dialogs(ui);
            }
        }

        let mut host = Host {
            app,
            triggered: false,
        };
        let mut target = Offscreen::new(960.0, 640.0, 1.0).unwrap();
        let mut context = Context::new(Theme {
            motion: 0.0,
            ..Theme::light()
        });
        context.frame(&mut target, &mut host);
        let labels: Vec<String> = context
            .accessibility()
            .nodes
            .into_iter()
            .filter_map(|(_, node)| node.label().map(str::to_owned))
            .collect();
        assert!(
            labels.iter().any(|l| l.contains("直接互换目标名")),
            "missing swap button in {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l.contains("改为「B」并排除原列")),
            "missing exclude button in {labels:?}"
        );
    }

    #[test]
    fn switching_pages_flushes_pending_draft_and_blocks_on_conflict() {
        use cpui::{App, Context, Offscreen, Theme};

        let directory = tempfile::tempdir().unwrap();
        let a_path = directory.path().join("表1.csv");
        let b_path = directory.path().join("表2.csv");
        std::fs::write(&a_path, "A,B\n甲,1\n").unwrap();
        std::fs::write(&b_path, "A,B\n2,乙\n").unwrap();
        let tables = vec![
            scan::scan_file(&a_path).unwrap().0.remove(0),
            scan::scan_file(&b_path).unwrap().0.remove(0),
        ];

        struct SwitchHost {
            app: SheetForge,
            phase: u8,
            fired: bool,
            conflict_open: bool,
        }
        impl App for SwitchHost {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                if !self.fired {
                    self.fired = true;
                    match self.phase {
                        0 => {
                            // Phase 0: non-conflicting draft should commit & switch to Output.
                            self.app
                                .mapping_view
                                .target_drafts
                                .insert(("a".into(), "a".into()), "姓名".into());
                            self.app.switch_page(ui, Page::Output);
                        }
                        1 => {
                            // Phase 1: conflicting per-source draft should block leaving Mapping & open conflict dialog.
                            self.app.page = Page::Mapping;
                            self.app
                                .mapping_view
                                .source_target_drafts
                                .insert((1, 0), "B".into());
                            self.app.switch_page(ui, Page::Output);
                        }
                        _ => {}
                    }
                }
                self.conflict_open = ui.is_dialog_open("rename-conflict");
            }
        }

        let mut app = SheetForge::default();
        app.replace_workspace(tables, crate::model::MergeOptions::default());
        app.page = Page::Mapping;

        let mut host = SwitchHost {
            app,
            phase: 0,
            fired: false,
            conflict_open: false,
        };
        let mut target = Offscreen::new(960.0, 640.0, 1.0).unwrap();
        let mut context = Context::new(Theme {
            motion: 0.0,
            ..Theme::light()
        });

        context.frame(&mut target, &mut host);
        assert_eq!(host.app.page, Page::Output);
        assert_eq!(host.app.sources[0].mappings[0].target_name, "姓名");
        assert_eq!(host.app.sources[1].mappings[0].target_name, "姓名");
        assert!(host.app.mapping_view.target_drafts.is_empty());

        host.phase = 1;
        host.fired = false;
        context.frame(&mut target, &mut host);
        assert_eq!(host.app.page, Page::Mapping);
        assert!(host.conflict_open);
    }

    #[test]
    fn rebuild_clears_stale_drafts_after_parent_rename_and_swap() {
        let directory = tempfile::tempdir().unwrap();
        let a_path = directory.path().join("表1.csv");
        let b_path = directory.path().join("表2.csv");
        std::fs::write(&a_path, "A,B\n甲,1\n").unwrap();
        std::fs::write(&b_path, "A,B\n2,乙\n").unwrap();
        let tables = vec![
            scan::scan_file(&a_path).unwrap().0.remove(0),
            scan::scan_file(&b_path).unwrap().0.remove(0),
        ];

        let mut app = SheetForge::default();
        app.replace_workspace(tables, crate::model::MergeOptions::default());
        app.mapping_view
            .target_drafts
            .insert(("a".into(), "a".into()), "旧草稿".into());
        app.mapping_view
            .source_target_drafts
            .insert((1, 1), "B".into());

        workspace::apply_rename_with_resolution(
            &mut app.sources,
            &mut app.options,
            &[(1, 0)],
            "B",
            ConflictResolution::SwapTargets,
        )
        .unwrap();
        app.refresh_plan();

        assert!(app.mapping_view.target_drafts.is_empty());
        assert!(app.mapping_view.source_target_drafts.is_empty());
    }

    #[test]
    fn bulk_enable_skips_conflicting_excluded_columns_and_enables_safe_ones() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("表2.csv");
        std::fs::write(&path, "A,B,C\n1,2,3\n").unwrap();
        let mut tables = vec![scan::scan_file(&path).unwrap().0.remove(0)];
        // A -> B (enabled), B -> B (excluded), C -> C (excluded)
        tables[0].mappings[0].target_name = "B".into();
        tables[0].mappings[1].enabled = false;
        tables[0].mappings[2].enabled = false;

        let (enabled, skipped) =
            workspace::enable_non_conflicting(&mut tables, &[(0, 0), (0, 1), (0, 2)]);
        assert_eq!(enabled, 1);
        assert_eq!(skipped, 1);
        assert!(tables[0].mappings[0].enabled);
        assert!(!tables[0].mappings[1].enabled);
        assert!(tables[0].mappings[2].enabled);
    }

    #[test]
    fn split_field_dialog_shows_inline_validation_error_text() {
        use cpui::{App, Context, Offscreen, Theme};

        struct SplitHost {
            app: SheetForge,
            opened: bool,
        }
        impl App for SplitHost {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                if !self.opened {
                    self.opened = true;
                    self.app.mapping_view.split_dialog = SplitDialogState {
                        group_key: Some(("a".into(), "a".into())),
                        group_name: "A".into(),
                        group_target: "A".into(),
                        members: vec![(0, 0)],
                        target: String::new(),
                        error: Some("请输入拆分后的目标字段名".into()),
                    };
                    ui.open_dialog("split-field");
                }
                self.app.mapping_dialogs(ui);
            }
        }

        let mut host = SplitHost {
            app: SheetForge::default(),
            opened: false,
        };
        let mut target = Offscreen::new(960.0, 640.0, 1.0).unwrap();
        let mut context = Context::new(Theme {
            motion: 0.0,
            ..Theme::light()
        });
        context.frame(&mut target, &mut host);
        let texts: Vec<String> = context
            .accessibility()
            .nodes
            .into_iter()
            .filter_map(|(_, node)| node.value().or_else(|| node.label()).map(str::to_owned))
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("请输入拆分后的目标字段名")),
            "expected inline validation error inside split dialog, got {texts:?}"
        );
    }
}
