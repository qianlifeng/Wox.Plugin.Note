use std::collections::{HashMap, HashSet};
use wox_plugin::{Context, SetSettingEdit, WoxApi};

use crate::sidebar::sidebar_rows;
use crate::storage::{Group, Placement, Store};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropPosition {
    Before,
    Inside,
    After,
}

impl DropPosition {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "before" => Some(Self::Before),
            "inside" => Some(Self::Inside),
            "after" => Some(Self::After),
            _ => None,
        }
    }
}

pub fn drop_row(
    ctx: &Context,
    api: &WoxApi,
    store: &mut Store,
    source_key: &str,
    target_key: &str,
    position: DropPosition,
) -> Result<(), String> {
    if source_key == target_key {
        return Ok(());
    }
    let notes = store.notes(ctx, api, false)?;
    let group_records = store.rows::<Group, _>(ctx, api, "group:", |g| Some(g.id.clone()))?;
    let placement_records =
        store.rows::<Placement, _>(ctx, api, "placement:", |p| Some(p.note_id.clone()))?;

    let mut groups = HashMap::new();
    let mut expanded = HashMap::new();
    let mut raw_records = HashMap::new();
    for r in group_records {
        expanded.insert(r.value.id.clone(), true);
        raw_records.insert(format!("group:{}", r.value.id), r.raw);
        groups.insert(r.value.id.clone(), r.value);
    }
    let mut placements = HashMap::new();
    for r in placement_records {
        raw_records.insert(format!("placement:{}", r.value.note_id), r.raw);
        placements.insert(r.value.note_id.clone(), r.value);
    }

    let rows = sidebar_rows(&notes, &groups, &placements, &expanded, "", None);
    let row_key = |r: &crate::sidebar::SidebarRow| {
        if r.group {
            format!("expand/{}", r.id)
        } else {
            format!("open/{}", r.id)
        }
    };

    let source = rows.iter().find(|r| row_key(r) == source_key).cloned();
    let target = rows.iter().find(|r| row_key(r) == target_key).cloned();
    let Some(source) = source else {
        return Ok(());
    };
    if target.is_none() && target_key != "root" {
        return Ok(());
    }
    if position == DropPosition::Inside {
        if target.as_ref().is_some_and(|t| !t.group) {
            return Ok(());
        }
    } else {
        let Some(ref t) = target else {
            return Ok(());
        };
        if t.group != source.group {
            return Ok(());
        }
    }

    let parent = if position == DropPosition::Inside {
        target.as_ref().map(|t| t.id.clone()).unwrap_or_default()
    } else {
        target.as_ref().map(|t| t.parent.clone()).unwrap_or_default()
    };

    let mut ancestors = HashSet::new();
    let mut cur = parent.as_str();
    while !cur.is_empty() {
        if !ancestors.insert(cur.to_string()) || (source.group && cur == source.id) {
            return Ok(());
        }
        cur = groups.get(cur).map(|g| g.parent_id.as_str()).unwrap_or("");
    }

    let mut siblings: Vec<_> = rows
        .into_iter()
        .filter(|r| r.group == source.group && r.parent == parent && r.id != source.id)
        .collect();

    let insert_idx = if position == DropPosition::Inside {
        siblings.len()
    } else {
        let tid = &target.as_ref().unwrap().id;
        let idx = siblings.iter().position(|r| &r.id == tid).unwrap_or(0);
        if position == DropPosition::After {
            idx + 1
        } else {
            idx
        }
    };
    siblings.insert(insert_idx, source.clone());

    let mut edits = Vec::new();
    for (order, row) in siblings.iter().enumerate() {
        let k = format!("{}{}", if row.group { "group:" } else { "placement:" }, row.id);
        let raw = raw_records.get(&k);
        let value = if let Some(raw_str) = raw {
            let mut val: serde_json::Value =
                serde_json::from_str(raw_str).unwrap_or_else(|_| serde_json::json!({}));
            if val.get("parentId").and_then(|v| v.as_str()) == Some(parent.as_str())
                && val.get("order").and_then(|v| v.as_u64()) == Some(order as u64)
            {
                raw_str.clone()
            } else {
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("parentId".to_string(), serde_json::json!(parent));
                    obj.insert("order".to_string(), serde_json::json!(order));
                }
                serde_json::to_string(&val).unwrap_or_else(|_| raw_str.clone())
            }
        } else {
            serde_json::to_string(&Placement {
                note_id: row.id.clone(),
                parent_id: parent.clone(),
                order: order as i64,
            })
            .unwrap()
        };
        let mut edit = SetSettingEdit::upsert(k, value);
        if let Some(prev) = raw {
            edit = edit.expected_value(prev.clone());
        } else {
            edit = edit.expect_missing(true);
        }
        edits.push(edit);
    }

    for id in ancestors {
        let k = format!("group:{}", id);
        if let Some(raw) = raw_records.get(&k) {
            edits.push(SetSettingEdit::upsert(k, raw.clone()).expected_value(raw.clone()));
        }
    }
    if !source.group {
        if let Some(note) = notes.iter().find(|n| n.note.id == source.id) {
            if let Some(raw) = &note.raw {
                edits.push(
                    SetSettingEdit::upsert(format!("note:{}", source.id), raw.clone())
                        .expected_value(raw.clone()),
                );
            }
        }
    }
    store.apply(ctx, api, edits)
}
