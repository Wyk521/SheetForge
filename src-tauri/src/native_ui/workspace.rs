use crate::model::{
    build_output_plan, header_key, ColumnMapping, MergeOptions, SourceTable, TransformOp,
};
use anyhow::{bail, Result};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) type Field = (usize, usize);

pub(super) struct FieldGroup {
    pub name: String,
    pub target: String,
    pub members: Vec<Field>,
}

pub(super) fn group_fields(tables: &[SourceTable], headers: &[String]) -> Vec<FieldGroup> {
    let mut groups: BTreeMap<_, FieldGroup> = BTreeMap::new();
    let positions: HashMap<_, _> = headers
        .iter()
        .enumerate()
        .map(|(index, header)| (header_key(header), index))
        .collect();
    for (table_index, table) in tables.iter().enumerate().filter(|(_, table)| table.enabled) {
        for (index, mapping) in table.mappings.iter().enumerate() {
            let key = (
                header_key(&mapping.source_name),
                header_key(&mapping.target_name),
            );
            let group = groups.entry(key).or_insert_with(|| FieldGroup {
                name: mapping.source_name.clone(),
                target: mapping.target_name.clone(),
                members: Vec::new(),
            });
            group.members.push((table_index, index));
        }
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by_cached_key(|group| {
        (
            positions
                .get(&header_key(&group.target))
                .copied()
                .unwrap_or(usize::MAX),
            std::cmp::Reverse(group.members.len()),
            header_key(&group.name),
        )
    });
    groups
}

#[derive(Clone, Copy)]
pub(super) enum Change<'a> {
    Rename(&'a str),
    Enabled(bool),
    Transform(TransformOp),
    Reset,
}

impl<'a> Change<'a> {
    fn values(self, mapping: &'a ColumnMapping) -> (&'a str, bool, TransformOp) {
        match self {
            Self::Rename(target) => (target.trim(), mapping.enabled, mapping.transform),
            Self::Enabled(enabled) => (&mapping.target_name, enabled, mapping.transform),
            Self::Transform(transform) => (&mapping.target_name, mapping.enabled, transform),
            Self::Reset => (&mapping.source_name, true, TransformOp::None),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RenameConflict {
    pub table_index: usize,
    pub table_name: String,
    pub source_field: Field,
    pub source_column: usize,
    pub source_name: String,
    pub old_target: String,
    pub existing_field: Field,
    pub existing_column: usize,
    pub existing_source_name: String,
    pub existing_target: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RenameConflictPlan {
    pub conflicts: Vec<RenameConflict>,
    pub can_swap: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConflictResolution {
    SwapTargets,
    ExcludeExisting,
}

pub(super) fn detect_rename_conflicts(
    tables: &[SourceTable],
    members: &[Field],
    target: &str,
) -> Result<RenameConflictPlan> {
    let target = target.trim();
    let target_key = header_key(target);
    if target_key.is_empty() {
        bail!("目标字段名不能为空");
    }

    let by_table = members.iter().fold(
        BTreeMap::<usize, Vec<usize>>::new(),
        |mut grouped, &(table, field)| {
            let entry = grouped.entry(table).or_default();
            if !entry.contains(&field) {
                entry.push(field);
            }
            grouped
        },
    );

    let mut conflicts = Vec::new();
    let mut can_swap = true;

    for (&table_index, fields) in &by_table {
        let table = &tables[table_index];
        let enabled_editing: Vec<usize> = fields
            .iter()
            .copied()
            .filter(|&index| table.mappings[index].enabled)
            .collect();
        if enabled_editing.len() > 1 {
            bail!("{} 中已有另一列映射到「{}」", table.display_name(), target);
        }
        let Some(&source_index_in_table) = enabled_editing.first() else {
            continue;
        };
        let source_mapping = &table.mappings[source_index_in_table];
        let old_target = source_mapping.target_name.trim().to_owned();
        let old_key = header_key(&old_target);
        if old_key == target_key {
            continue;
        }

        let existing_matches: Vec<usize> = table
            .mappings
            .iter()
            .enumerate()
            .filter(|(index, mapping)| {
                *index != source_index_in_table
                    && mapping.enabled
                    && header_key(&mapping.target_name) == target_key
            })
            .map(|(index, _)| index)
            .collect();

        if existing_matches.is_empty() {
            continue;
        }
        if existing_matches.len() > 1 || old_key.is_empty() {
            can_swap = false;
        } else {
            // Check whether swapping `existing -> old_target` would collide with a third column.
            let existing_idx = existing_matches[0];
            let third_collision = table.mappings.iter().enumerate().any(|(index, mapping)| {
                index != source_index_in_table
                    && index != existing_idx
                    && mapping.enabled
                    && header_key(&mapping.target_name) == old_key
            });
            if third_collision {
                can_swap = false;
            }
        }

        for existing_idx in existing_matches {
            let existing = &table.mappings[existing_idx];
            conflicts.push(RenameConflict {
                table_index,
                table_name: table.display_name(),
                source_field: (table_index, source_index_in_table),
                source_column: source_mapping.source_index + 1,
                source_name: source_mapping.source_name.clone(),
                old_target: old_target.clone(),
                existing_field: (table_index, existing_idx),
                existing_column: existing.source_index + 1,
                existing_source_name: existing.source_name.clone(),
                existing_target: existing.target_name.clone(),
            });
        }
    }

    if conflicts.is_empty() {
        can_swap = false;
    }

    Ok(RenameConflictPlan {
        conflicts,
        can_swap,
    })
}

pub(super) fn apply_rename_with_resolution(
    tables: &mut [SourceTable],
    options: &mut MergeOptions,
    members: &[Field],
    target: &str,
    resolution: ConflictResolution,
) -> Result<usize> {
    let target = target.trim();
    let plan = detect_rename_conflicts(tables, members, target)?;
    if plan.conflicts.is_empty() {
        apply_fields(tables, options, members, Change::Rename(target))?;
        return Ok(0);
    }
    if resolution == ConflictResolution::SwapTargets && !plan.can_swap {
        bail!("当前冲突包含多列重复目标，无法直接互换，请选择「排除原列」或先单独处理冲突列");
    }

    let mut renamed: HashMap<String, Vec<String>> = HashMap::new();
    let mut record_rename = |old_name: &str, new_name: &str| {
        let old_key = header_key(old_name);
        let new_key = header_key(new_name);
        if old_key != new_key {
            let targets = renamed.entry(old_key).or_default();
            if !targets.iter().any(|name| header_key(name) == new_key) {
                targets.push(new_name.to_owned());
            }
        }
    };

    match resolution {
        ConflictResolution::SwapTargets => {
            for conflict in &plan.conflicts {
                let (table, existing_idx) = conflict.existing_field;
                let mapping = &mut tables[table].mappings[existing_idx];
                record_rename(&mapping.target_name, &conflict.old_target);
                mapping.target_name = conflict.old_target.clone();
            }
        }
        ConflictResolution::ExcludeExisting => {
            for conflict in &plan.conflicts {
                let (table, existing_idx) = conflict.existing_field;
                tables[table].mappings[existing_idx].enabled = false;
            }
        }
    }

    for &(table, field) in members {
        let mapping = &mut tables[table].mappings[field];
        record_rename(&mapping.target_name, target);
        mapping.target_name = target.to_owned();
    }

    if !renamed.is_empty() {
        let active: HashSet<_> = build_output_plan(tables, options)
            .headers
            .iter()
            .map(|name| header_key(name))
            .collect();
        let filter_key = header_key(&options.filter_column);
        if !active.contains(&filter_key) {
            if let Some([next_target]) = renamed.get(&filter_key).map(Vec::as_slice) {
                if active.contains(&header_key(next_target)) {
                    options.filter_column = next_target.clone();
                }
            }
        }
        update_output_order(options, &renamed, &active);
    }

    Ok(plan.conflicts.len())
}

pub(super) fn enable_non_conflicting(
    tables: &mut [SourceTable],
    members: &[Field],
) -> (usize, usize) {
    let mut enabled_count = 0;
    let mut skipped_conflicts = 0;
    for &(table_index, field_index) in members {
        let Some(table) = tables.get_mut(table_index) else {
            continue;
        };
        let Some(mapping) = table.mappings.get(field_index) else {
            continue;
        };
        if mapping.enabled {
            continue;
        }
        let target_key = header_key(&mapping.target_name);
        let collides = !target_key.is_empty()
            && table
                .mappings
                .iter()
                .enumerate()
                .any(|(other_index, other)| {
                    other_index != field_index
                        && other.enabled
                        && header_key(&other.target_name) == target_key
                });
        if collides {
            skipped_conflicts += 1;
        } else {
            table.mappings[field_index].enabled = true;
            enabled_count += 1;
        }
    }
    (enabled_count, skipped_conflicts)
}

pub(super) fn apply_fields(
    tables: &mut [SourceTable],
    options: &mut MergeOptions,
    members: &[Field],
    change: Change<'_>,
) -> Result<()> {
    if let Change::Rename(target) = change {
        if header_key(target).is_empty() {
            bail!("目标字段名不能为空");
        }
    }
    let by_table = members.iter().fold(
        BTreeMap::<usize, HashSet<usize>>::new(),
        |mut grouped, &(table, field)| {
            grouped.entry(table).or_default().insert(field);
            grouped
        },
    );
    for (&table_index, fields) in &by_table {
        let table = &tables[table_index];
        let mut counts = HashMap::<_, (usize, bool)>::new();
        for (index, mapping) in table.mappings.iter().enumerate() {
            let editing = fields.contains(&index);
            let (target, enabled, _) = if editing {
                change.values(mapping)
            } else {
                (&*mapping.target_name, mapping.enabled, mapping.transform)
            };
            if !enabled {
                continue;
            }
            let key = header_key(target);
            if key.is_empty() {
                continue;
            }
            let changed = editing && (!mapping.enabled || key != header_key(&mapping.target_name));
            let count = counts.entry(key).or_default();
            count.0 += 1;
            count.1 |= changed;
            if count.0 > 1 && count.1 {
                bail!("{} 中已有另一列映射到「{}」", table.display_name(), target);
            }
        }
    }
    let mut renamed: HashMap<String, Vec<String>> = HashMap::new();
    for &(table, field) in members {
        let mapping = &mut tables[table].mappings[field];
        let (target, enabled, transform) = change.values(mapping);
        if matches!(change, Change::Rename(_) | Change::Reset) {
            let old_key = header_key(&mapping.target_name);
            let new_key = header_key(target);
            if old_key != new_key {
                let targets = renamed.entry(old_key).or_default();
                if !targets.iter().any(|name| header_key(name) == new_key) {
                    targets.push(target.to_owned());
                }
            }
            mapping.target_name = target.to_owned();
        }
        mapping.enabled = enabled;
        mapping.transform = transform;
    }
    if !renamed.is_empty() {
        let active: HashSet<_> = build_output_plan(tables, options)
            .headers
            .iter()
            .map(|name| header_key(name))
            .collect();
        let filter_key = header_key(&options.filter_column);
        if !active.contains(&filter_key) {
            if let Some([target]) = renamed.get(&filter_key).map(Vec::as_slice) {
                if active.contains(&header_key(target)) {
                    options.filter_column = target.clone();
                }
            }
        }
        update_output_order(options, &renamed, &active);
    }
    Ok(())
}

fn update_output_order(
    options: &mut MergeOptions,
    renamed: &HashMap<String, Vec<String>>,
    active: &HashSet<String>,
) {
    let original: HashSet<_> = options
        .output_order
        .iter()
        .map(|header| header_key(header))
        .collect();
    let mut inserted = HashSet::new();
    let mut order = Vec::new();
    for header in std::mem::take(&mut options.output_order) {
        let key = header_key(&header);
        let targets = renamed.get(&key);
        if (targets.is_none() || active.contains(&key)) && inserted.insert(key) {
            order.push(header);
        }
        for target in targets.into_iter().flatten() {
            let target_key = header_key(target);
            if !original.contains(&target_key) && inserted.insert(target_key) {
                order.push(target.clone());
            }
        }
    }
    options.output_order = order;
}
