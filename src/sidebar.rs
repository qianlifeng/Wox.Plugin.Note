use std::collections::HashMap;

use crate::document::{plain, title};
use crate::storage::{group_path, Entry, Group, Placement};

#[derive(Debug, Clone)]
pub struct SidebarRow {
    pub group: bool,
    pub id: String,
    pub parent: String,
    pub label: String,
    pub depth: usize,
    pub expanded: bool,
}

fn parent_of<'a>(mut id: &'a str, groups: &'a HashMap<String, Group>) -> String {
    if group_path(id, groups).is_empty() {
        return String::new();
    }
    while let Some(g) = groups.get(id) {
        if !g.deleted.unwrap_or(false) {
            break;
        }
        id = g.parent_id.as_str();
    }
    id.to_string()
}

pub fn sidebar_rows(
    notes: &[Entry],
    groups: &HashMap<String, Group>,
    placements: &HashMap<String, Placement>,
    expanded: &HashMap<String, bool>,
    search: &str,
    scores: Option<&HashMap<String, i64>>,
) -> Vec<SidebarRow> {
    let mut folders: HashMap<String, Vec<&Group>> = HashMap::new();
    let mut entries: HashMap<String, Vec<&Entry>> = HashMap::new();

    for g in groups.values() {
        if g.deleted.unwrap_or(false) {
            continue;
        }
        let parent = parent_of(&g.parent_id, groups);
        folders.entry(parent).or_default().push(g);
    }

    let query = search.trim().to_lowercase();
    for e in notes {
        let raw_parent = placements
            .get(&e.note.id)
            .map(|p| p.parent_id.as_str())
            .unwrap_or("");
        let parent = parent_of(raw_parent, groups);
        if let Some(s) = scores {
            if !s.contains_key(&e.note.id) {
                continue;
            }
        } else if !query.is_empty() {
            let haystack = format!("{} {}", group_path(&parent, groups), plain(&e.note.document))
                .to_lowercase();
            if !haystack.contains(&query) {
                continue;
            }
        }
        entries.entry(parent).or_default().push(e);
    }

    let mut rows = Vec::new();
    let append_notes =
        |parent: &str, items: &mut Vec<&Entry>, depth: usize, rows: &mut Vec<SidebarRow>| {
            items.sort_by(|a, b| {
                let x = placements.get(&a.note.id);
                let y = placements.get(&b.note.id);
                match (x, y) {
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (Some(px), Some(py)) => px
                        .order
                        .cmp(&py.order)
                        .then_with(|| a.note.id.cmp(&b.note.id)),
                    (None, None) => b
                        .note
                        .updated_at
                        .cmp(&a.note.updated_at)
                        .then_with(|| a.note.id.cmp(&b.note.id)),
                }
            });
            for e in items {
                rows.push(SidebarRow {
                    group: false,
                    id: e.note.id.clone(),
                    parent: parent.to_string(),
                    label: title(&e.note.document),
                    depth,
                    expanded: false,
                });
            }
        };

    if !query.is_empty() {
        for (parent, mut items) in entries {
            append_notes(&parent, &mut items, 0, &mut rows);
        }
        if let Some(s) = scores {
            rows.sort_by(|a, b| {
                s.get(&b.id)
                    .copied()
                    .unwrap_or(0)
                    .cmp(&s.get(&a.id).copied().unwrap_or(0))
            });
        }
    } else {
        fn visit(
            parent: &str,
            depth: usize,
            folders: &HashMap<String, Vec<&Group>>,
            entries: &mut HashMap<String, Vec<&Entry>>,
            expanded: &HashMap<String, bool>,
            append_notes: &dyn Fn(&str, &mut Vec<&Entry>, usize, &mut Vec<SidebarRow>),
            rows: &mut Vec<SidebarRow>,
        ) {
            if let Some(children) = folders.get(parent) {
                let mut sorted = children.clone();
                sorted.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
                for group in sorted {
                    let is_exp = expanded.get(&group.id).copied().unwrap_or(false);
                    rows.push(SidebarRow {
                        group: true,
                        id: group.id.clone(),
                        parent: parent.to_string(),
                        label: group.name.clone(),
                        depth,
                        expanded: is_exp,
                    });
                    if is_exp {
                        visit(
                            &group.id,
                            depth + 1,
                            folders,
                            entries,
                            expanded,
                            append_notes,
                            rows,
                        );
                    }
                }
            }
            if let Some(mut items) = entries.remove(parent) {
                append_notes(parent, &mut items, depth, rows);
            }
        }
        visit(
            "",
            0,
            &folders,
            &mut entries,
            expanded,
            &append_notes,
            &mut rows,
        );
    }
    rows
}
