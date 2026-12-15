use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use wox_plugin::{
    Context, DeleteDataFileOption, ListSettingsOption, LogLevel, MatchStringsOption,
    SetSettingEdit, SetSettingsOption, WoxApi,
};

use crate::document::{empty, export_text, from_markdown, make_text_block, title, Document};
use crate::util::{encode_uri_component, new_uuid, now_ms};

pub const PLUGIN_ID: &str = "4d8b0a4e-1fd5-4d96-9c51-6d64793683fa";

pub fn note_link(id: &str) -> String {
    format!(
        "wox://plugin/{}?action=open&id={}",
        PLUGIN_ID,
        encode_uri_component(id)
    )
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: String,
    pub document: Document,
    pub schema_version: u32,
    pub revision: String,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub import_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub import_source: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub note: Note,
    pub raw: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub id: String,
    pub name: String,
    pub parent_id: String,
    pub order: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Placement {
    pub note_id: String,
    pub parent_id: String,
    pub order: i64,
}

#[derive(Debug, Clone)]
pub struct RowRecord<T> {
    pub value: T,
    pub raw: String,
}

#[derive(Debug, Clone, Default)]
pub struct TreeState {
    pub groups: HashMap<String, Group>,
    pub placements: HashMap<String, Placement>,
}

pub fn draft(doc: Option<Document>) -> Entry {
    let ts = now_ms();
    Entry {
        note: Note {
            schema_version: 1,
            id: new_uuid(),
            revision: new_uuid(),
            document: doc.unwrap_or_else(|| from_markdown("")),
            created_at: ts,
            updated_at: ts,
            pinned_at: None,
            deleted_at: None,
            import_fingerprint: None,
            import_source: None,
        },
        raw: None,
    }
}

pub struct Store {
    pub attachments_root: String,
    notes_cache: Option<Vec<Entry>>,
    notes_epoch: u64,
    tree_cache: Option<TreeState>,
    tree_epoch: u64,
}

pub fn collect_attachment_ids(doc: &Document) -> HashSet<String> {
    doc.blocks
        .iter()
        .filter_map(|b| {
            if let Some(img) = b
                .image
                .as_ref()
                .filter(|img| !img.id.is_empty() && img.url.is_none())
            {
                return Some(img.id.clone());
            }
            b.file
                .as_ref()
                .filter(|file| !file.id.is_empty())
                .map(|file| file.id.clone())
        })
        .filter(|id| id != "." && id != ".." && !id.contains(['\\', '/', ':', '\0']))
        .collect()
}

impl Store {
    pub fn new(attachments_root: String) -> Self {
        Self {
            attachments_root,
            notes_cache: None,
            notes_epoch: 0,
            tree_cache: None,
            tree_epoch: 0,
        }
    }

    pub fn invalidate(&mut self, key: Option<&str>) {
        if key.is_none_or(|k| k.starts_with("note:")) {
            self.notes_cache = None;
            self.notes_epoch += 1;
        }
        if key.is_none_or(|k| k.starts_with("group:") || k.starts_with("placement:")) {
            self.tree_cache = None;
            self.tree_epoch += 1;
        }
    }

    pub fn match_notes(
        &self,
        ctx: &Context,
        api: &WoxApi,
        notes: &[Entry],
        query: &str,
        path_fn: Option<&dyn Fn(&Entry) -> String>,
    ) -> HashMap<String, i64> {
        let mut scores = HashMap::new();
        for page in notes.chunks(100) {
            let mut candidates = Vec::with_capacity(page.len() * 2);
            for e in page {
                candidates.push(title(&e.note.document));
                let extra = path_fn.map(|f| f(e)).unwrap_or_default();
                let body = export_text(&e.note.document);
                let combined = match (extra.is_empty(), body.is_empty()) {
                    (true, true) => String::new(),
                    (false, true) => extra,
                    (true, false) => body,
                    (false, false) => format!("{} {}", extra, body),
                };
                candidates.push(combined);
            }
            let res = api.match_strings(ctx, MatchStringsOption::new(query, candidates));
            if !res.success {
                continue;
            }
            for (i, e) in page.iter().enumerate() {
                let heading = res.matches.get(2 * i);
                let body = res.matches.get(2 * i + 1);
                let h_matched = heading.is_some_and(|m| m.matched);
                let b_matched = body.is_some_and(|m| m.matched);
                if h_matched || b_matched {
                    let h_score = if h_matched {
                        heading.unwrap().score * 2
                    } else {
                        0
                    };
                    let b_score = if b_matched { body.unwrap().score } else { 0 };
                    scores.insert(e.note.id.clone(), h_score.max(b_score));
                }
            }
        }
        scores
    }

    pub fn clean_attachments(
        &self,
        ctx: &Context,
        api: &WoxApi,
        previous: &Document,
        next: Option<&Document>,
        open_documents: &[Document],
    ) {
        let candidate_ids = collect_attachment_ids(previous);
        let empty = HashSet::new();
        self.clean_attachments_from_ids(ctx, api, &candidate_ids, next, open_documents, &empty);
    }

    pub fn clean_attachments_from_ids(
        &self,
        ctx: &Context,
        api: &WoxApi,
        candidate_ids: &HashSet<String>,
        keep: Option<&Document>,
        open_documents: &[Document],
        protected_ids: &HashSet<String>,
    ) {
        let mut removed: HashSet<String> = candidate_ids
            .iter()
            .filter(|id| *id != "." && *id != ".." && !id.contains(['\\', '/', ':', '\0']))
            .cloned()
            .collect();
        if let Some(keep_doc) = keep {
            for id in collect_attachment_ids(keep_doc) {
                removed.remove(&id);
            }
        }
        for id in protected_ids {
            removed.remove(id);
        }
        if removed.is_empty() {
            return;
        }

        match self.rows::<Note, _>(ctx, api, "note:", |n| Some(n.id.clone())) {
            Ok(records) => {
                for r in records {
                    for id in collect_attachment_ids(&r.value.document) {
                        removed.remove(&id);
                    }
                }
                for doc in open_documents {
                    for id in collect_attachment_ids(doc) {
                        removed.remove(&id);
                    }
                }
                for id in removed {
                    let del = api.delete_data_file(
                        ctx,
                        DeleteDataFileOption::new(format!("attachments/{}", id)),
                    );
                    if !del.success && !del.err_msg.is_empty() {
                        api.log(
                            ctx,
                            LogLevel::Warning,
                            &format!("Could not delete unused note image {}: {}", id, del.err_msg),
                        );
                    }
                }
            }
            Err(err) => {
                api.log(
                    ctx,
                    LogLevel::Warning,
                    &format!("Could not clean unused note images: {}", err),
                );
            }
        }
    }

    pub fn rows<T, F>(
        &self,
        ctx: &Context,
        api: &WoxApi,
        prefix: &str,
        id_fn: F,
    ) -> Result<Vec<RowRecord<T>>, String>
    where
        T: for<'de> Deserialize<'de>,
        F: Fn(&T) -> Option<String>,
    {
        let mut result = Vec::new();
        let mut cursor = String::new();
        loop {
            let page = api.list_settings(
                ctx,
                ListSettingsOption::with_prefix(prefix)
                    .cursor(cursor.clone())
                    .limit(200),
            );
            if !page.success {
                return Err(page.err_msg);
            }
            for item in page.items {
                if let Ok(value) = serde_json::from_str::<T>(&item.value) {
                    if let Some(id) = id_fn(&value) {
                        if !id.is_empty() && item.key == format!("{}{}", prefix, id) {
                            result.push(RowRecord {
                                value,
                                raw: item.value,
                            });
                        }
                    }
                }
            }
            if page.next_cursor.is_empty() {
                break;
            }
            cursor = page.next_cursor;
        }
        Ok(result)
    }

    pub fn notes(&mut self, ctx: &Context, api: &WoxApi, fresh: bool) -> Result<Vec<Entry>, String> {
        if !fresh {
            if let Some(cached) = &self.notes_cache {
                return Ok(cached.clone());
            }
        }
        let epoch = self.notes_epoch;
        let records = self.rows::<Note, _>(ctx, api, "note:", |n| Some(n.id.clone()))?;
        let mut entries: Vec<Entry> = records
            .into_iter()
            .filter(|r| r.value.deleted_at.unwrap_or(0) == 0)
            .map(|r| Entry {
                note: r.value,
                raw: Some(r.raw),
            })
            .collect();
        entries.sort_by(|a, b| {
            let ap = a.note.pinned_at.unwrap_or(0);
            let bp = b.note.pinned_at.unwrap_or(0);
            bp.cmp(&ap).then_with(|| b.note.updated_at.cmp(&a.note.updated_at))
        });
        if self.notes_epoch == epoch {
            self.notes_cache = Some(entries.clone());
        }
        Ok(entries)
    }

    pub fn get(&self, ctx: &Context, api: &WoxApi, id: &str) -> Option<Entry> {
        if id.is_empty() {
            return None;
        }
        let raw = api.get_setting(ctx, &format!("note:{}", id));
        if raw.is_empty() {
            return None;
        }
        let note: Note = serde_json::from_str(&raw).ok()?;
        if note.id == id && note.deleted_at.unwrap_or(0) == 0 {
            Some(Entry {
                note,
                raw: Some(raw),
            })
        } else {
            None
        }
    }

    pub fn apply(&mut self, ctx: &Context, api: &WoxApi, edits: Vec<SetSettingEdit>) -> Result<(), String> {
        let keys: Vec<String> = edits.iter().map(|e| e.key.clone()).collect();
        let res = api.set_settings(ctx, SetSettingsOption::new(edits));
        if !res.success {
            return Err(res.err_msg);
        }
        for k in keys {
            self.invalidate(Some(&k));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        entry: &mut Entry,
        document: Document,
        conflict_label: &str,
        closing: bool,
        open_documents: &[Document],
    ) -> Result<(), String> {
        let empty_set = HashSet::new();
        self.save_with_protected(
            ctx,
            api,
            entry,
            document,
            conflict_label,
            closing,
            open_documents,
            &empty_set,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_with_protected(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        entry: &mut Entry,
        document: Document,
        conflict_label: &str,
        closing: bool,
        open_documents: &[Document],
        protected_attachments: &HashSet<String>,
    ) -> Result<(), String> {
        if empty(&document) {
            if closing && entry.raw.is_some() {
                self.remove_with_protected(ctx, api, entry, open_documents, protected_attachments)?;
            }
            return Ok(());
        }
        if entry.raw.is_some() && document == entry.note.document {
            return Ok(());
        }

        let previous = entry.note.document.clone();
        let mut note = entry.note.clone();
        note.document = document.clone();
        note.revision = new_uuid();
        note.updated_at = now_ms();
        let mut raw = serde_json::to_string(&note).map_err(|e| e.to_string())?;

        let mut edit = SetSettingEdit::upsert(format!("note:{}", note.id), raw.clone());
        if let Some(prev_raw) = &entry.raw {
            edit = edit.expected_value(prev_raw.clone());
        } else {
            edit = edit.expect_missing(true);
        }
        let res = api.set_settings(ctx, SetSettingsOption::new(vec![edit]));
        if !res.success {
            if res.conflict_key.is_empty() {
                return Err(res.err_msg);
            }
            if let Some(latest) = self.get(ctx, api, &note.id) {
                if entry.raw.is_some() && latest.note.document == entry.note.document {
                    note = latest.note.clone();
                    note.document = document.clone();
                    note.revision = new_uuid();
                    note.updated_at = now_ms();
                    raw = serde_json::to_string(&note).map_err(|e| e.to_string())?;
                    let retry_edit = SetSettingEdit::upsert(format!("note:{}", note.id), raw.clone())
                        .expected_value(latest.raw.unwrap_or_default());
                    let retry = api.set_settings(ctx, SetSettingsOption::new(vec![retry_edit]));
                    if retry.success {
                        self.invalidate(Some(&format!("note:{}", note.id)));
                        entry.note = note;
                        entry.raw = Some(raw);
                        let candidate_ids = collect_attachment_ids(&previous);
                        self.clean_attachments_from_ids(
                            ctx,
                            api,
                            &candidate_ids,
                            Some(&document),
                            open_documents,
                            protected_attachments,
                        );
                        return Ok(());
                    }
                    if retry.conflict_key.is_empty() {
                        return Err(retry.err_msg);
                    }
                }
            }

            // Preserve conflicting edit as a separate draft note.
            let original_id = note.id.clone();
            let mut copy = draft(Some(document.clone())).note;
            let mut blocks = document.blocks.clone();
            if let Some(heading) = blocks
                .iter_mut()
                .find(|b| b.text.as_deref().is_some_and(|t| !t.trim().is_empty()))
            {
                let cur = heading.text.take().unwrap_or_default();
                heading.text = Some(format!("{} ({})", cur, conflict_label));
            } else {
                blocks.insert(0, make_text_block("heading1", conflict_label));
            }
            copy.revision = new_uuid();
            copy.document = Document {
                version: document.version,
                blocks,
            };
            note = copy;
            raw = serde_json::to_string(&note).map_err(|e| e.to_string())?;
            let mut edits = vec![
                SetSettingEdit::upsert(format!("note:{}", note.id), raw.clone()).expect_missing(true),
            ];
            let loc = api.get_setting(ctx, &format!("placement:{}", original_id));
            if !loc.is_empty() {
                if let Ok(mut p) = serde_json::from_str::<Placement>(&loc) {
                    p.note_id = note.id.clone();
                    if let Ok(p_raw) = serde_json::to_string(&p) {
                        edits.push(
                            SetSettingEdit::upsert(format!("placement:{}", note.id), p_raw)
                                .expect_missing(true),
                        );
                    }
                }
            }
            self.apply(ctx, api, edits)?;
        }

        self.invalidate(Some(&format!("note:{}", note.id)));
        entry.note = note;
        entry.raw = Some(raw);
        let candidate_ids = collect_attachment_ids(&previous);
        self.clean_attachments_from_ids(
            ctx,
            api,
            &candidate_ids,
            Some(&document),
            open_documents,
            protected_attachments,
        );
        Ok(())
    }

    pub fn remove(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        entry: &mut Entry,
        open_documents: &[Document],
    ) -> Result<(), String> {
        let empty_set = HashSet::new();
        self.remove_with_protected(ctx, api, entry, open_documents, &empty_set)
    }

    pub fn remove_with_protected(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        entry: &mut Entry,
        open_documents: &[Document],
        protected_attachments: &HashSet<String>,
    ) -> Result<(), String> {
        let Some(raw) = entry.raw.clone() else {
            return Ok(());
        };
        let edits = vec![
            SetSettingEdit::delete(format!("note:{}", entry.note.id)).expected_value(raw),
            SetSettingEdit::delete(format!("placement:{}", entry.note.id)),
        ];
        self.apply(ctx, api, edits)?;
        entry.raw = None;
        let candidate_ids = collect_attachment_ids(&entry.note.document);
        self.clean_attachments_from_ids(
            ctx,
            api,
            &candidate_ids,
            None,
            open_documents,
            protected_attachments,
        );
        Ok(())
    }

    pub fn favorite(&mut self, ctx: &Context, api: &WoxApi, id: &str) -> Result<(), String> {
        let Some(entry) = self.get(ctx, api, id) else {
            return Ok(());
        };
        let mut note = entry.note;
        note.revision = new_uuid();
        note.updated_at = now_ms();
        note.pinned_at = if note.pinned_at.unwrap_or(0) > 0 {
            None
        } else {
            Some(now_ms())
        };
        let val = serde_json::to_string(&note).map_err(|e| e.to_string())?;
        let edit = SetSettingEdit::upsert(format!("note:{}", id), val)
            .expected_value(entry.raw.unwrap_or_default());
        self.apply(ctx, api, vec![edit])
    }

    pub fn tree(&mut self, ctx: &Context, api: &WoxApi, fresh: bool) -> Result<TreeState, String> {
        if !fresh {
            if let Some(cached) = &self.tree_cache {
                return Ok(cached.clone());
            }
        }
        let epoch = self.tree_epoch;
        let groups_rows = self.rows::<Group, _>(ctx, api, "group:", |g| Some(g.id.clone()))?;
        let placements_rows =
            self.rows::<Placement, _>(ctx, api, "placement:", |p| Some(p.note_id.clone()))?;
        let state = TreeState {
            groups: groups_rows
                .into_iter()
                .map(|r| (r.value.id.clone(), r.value))
                .collect(),
            placements: placements_rows
                .into_iter()
                .map(|r| (r.value.note_id.clone(), r.value))
                .collect(),
        };
        if self.tree_epoch == epoch {
            self.tree_cache = Some(state.clone());
        }
        Ok(state)
    }

    pub fn update_group(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        id: &str,
        name: Option<String>,
        parent_id: Option<String>,
        deleted: Option<bool>,
    ) -> Result<(), String> {
        let key = format!("group:{}", id);
        let raw = api.get_setting(ctx, &key);
        if raw.is_empty() {
            return Err("Group no longer exists".to_string());
        }
        let mut group: Group = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        if let Some(n) = name {
            group.name = n;
        }
        if let Some(p) = &parent_id {
            group.parent_id = p.clone();
        }
        if let Some(d) = deleted {
            group.deleted = Some(d);
        }
        let updated_raw = serde_json::to_string(&group).map_err(|e| e.to_string())?;
        let mut edits = vec![SetSettingEdit::upsert(key, updated_raw).expected_value(raw)];

        if let Some(target_parent) = parent_id.filter(|p| !p.is_empty()) {
            let rows = self.rows::<Group, _>(ctx, api, "group:", |g| Some(g.id.clone()))?;
            let groups: HashMap<String, RowRecord<Group>> = rows
                .into_iter()
                .map(|r| (r.value.id.clone(), r))
                .collect();
            let mut seen = HashSet::new();
            seen.insert(id.to_string());
            let mut parent = target_parent;
            while !parent.is_empty() {
                if seen.contains(&parent) {
                    return Err("Cannot move a group into its descendant".to_string());
                }
                let Some(row) = groups.get(&parent) else {
                    return Err("Destination group no longer exists".to_string());
                };
                if row.value.deleted.unwrap_or(false) {
                    return Err("Destination group no longer exists".to_string());
                }
                seen.insert(parent.clone());
                edits.push(
                    SetSettingEdit::upsert(format!("group:{}", parent), row.raw.clone())
                        .expected_value(row.raw.clone()),
                );
                parent = row.value.parent_id.clone();
            }
        }
        self.apply(ctx, api, edits)
    }

    pub fn move_note(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        note_id: &str,
        parent_id: &str,
    ) -> Result<(), String> {
        let key = format!("placement:{}", note_id);
        let raw = api.get_setting(ctx, &key);
        let placement = Placement {
            note_id: note_id.to_string(),
            parent_id: parent_id.to_string(),
            order: now_ms(),
        };
        let val = serde_json::to_string(&placement).map_err(|e| e.to_string())?;
        let edit = if raw.is_empty() {
            SetSettingEdit::upsert(key, val).expect_missing(true)
        } else {
            SetSettingEdit::upsert(key, val).expected_value(raw)
        };
        self.apply(ctx, api, vec![edit])
    }

    pub fn create_group(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        name: &str,
        parent_id: &str,
        note_id: Option<&str>,
    ) -> Result<Option<String>, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let id = new_uuid();
        let group = Group {
            id: id.clone(),
            name: trimmed.to_string(),
            parent_id: parent_id.to_string(),
            order: now_ms(),
            deleted: None,
        };
        let group_raw = serde_json::to_string(&group).map_err(|e| e.to_string())?;
        let mut edits =
            vec![SetSettingEdit::upsert(format!("group:{}", id), group_raw).expect_missing(true)];
        if let Some(nid) = note_id {
            let key = format!("placement:{}", nid);
            let prev = api.get_setting(ctx, &key);
            let placement = Placement {
                note_id: nid.to_string(),
                parent_id: id.clone(),
                order: now_ms(),
            };
            let p_raw = serde_json::to_string(&placement).map_err(|e| e.to_string())?;
            let edit = if prev.is_empty() {
                SetSettingEdit::upsert(key, p_raw).expect_missing(true)
            } else {
                SetSettingEdit::upsert(key, p_raw).expected_value(prev)
            };
            edits.push(edit);
        }
        self.apply(ctx, api, edits)?;
        Ok(Some(id))
    }
}

pub fn group_path<'a>(mut parent: &'a str, groups: &'a HashMap<String, Group>) -> String {
    let mut path = Vec::new();
    let mut visited = HashSet::new();
    while !parent.is_empty() {
        let Some(group) = groups.get(parent) else {
            return String::new();
        };
        if !visited.insert(parent.to_string()) {
            return String::new();
        }
        if !group.deleted.unwrap_or(false) {
            path.push(group.name.as_str());
        }
        parent = group.parent_id.as_str();
    }
    path.reverse();
    path.join(" / ")
}
