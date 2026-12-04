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
