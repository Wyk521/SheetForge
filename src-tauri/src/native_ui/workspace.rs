use crate::model::{header_key, MergeOptions, SourceTable, TransformOp};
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

pub(super) enum Change<'a> {
    Rename(&'a str),
    Enabled(bool),
    Transform(TransformOp),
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
            let enabled = match change {
                Change::Enabled(enabled) if editing => enabled,
                _ => mapping.enabled,
            };
            if !enabled {
                continue;
            }
            let target = match change {
                Change::Rename(target) if editing => target,
                _ => &mapping.target_name,
            };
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
    let mut renamed = HashSet::new();
    for &(table, field) in members {
        let mapping = &mut tables[table].mappings[field];
        match change {
            Change::Rename(target) => {
                let old_key = header_key(&mapping.target_name);
                if old_key != header_key(target) {
                    renamed.insert(old_key);
                }
                mapping.target_name = target.trim().to_owned();
            }
            Change::Enabled(enabled) => mapping.enabled = enabled,
            Change::Transform(transform) => mapping.transform = transform,
        }
    }
    if let Change::Rename(target) = change {
        if !renamed.is_empty() && !options.output_order.is_empty() {
            update_output_order(tables, options, &renamed, target.trim());
        }
    }
    Ok(())
}

fn update_output_order(
    tables: &[SourceTable],
    options: &mut MergeOptions,
    renamed: &HashSet<String>,
    target: &str,
) {
    let active: HashSet<_> = tables
        .iter()
        .filter(|table| table.enabled)
        .flat_map(|table| &table.mappings)
        .filter(|mapping| mapping.enabled)
        .map(|mapping| header_key(&mapping.target_name))
        .collect();
    let target_key = header_key(target);
    let mut inserted = options
        .output_order
        .iter()
        .any(|header| header_key(header) == target_key);
    let mut order = Vec::new();
    for header in std::mem::take(&mut options.output_order) {
        let key = header_key(&header);
        let replaced = renamed.contains(&key);
        if !replaced || active.contains(&key) || key == target_key {
            order.push(header);
        }
        if replaced && !inserted {
            order.push(target.to_owned());
            inserted = true;
        }
    }
    if renamed.contains(&header_key(&options.filter_column))
        && !active.contains(&header_key(&options.filter_column))
    {
        options.filter_column = target.to_owned();
    }
    options.output_order = order;
}
