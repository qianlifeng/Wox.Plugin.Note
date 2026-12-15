use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use wox_plugin::{
    Context, CopyParams, CreateWindowOption, EnsureDataFileOption, LogLevel, OpenDataFileOption,
    OpenUrlOption, SetSettingEdit, ShowToastMsgOption, SyncDataFileOption, WindowAnchor,
    WindowBounds, WindowCloseOption, WindowContent, WindowContentCommandOption,
    WindowContentUpdateOption, WindowEvent, WindowEventType, WindowHideOption, WindowOptions,
    WindowPresentation, WindowSaveFileOption, WindowSetOptionsOption, WindowShowOption, WoxApi,
};

use crate::document::{empty, export_text, html, markdown, title, Document};
use crate::organization::{drop_row, DropPosition};
use crate::sidebar::sidebar_rows;
use crate::storage::{collect_attachment_ids, draft, group_path, note_link, Entry, Store};
use crate::util::path_to_file_url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Md,
    Html,
    Txt,
}

impl ExportFormat {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Md => "md",
            Self::Html => "html",
            Self::Txt => "txt",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "md" => Some(Self::Md),
            "html" => Some(Self::Html),
            "txt" => Some(Self::Txt),
            _ => None,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAction {
    None,
    Browse,
    Move,
    Export,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Panel {
    None,
    Browse,
    Move,
}

impl Panel {
    fn is_some(self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeleteKind {
    Note,
    Group,
}

#[derive(Debug, Clone)]
struct DeletionPrompt {
    kind: DeleteKind,
    id: String,
    name: String,
    token: u64,
}

#[derive(Debug, Clone)]
struct TreeRowMeta {
    key: String,
    parent: String,
    expanded: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ClosedEditorSnapshot {
    key: String,
    document: Document,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ClosedEventData {
    bounds: Option<WindowBounds>,
    restore_bounds: Option<WindowBounds>,
    editors: Option<Vec<ClosedEditorSnapshot>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WoxViewEventData {
    handler: String,
    #[serde(default)]
    args: Vec<Value>,
    key: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct Node {
    #[serde(rename = "type")]
    node_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    props: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    children: Option<Vec<Node>>,
}

fn handler_ref(name: &str) -> Value {
    json!({ "$handler": name })
}

fn btn_node(label: &str, id: &str) -> Node {
    Node {
        node_type: "button",
        key: Some(id.to_string()),
        props: Some(json!({
            "label": label,
            "variant": "text",
            "onPress": handler_ref(id),
        })),
        children: None,
    }
}

fn field_node(id: &str, placeholder: &str, on_submit: &str, value: &str) -> Node {
    Node {
        node_type: "text-field",
        key: Some(id.to_string()),
        props: Some(json!({
            "value": value,
            "placeholder": placeholder,
            "onChange": handler_ref(id),
            "onSubmit": handler_ref(on_submit),
        })),
        children: None,
    }
}

fn menu_action(label: &str, id: &str, icon: &str, icon_color: Option<&str>) -> Value {
    let mut obj = json!({
        "label": label,
        "icon": icon,
        "onPress": handler_ref(id),
    });
    if let Some(c) = icon_color {
        obj["iconColor"] = json!(c);
    }
    obj
}

fn icon_button(label: &str, icon: &str, key: &str, size: u32) -> Node {
    Node {
        node_type: "icon-button",
        key: Some(key.to_string()),
        props: Some(json!({
            "label": label,
            "tooltip": label,
            "icon": icon,
            "iconColorMode": "tint",
            "onPress": handler_ref(key),
            "style": {
                "width": size,
                "height": size,
                "color": "$textSecondary",
            },
        })),
        children: None,
    }
}

fn glyph_node(icon: &str, size: u32) -> Node {
    Node {
        node_type: "image",
        key: None,
        props: Some(json!({
            "icon": icon,
            "iconColorMode": "tint",
            "style": {
                "width": size,
                "height": size,
                "color": "$textSecondary",
            },
        })),
        children: None,
    }
}

fn text_node(value: &str) -> Node {
    Node {
        node_type: "text",
        key: None,
        props: Some(json!({
            "text": value,
            "style": {
                "fontSize": 13,
                "maxLines": 1,
            },
        })),
        children: None,
    }
}

pub struct NoteWindows {
    open_windows: HashMap<String, NoteWindow>,
    platform: String,
}

impl NoteWindows {
    pub fn new(platform: String) -> Self {
        Self {
            open_windows: HashMap::new(),
            platform,
        }
    }

    pub fn open_documents(&self) -> Vec<Document> {
        self.open_windows
            .values()
            .flat_map(|w| w.unsaved_documents())
            .collect()
    }

    pub fn protected_attachment_ids(&self) -> HashSet<String> {
        self.open_windows
            .values()
            .filter(|w| !w.deleted)
            .flat_map(|w| w.session_attachments.iter().cloned())
            .collect()
    }

    pub fn find_note_id_by_window_id(&self, window_id: &str) -> Option<String> {
        self.open_windows
            .iter()
            .find(|(_, w)| w.window_id == window_id)
            .map(|(k, _)| k.clone())
    }

    pub fn toggle(&mut self, ctx: &Context, api: &WoxApi) -> Result<bool, String> {
        if self.open_windows.is_empty() {
            return Ok(false);
        }
        let any_visible = self.open_windows.values().any(|w| w.visible);
        if any_visible {
            for w in self.open_windows.values_mut() {
                if w.visible {
                    w.hide(ctx, api)?;
                }
            }
        } else {
            let active_id = api.get_setting(ctx, "currentNoteId");
            let keys: Vec<String> = self.open_windows.keys().cloned().collect();
            for k in &keys {
                if k != &active_id {
                    if let Some(w) = self.open_windows.get_mut(k) {
                        w.show_simple(ctx, api)?;
                    }
                }
            }
            if let Some(w) = self.open_windows.get_mut(&active_id) {
                w.show_simple(ctx, api)?;
            }
        }
        Ok(true)
    }

    pub fn focus_existing(&mut self, ctx: &Context, api: &WoxApi, id: &str) -> Result<bool, String> {
        let Some(w) = self.open_windows.get_mut(id) else {
            return Ok(false);
        };
        w.show_simple(ctx, api)?;
        Ok(true)
    }

    pub fn open(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        entry: Entry,
        action: OpenAction,
        format: ExportFormat,
        on_event_factory: &dyn Fn(String) -> wox_plugin::callback::WindowEventHandler,
    ) -> Result<(), String> {
        let id = entry.note.id.clone();
        if let Some(mut win) = self.open_windows.remove(&id) {
            let res = win.show_with_action(ctx, api, store, &self.platform, action, format, self);
            let final_id = win.entry.note.id.clone();
            if !win.closed {
                self.open_windows.insert(final_id, win);
            }
            return res;
        }

        let mut win = NoteWindow::new(entry, None);
        win.create(
            ctx,
            api,
            store,
            &self.platform,
            action,
            format,
            self,
            on_event_factory(id.clone()),
        )?;
        if !win.closed {
            self.open_windows.insert(win.entry.note.id.clone(), win);
        }
        Ok(())
    }

    pub fn settings_changed(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        key: &str,
    ) -> Result<(), String> {
        if !(key.starts_with("note:")
            || key.starts_with("group:")
            || key.starts_with("placement:")
            || key.starts_with("__wox_blob_file:"))
        {
            return Ok(());
        }
        let ids: Vec<String> = self.open_windows.keys().cloned().collect();
        for id in ids {
            let Some(mut win) = self.open_windows.remove(&id) else {
                continue;
            };
            let err_prefix = win.label("note_save_error").to_string();
            let res = win.settings_changed(ctx, api, store, &self.platform, key, self);
            if !win.closed && !win.deleted {
                self.open_windows.insert(win.entry.note.id.clone(), win);
            }
            if let Err(err) = res {
                let msg = format!("{}: {}", err_prefix, err);
                api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
            }
        }
        Ok(())
    }

    pub fn handle_window_event(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        window_id: &str,
        event: WindowEvent,
        on_event_factory: &dyn Fn(String) -> wox_plugin::callback::WindowEventHandler,
    ) {
        let Some(note_id) = self.find_note_id_by_window_id(window_id) else {
            return;
        };
        let Some(mut win) = self.open_windows.remove(&note_id) else {
            return;
        };
        let err_prefix = win.label("note_save_error").to_string();
        let platform = self.platform.clone();
        let res = win.handle_event(
            ctx,
            api,
            store,
            &platform,
            event,
            self,
            on_event_factory,
        );
        if !win.closed && !win.deleted {
            self.open_windows.insert(win.entry.note.id.clone(), win);
        }
        if let Err(err) = res {
            let msg = format!("{}: {}", err_prefix, err);
            api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
        }
    }
}

struct NoteWindow {
    window_id: String,
    entry: Entry,
    recovery: Option<Document>,
    panel: Panel,
    sequence: u64,
    minimum_width: f64,
    pinned: bool,
    search: String,
    parent: String,
    group_name: String,
    shown: usize,
    editing_group: String,
    moving_group: String,
    expanded: HashMap<String, bool>,
    pending: Option<Document>,
    editor_key: String,
    mounted_editor_key: String,
    visible: bool,
    closed: bool,
    deleted: bool,
    remote_delete: bool,
    deletion: Option<DeletionPrompt>,
    deletion_sequence: u64,
    search_index: usize,
    search_ids: Vec<String>,
    tree_rows: Vec<TreeRowMeta>,
    sidebar_offset: f64,
    search_navigating: bool,
    auto_frame: Option<(f64, f64)>,
    zoom: f64,
    previous_editor: Option<(String, Entry)>,
    revision: u64,
    sidebar_open: bool,
    format_visible: bool,
    source_mode: bool,
    creating_group: bool,
    selected_group: String,
    draft_parent: String,
    session_attachments: HashSet<String>,
    labels: HashMap<String, String>,
}

impl NoteWindow {
    fn new(entry: Entry, recovery: Option<Document>) -> Self {
        let editor_key = entry.note.id.clone();
        let session_attachments = collect_attachment_ids(&entry.note.document);
        Self {
            window_id: String::new(),
            entry,
            recovery,
            panel: Panel::None,
            sequence: 0,
            minimum_width: 0.0,
            pinned: true,
            search: String::new(),
            parent: String::new(),
            group_name: String::new(),
            shown: 80,
            editing_group: String::new(),
            moving_group: String::new(),
            expanded: HashMap::new(),
            pending: None,
            editor_key,
            mounted_editor_key: String::new(),
            visible: false,
            closed: false,
            deleted: false,
            remote_delete: false,
            deletion: None,
            deletion_sequence: 0,
            search_index: 0,
            search_ids: Vec::new(),
            tree_rows: Vec::new(),
            sidebar_offset: 0.0,
            search_navigating: false,
            auto_frame: None,
            zoom: 1.0,
            previous_editor: None,
            revision: 0,
            sidebar_open: true,
            format_visible: true,
            source_mode: false,
            creating_group: false,
            selected_group: String::new(),
            draft_parent: String::new(),
            session_attachments,
            labels: HashMap::new(),
        }
    }

    fn record_session_attachments(&mut self, doc: &Document) {
        self.session_attachments.extend(collect_attachment_ids(doc));
    }

    fn unsaved_documents(&self) -> Vec<Document> {
        if self.deleted {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(d) = &self.pending {
            out.push(d.clone());
        }
        if let Some(d) = &self.recovery {
            out.push(d.clone());
        }
        out
    }

    fn label<'a>(&'a self, key: &'a str) -> &'a str {
        self.labels.get(key).map(|s| s.as_str()).unwrap_or(key)
    }

    fn hide(&mut self, ctx: &Context, api: &WoxApi) -> Result<(), String> {
        if !self.window_id.is_empty() {
            let res = api.window_hide(ctx, &self.window_id, WindowHideOption {});
            if !res.success {
                return Err(res.err_msg);
            }
        }
        self.visible = false;
        Ok(())
    }

    fn show_simple(&mut self, ctx: &Context, api: &WoxApi) -> Result<(), String> {
        if !self.window_id.is_empty() {
            let res = api.window_show(ctx, &self.window_id, WindowShowOption { activate: true });
            if !res.success {
                return Err(res.err_msg);
            }
        }
        self.visible = true;
        Ok(())
    }

    fn pref(&self, ctx: &Context, api: &WoxApi, key: &str, current: &str) -> String {
        let id = &self.entry.note.id;
        let v = api.get_setting(ctx, &format!("{}:{}", key, id));
        if !v.is_empty() {
            v
        } else if id == current {
            api.get_setting(ctx, key)
        } else {
            String::new()
        }
    }

    fn request_deletion(&mut self, kind: DeleteKind, id: String, name: String) {
        self.deletion_sequence += 1;
        self.deletion = Some(DeletionPrompt {
            kind,
            id,
            name,
            token: self.deletion_sequence,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn create(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        platform: &str,
        action: OpenAction,
        format: ExportFormat,
        owner: &NoteWindows,
        on_event: wox_plugin::callback::WindowEventHandler,
    ) -> Result<(), String> {
        self.panel = match action {
            OpenAction::Browse => Panel::Browse,
            OpenAction::Move => Panel::Move,
            _ => Panel::None,
        };
        if action == OpenAction::Delete {
            self.request_deletion(
                DeleteKind::Note,
                self.entry.note.id.clone(),
                title(&self.entry.note.document),
            );
        }

        let keys = [
            "plugin_notes_plugin_name",
            "plugin_notes_action_new",
            "plugin_notes_command_search",
            "note_search_hint",
            "plugin_notes_group_favorites",
            "note_all",
            "note_toggle_toolbar",
            "note_view_markdown",
            "note_view_rich",
            "plugin_notes_action_copy_link",
            "note_toggle_groups",
            "note_menu",
            "plugin_notes_action_delete",
            "plugin_notes_action_export_markdown",
            "plugin_notes_action_export_text",
            "plugin_notes_action_export_html",
            "note_move",
            "note_more",
            "note_group_rename",
            "note_group_remove",
            "note_group_move",
            "note_browse",
            "note_new_group",
            "note_root",
            "note_topmost",
            "note_unpin",
            "note_export",
            "note_conflict",
            "plugin_notes_action_add_favorite",
            "plugin_notes_action_remove_favorite",
            "note_confirm_delete",
            "note_delete_group_title",
            "note_delete_note_title",
            "note_untitled",
            "note_cancel",
            "note_confirm_delete_group",
            "note_close",
            "note_save_error",
            "note_attachment_missing",
            "note_attachment_open_error",
        ];
        for k in keys {
            self.labels.insert(k.to_string(), api.get_translation(ctx, k));
        }

        let current = api.get_setting(ctx, "currentNoteId");
        self.sidebar_offset = api
            .get_setting(ctx, "sidebar.scroll")
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        self.sidebar_open = api.get_setting(ctx, "sidebar.open") != "0";
        if self.panel == Panel::None && self.sidebar_open {
            self.panel = Panel::Browse;
        }
        let exp_raw = api.get_setting(ctx, "sidebar.expanded");
        if !exp_raw.is_empty() {
            if let Ok(map) = serde_json::from_str::<HashMap<String, bool>>(&exp_raw) {
                self.expanded = map;
            } else if let Ok(arr) = serde_json::from_str::<Vec<String>>(&exp_raw) {
                self.expanded = arr.into_iter().map(|id| (id, true)).collect();
            }
        }
        let placement_raw = api.get_setting(ctx, &format!("placement:{}", self.entry.note.id));
        if !placement_raw.is_empty() {
            if let Ok(v) = serde_json::from_str::<Value>(&placement_raw) {
                self.parent = v
                    .get("parentId")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_string();
            }
        }
        self.zoom = parse_zoom(&self.pref(ctx, api, "zoom", &current));
        self.pinned = self.pref(ctx, api, "windowPinned", &current) != "0";

        let bounds_raw = self.pref(ctx, api, "windowBounds", &current);
        let parsed_bounds: Option<WindowBounds> = if bounds_raw.is_empty() {
            None
        } else {
            serde_json::from_str(&bounds_raw).ok()
        };
        let valid_bounds = parsed_bounds.filter(|b| {
            b.x.is_finite()
                && b.y.is_finite()
                && b.width.is_finite()
                && b.height.is_finite()
                && b.width > 0.0
                && b.width <= 16384.0
                && b.height > 0.0
                && b.height <= 16384.0
        });

        let minimum_width = if self.panel.is_some() { 716.0 } else { 460.0 };
        self.minimum_width = minimum_width;
        let maximized = self.pref(ctx, api, "windowMaximized", &current) == "1";
        let initial_height = valid_bounds
            .as_ref()
            .map(|b| b.height)
            .unwrap_or_else(|| document_height(&self.entry.note.document));
        if valid_bounds.is_none() && !maximized {
            self.auto_frame = Some((minimum_width, initial_height));
        }

        let initial_width = valid_bounds
            .as_ref()
            .map(|b| b.width)
            .unwrap_or(minimum_width)
            .min(1800.0)
            .max(minimum_width);
        let doc_title = title(&self.entry.note.document);
        let win_title = if doc_title.is_empty() {
            self.label("plugin_notes_plugin_name").to_string()
        } else {
            doc_title
        };

        let content_json = self.build_content(ctx, api, store, platform, true)?;
        let key = self.editor_key.clone();
        let created = api.create_window(
            ctx,
            CreateWindowOption {
                content: WindowContent::wox_view(content_json),
                window: WindowOptions {
                    maximized,
                    bounds: valid_bounds,
                    title: win_title,
                    min_width: Some(minimum_width),
                    min_height: Some(240.0),
                    width: Some(initial_width),
                    height: Some(initial_height),
                    topmost: Some(self.pinned),
                    presentation: Some(WindowPresentation::Window),
                    anchor: Some(WindowAnchor::Center),
                    offset_y: Some(0.0),
                    movable: Some(true),
                    focusable: Some(true),
                    resizable: Some(true),
                    closable: Some(true),
                    ..Default::default()
                },
            },
            on_event,
        );
        if !created.success || created.window_id.is_empty() {
            return Err(if created.err_msg.is_empty() {
                "Cannot create note window".to_string()
            } else {
                created.err_msg
            });
        }
        self.mounted_editor_key = key;
        self.window_id = created.window_id;

        let shown = api.window_show(ctx, &self.window_id, WindowShowOption { activate: true });
        if !shown.success {
            let _ = api.window_close(ctx, &self.window_id, WindowCloseOption {});
            return Err(shown.err_msg);
        }
        self.visible = true;
        store.apply(
            ctx,
            api,
            vec![SetSettingEdit::upsert("currentNoteId", &self.entry.note.id).is_local(true)],
        )?;
        if action == OpenAction::Export {
            self.export_file(ctx, api, store, format, owner)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn show_with_action(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        platform: &str,
        action: OpenAction,
        format: ExportFormat,
        owner: &NoteWindows,
    ) -> Result<(), String> {
        match action {
            OpenAction::Delete => {
                self.request_deletion(
                    DeleteKind::Note,
                    self.entry.note.id.clone(),
                    title(&self.entry.note.document),
                );
                self.render(ctx, api, store, platform)?;
            }
            OpenAction::Browse => {
                self.panel = Panel::Browse;
                self.deletion = None;
                self.render(ctx, api, store, platform)?;
            }
            OpenAction::Move => {
                self.panel = Panel::Move;
                self.deletion = None;
                self.render(ctx, api, store, platform)?;
            }
            _ => {}
        }
        self.show_simple(ctx, api)?;
        if action == OpenAction::Export {
            self.export_file(ctx, api, store, format, owner)?;
        }
        Ok(())
    }

    fn build_content(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        platform: &str,
        include_document: bool,
    ) -> Result<String, String> {
        let shortcut = if platform == "darwin" { "Cmd" } else { "Ctrl" };
        let displayed = self
            .recovery
            .as_ref()
            .unwrap_or(&self.entry.note.document)
            .clone();

        let source_label = format!(
            "{} ({}+E)",
            if self.source_mode {
                self.label("note_view_rich")
            } else {
                self.label("note_view_markdown")
            },
            shortcut
        );
        let source_icon = if self.source_mode {
            "control.article"
        } else {
            "control.code"
        };

        let mut menu_node = icon_button(self.label("note_menu"), "control.menu", "menu", 32);
        if let Some(props) = menu_node.props.as_mut().and_then(|v| v.as_object_mut()) {
            props.remove("onPress");
            props.insert("menuOnPress".to_string(), json!(true));
            props.insert(
                "contextMenu".to_string(),
                json!([
                    menu_action(&source_label, "source", source_icon, None),
                    menu_action(
                        self.label("plugin_notes_action_copy_link"),
                        "copyLink",
                        "control.link",
                        None,
                    ),
                    menu_action(
                        self.label("note_move"),
                        "move",
                        "control.folder-move",
                        None,
                    ),
                    menu_action(
                        self.label("plugin_notes_action_export_markdown"),
                        "export/md",
                        "control.markdown",
                        None,
                    ),
                    menu_action(
                        self.label("plugin_notes_action_export_text"),
                        "export/txt",
                        "control.document",
                        None,
                    ),
                    menu_action(
                        self.label("plugin_notes_action_export_html"),
                        "export/html",
                        "control.code",
                        None,
                    ),
                    menu_action(
                        self.label("plugin_notes_action_delete"),
                        "delete",
                        "control.delete",
                        Some("$error"),
                    ),
                ]),
            );
        }

        let win_title = {
            let t = title(&displayed);
            if t.is_empty() {
                self.label("plugin_notes_plugin_name").to_string()
            } else {
                t
            }
        };

        let titlebar = Node {
            node_type: "window-titlebar",
            key: Some("titlebar".to_string()),
            props: Some(json!({ "title": win_title })),
            children: Some(vec![
                Node {
                    node_type: "row",
                    key: Some("leading".to_string()),
                    props: Some(json!({ "style": { "width": 36, "alignItems": "center" } })),
                    children: Some(vec![icon_button(
                        self.label("note_browse"),
                        if self.panel.is_some() {
                            "control.sidebar-open"
                        } else {
                            "control.sidebar"
                        },
                        "browse",
                        36,
                    )]),
                },
                Node {
                    node_type: "row",
                    key: Some("trailing".to_string()),
                    props: Some(json!({ "style": { "width": 134, "gap": 2, "alignItems": "center" } })),
                    children: Some(vec![
                        icon_button(
                            if self.pinned {
                                self.label("note_unpin")
                            } else {
                                self.label("note_topmost")
                            },
                            if self.pinned {
                                "control.pin-filled"
                            } else {
                                "control.pin"
                            },
                            "topmost",
                            32,
                        ),
                        icon_button(
                            self.label("note_toggle_toolbar"),
                            if self.format_visible {
                                "control.toolbar-toggle"
                            } else {
                                "control.toolbar-hidden"
                            },
                            "format",
                            32,
                        ),
                        icon_button(
                            self.label("plugin_notes_action_new"),
                            "control.add",
                            "new",
                            32,
                        ),
                        menu_node,
                    ]),
                },
            ]),
        };

        let mut body: Vec<Node> = Vec::new();
        if self.panel.is_some() {
            let tree = store.tree(ctx, api, false)?;
            let mut groups: Vec<_> = tree
                .groups
                .values()
                .filter(|g| !g.deleted.unwrap_or(false))
                .cloned()
                .collect();
            let any_expanded = groups
                .iter()
                .any(|g| self.expanded.get(&g.id).copied().unwrap_or(false));
            let mut navigation: Vec<Node> = Vec::new();
            let mut choices: Vec<Node> = Vec::new();

            if self.panel == Panel::Browse {
                navigation.push(Node {
                    node_type: "row",
                    key: Some("organize".to_string()),
                    props: Some(
                        json!({ "style": { "height": 32, "alignItems": "center", "justifyContent": "end" } }),
                    ),
                    children: Some(vec![
                        icon_button(
                            self.label("note_new_group"),
                            "control.folder-open",
                            "createGroup",
                            28,
                        ),
                        icon_button(
                            self.label("plugin_notes_action_new"),
                            "control.add",
                            "sidebarNew",
                            28,
                        ),
                        icon_button(
                            self.label("note_toggle_groups"),
                            if any_expanded {
                                "control.collapse-all"
                            } else {
                                "control.expand-all"
                            },
                            "toggleAll",
                            28,
                        ),
                    ]),
                });

                if self.creating_group || !self.editing_group.is_empty() {
                    let placeholder = if self.editing_group.is_empty() {
                        self.label("note_new_group")
                    } else {
                        self.label("note_group_rename")
                    };
                    let submit = if self.editing_group.is_empty() {
                        "createGroupSubmit"
                    } else {
                        "renameGroup"
                    };
                    navigation.push(field_node("groupName", placeholder, submit, &self.group_name));
                }

                let search_hint = self
                    .label("note_search_hint")
                    .replace("%s", &format!("{}+P", shortcut));
                let mut search_node = field_node("search", &search_hint, "searchOpen", &self.search);
                if let Some(props) = search_node.props.as_mut().and_then(|v| v.as_object_mut()) {
                    props.insert(
                        "shortcuts".to_string(),
                        json!([
                            { "key": "down", "onPress": handler_ref("searchNext") },
                            { "key": "up", "onPress": handler_ref("searchPrev") },
                            { "key": "escape", "onPress": handler_ref("searchEscape") },
                        ]),
                    );
                    props.insert(
                        "style".to_string(),
                        json!({
                            "height": 32,
                            "borderRadius": 8,
                            "borderColor": "#00000000",
                            "backgroundColor": { "light": "#0000000d", "dark": "#ffffff0f" },
                        }),
                    );
                }
                navigation.push(search_node);

                let notes = store.notes(ctx, api, false)?;
                let trimmed_search = self.search.trim().to_string();
                let scores = if trimmed_search.is_empty() {
                    None
                } else {
                    Some(store.match_notes(
                        ctx,
                        api,
                        &notes,
                        &trimmed_search,
                        Some(&|e: &Entry| {
                            let p = tree
                                .placements
                                .get(&e.note.id)
                                .map(|pl| pl.parent_id.as_str())
                                .unwrap_or("");
                            group_path(p, &tree.groups)
                        }),
                    ))
                };
                let rows = sidebar_rows(
                    &notes,
                    &tree.groups,
                    &tree.placements,
                    &self.expanded,
                    &self.search,
                    scores.as_ref(),
                );
                self.search_ids = rows
                    .iter()
                    .filter(|r| !r.group)
                    .map(|r| r.id.clone())
                    .collect();
                self.search_index = self
                    .search_index
                    .min(self.search_ids.len().saturating_sub(1));

                let pinned_set: HashSet<String> = notes
                    .iter()
                    .filter(|e| e.note.pinned_at.unwrap_or(0) > 0)
                    .map(|e| e.note.id.clone())
                    .collect();
                let fav_add = self.label("plugin_notes_action_add_favorite").to_string();
                let fav_rem = self
                    .label("plugin_notes_action_remove_favorite")
                    .to_string();
                let del_lbl = self.label("plugin_notes_action_delete").to_string();
                let note_menu = |id: &str| {
                    let is_fav = pinned_set.contains(id);
                    json!([
                        menu_action(
                            if is_fav { &fav_rem } else { &fav_add },
                            &format!("pin/{}", id),
                            if is_fav { "action.unstar" } else { "action.star" },
                            None,
                        ),
                        menu_action(
                            &del_lbl,
                            &format!("deleteNote/{}", id),
                            "control.delete",
                            Some("$error"),
                        ),
                    ])
                };
                let tree_shortcuts = json!([
                    { "key": "up", "onPress": handler_ref("tree/up") },
                    { "key": "down", "onPress": handler_ref("tree/down") },
                    { "key": "left", "onPress": handler_ref("tree/left") },
                    { "key": "right", "onPress": handler_ref("tree/right") },
                ]);

                self.tree_rows.clear();
                let favorites: Vec<&Entry> = if trimmed_search.is_empty() {
                    notes
                        .iter()
                        .filter(|e| e.note.pinned_at.unwrap_or(0) > 0)
                        .collect()
                } else {
                    Vec::new()
                };
                if !favorites.is_empty() {
                    choices.push(text_node(self.label("plugin_notes_group_favorites")));
                    for e in favorites.into_iter().take(self.shown) {
                        let lbl = title(&e.note.document);
                        let fkey = format!("favorite/{}", e.note.id);
                        self.tree_rows.push(TreeRowMeta {
                            key: fkey.clone(),
                            parent: String::new(),
                            expanded: None,
                        });
                        choices.push(Node {
                            node_type: "row",
                            key: Some(fkey),
                            props: Some(json!({
                                "label": lbl,
                                "tooltip": lbl,
                                "tooltipOnlyWhenTruncated": true,
                                "shortcuts": tree_shortcuts,
                                "contextMenu": note_menu(&e.note.id),
                                "onPress": handler_ref(&format!("open/{}", e.note.id)),
                                "style": { "height": 38, "alignItems": "center", "gap": 6 },
                            })),
                            children: Some(vec![glyph_node("control.pin", 14), text_node(&lbl)]),
                        });
                    }
                    choices.push(text_node(self.label("note_all")));
                }

                for item in rows.iter().take(self.shown) {
                    let id = format!("{}{}", if item.group { "expand/" } else { "open/" }, item.id);
                    self.tree_rows.push(TreeRowMeta {
                        key: id.clone(),
                        parent: item.parent.clone(),
                        expanded: item.group.then_some(item.expanded),
                    });
                    let selected = if self.search_navigating {
                        !item.group
                            && self.search_ids.get(self.search_index).map(|s| s.as_str())
                                == Some(item.id.as_str())
                    } else if item.group {
                        item.id == self.selected_group
                    } else {
                        self.selected_group.is_empty() && item.id == self.entry.note.id
                    };
                    let mut style = json!({
                        "height": 38,
                        "width": 224,
                        "padding": { "left": 8 + item.depth.min(7) * 14, "right": 6 },
                        "justifyContent": "center",
                        "borderRadius": 5,
                    });
                    if selected {
                        style["backgroundColor"] = json!("$selected");
                    }

                    let mut props = json!({
                        "label": item.label,
                        "onPress": handler_ref(&id),
                        "tooltip": item.label,
                        "tooltipOnlyWhenTruncated": true,
                        "shortcuts": tree_shortcuts,
                        "style": style,
                        "hoverStyle": { "backgroundColor": "$hover" },
                        "focusStyle": { "borderColor": "$focus", "borderWidth": 1 },
                    });
                    if trimmed_search.is_empty() {
                        let mut drop_target = if item.group {
                            json!({
                                "accept": [
                                    { "type": "group", "positions": ["before", "inside", "after"] },
                                    { "type": "note", "positions": ["inside"] },
                                ],
                                "onDrop": handler_ref(&format!("drop/{}", id)),
                            })
                        } else {
                            json!({
                                "accept": [{ "type": "note", "positions": ["before", "after"] }],
                                "onDrop": handler_ref(&format!("drop/{}", id)),
                            })
                        };
                        if item.group && !item.expanded {
                            drop_target["onHoverInside"] =
                                handler_ref(&format!("hover/{}", item.id));
                        }
                        props["dragType"] = json!(if item.group { "group" } else { "note" });
                        props["dropTarget"] = drop_target;
                    }
                    if item.group {
                        props["contextMenu"] = json!([
                            menu_action(
                                self.label("plugin_notes_action_new"),
                                &format!("newIn/{}", item.id),
                                "control.document-add",
                                None,
                            ),
                            menu_action(
                                self.label("note_new_group"),
                                &format!("newGroupIn/{}", item.id),
                                "control.folder-add",
                                None,
                            ),
                            menu_action(
                                self.label("note_group_rename"),
                                &format!("rename/{}", item.id),
                                "control.edit",
                                None,
                            ),
                            menu_action(
                                self.label("note_group_move"),
                                &format!("relocate/{}", item.id),
                                "control.folder-move",
                                None,
                            ),
                            menu_action(
                                self.label("note_group_remove"),
                                &format!("remove/{}", item.id),
                                "control.delete",
                                Some("$error"),
                            ),
                        ]);
                    } else {
                        props["contextMenu"] = note_menu(&item.id);
                    }

                    let mut row_children = Vec::new();
                    if item.group {
                        row_children.push(glyph_node(
                            if item.expanded {
                                "control.chevron-down"
                            } else {
                                "control.chevron-right"
                            },
                            12,
                        ));
                        row_children.push(glyph_node("control.folder-open", 16));
                    }
                    row_children.push(text_node(&item.label));
                    choices.push(Node {
                        node_type: "column",
                        key: Some(id),
                        props: Some(props),
                        children: Some(vec![Node {
                            node_type: "row",
                            key: None,
                            props: Some(json!({ "style": { "gap": 6, "alignItems": "center" } })),
                            children: Some(row_children),
                        }]),
                    });
                }
                if rows.len() > self.shown {
                    choices.push(btn_node(self.label("note_more"), "more"));
                }
            } else {
                navigation.push(icon_button(
                    self.label("note_close"),
                    "control.chevron-right",
                    "dismiss",
                    28,
                ));
                navigation.push(field_node(
                    "groupName",
                    self.label("note_new_group"),
                    "newGroup",
                    &self.group_name,
                ));
                choices.push(btn_node(self.label("note_root"), "group/root"));
                groups.retain(|g| g.id != self.moving_group);
                groups.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
                let total_groups = groups.len();
                for g in groups.into_iter().take(self.shown) {
                    let gp = group_path(&g.id, &tree.groups);
                    let lbl = if gp.is_empty() { g.name } else { gp };
                    choices.push(btn_node(&lbl, &format!("group/{}", g.id)));
                }
                if total_groups > self.shown {
                    choices.push(btn_node(self.label("note_more"), "more"));
                }
            }

            let scroll_key = if self.panel == Panel::Browse && self.search.trim().is_empty() {
                "tree-scroll"
            } else {
                "filtered-scroll"
            };
            let mut scroll_props = json!({ "style": { "flex": 1 } });
            if scroll_key == "tree-scroll" {
                scroll_props["initialOffset"] = json!(self.sidebar_offset);
                scroll_props["onOffsetChange"] = handler_ref("treeOffset");
                scroll_props["dragAutoScroll"] = json!(true);
                scroll_props["dropTarget"] = json!({
                    "accept": [{ "type": "note" }, { "type": "group" }],
                    "onDrop": handler_ref("drop/root"),
                });
            }
            navigation.push(Node {
                node_type: "scroll",
                key: Some(scroll_key.to_string()),
                props: Some(scroll_props),
                children: Some(vec![Node {
                    node_type: "column",
                    key: None,
                    props: Some(json!({ "style": { "alignItems": "stretch" } })),
                    children: Some(choices),
                }]),
            });

            body.push(Node {
                node_type: "column",
                key: Some("sidebar".to_string()),
                props: Some(json!({
                    "style": {
                        "width": 240,
                        "margin": 8,
                        "padding": 8,
                        "gap": 8,
                        "alignItems": "stretch",
                        "borderRadius": 12,
                        "borderWidth": 1,
                        "backgroundColor": { "light": "#00000006", "dark": "#ffffff08" },
                        "borderColor": { "light": "#00000018", "dark": "#ffffff14" },
                    },
                })),
                children: Some(navigation),
            });
        }

        let mut editor_props = json!({
            "zoom": self.zoom,
            "onZoomChange": handler_ref("zoom"),
            "attachmentDirectory": "attachments",
            "autofocus": true,
            "label": self.label("plugin_notes_plugin_name"),
            "contentPadding": { "left": 40, "right": 40, "top": 12, "bottom": 24 },
            "edgeFade": 24,
            "toolbarAlign": "end",
            "showSourceToggle": false,
            "showCharacterCount": true,
            "showToolbar": self.format_visible,
            "sourceMode": self.source_mode,
            "changeDebounce": 200,
            "onChange": handler_ref("edit"),
            "onLinkPress": handler_ref("link"),
            "onAttachmentAdd": handler_ref("attachmentAdd"),
            "onAttachmentMissing": handler_ref("attachmentMissing"),
            "onAttachmentPress": handler_ref("attachmentPress"),
            "style": { "flex": 1 },
        });
        if include_document {
            editor_props["document"] = serde_json::to_value(&displayed).map_err(|e| e.to_string())?;
        }
        body.push(Node {
            node_type: "markdown-editor",
            key: Some(self.editor_key.clone()),
            props: Some(editor_props),
            children: None,
        });

        let mut shortcuts = vec![
            json!({ "key": "mod+shift+p", "onPress": handler_ref("topmost") }),
            json!({ "key": "mod+p", "onPress": handler_ref("findNote") }),
            json!({ "key": "mod+b", "onPress": handler_ref("browse") }),
            json!({ "key": "mod+e", "onPress": handler_ref("source") }),
            json!({ "key": "mod+n", "onPress": handler_ref("new") }),
        ];
        for i in 0..9 {
            shortcuts.push(json!({
                "key": format!("mod+{}", i + 1),
                "onPress": handler_ref(&format!("favoriteIndex/{}", i)),
            }));
        }

        let mut layers = vec![Node {
            node_type: "column",
            key: Some("page".to_string()),
            props: Some(json!({
                "style": { "left": 0, "top": 0, "right": 0, "bottom": 0, "alignItems": "stretch" }
            })),
            children: Some(vec![
                titlebar,
                Node {
                    node_type: "row",
                    key: Some("workspace".to_string()),
                    props: Some(json!({ "style": { "flex": 1, "alignItems": "stretch" } })),
                    children: Some(body),
                },
            ]),
        }];

        if let Some(prompt) = &self.deletion {
            let tpl = match prompt.kind {
                DeleteKind::Group => self.label("note_delete_group_title"),
                DeleteKind::Note => self.label("note_delete_note_title"),
            };
            let display_name = if prompt.name.is_empty() {
                self.label("note_untitled")
            } else {
                prompt.name.as_str()
            };
            let message = match prompt.kind {
                DeleteKind::Group => self.label("note_confirm_delete_group"),
                DeleteKind::Note => self.label("note_confirm_delete"),
            };
            let confirm_lbl = match prompt.kind {
                DeleteKind::Group => self.label("note_group_remove"),
                DeleteKind::Note => self.label("plugin_notes_action_delete"),
            };
            layers.push(Node {
                node_type: "confirm-dialog",
                key: Some(format!("deletion-{}", prompt.token)),
                props: Some(json!({
                    "title": tpl.replace("%s", display_name),
                    "message": message,
                    "cancelLabel": self.label("note_cancel"),
                    "confirmLabel": confirm_lbl,
                    "destructive": true,
                    "onCancel": handler_ref(&format!("cancelDelete/{}", prompt.token)),
                    "onConfirm": handler_ref(&format!("confirmDelete/{}", prompt.token)),
                })),
                children: None,
            });
        }

        serde_json::to_string(&json!({
            "version": 1,
            "root": {
                "type": "stack",
                "props": { "shortcuts": shortcuts },
                "children": layers,
            }
        }))
        .map_err(|e| e.to_string())
    }

    fn render(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        platform: &str,
    ) -> Result<(), String> {
        if self.window_id.is_empty() {
            return Ok(());
        }
        self.sequence += 1;
        let sequence = self.sequence;
        let key = self.editor_key.clone();
        let data = self.build_content(ctx, api, store, platform, key != self.mounted_editor_key)?;
        let minimum = if self.panel.is_some() { 716.0 } else { 460.0 };
        if (minimum - self.minimum_width).abs() > f64::EPSILON {
            let sized = api.window_set_options(
                ctx,
                &self.window_id,
                WindowSetOptionsOption {
                    min_width: Some(minimum),
                    min_height: Some(240.0),
                    ..Default::default()
                },
            );
            if !sized.success {
                return Err(sized.err_msg);
            }
            self.minimum_width = minimum;
        }
        let res = api.window_content_update(
            ctx,
            &self.window_id,
            WindowContentUpdateOption {
                data,
                sequence,
                ..Default::default()
            },
        );
        if !res.success {
            return Err(res.err_msg);
        }
        self.mounted_editor_key = key;
        Ok(())
    }

    fn save(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        platform: &str,
        document: Document,
        closing: bool,
        owner: &NoteWindows,
    ) -> Result<(), String> {
        let first_save = self.entry.raw.is_none();
        let old_title = title(&self.entry.note.document);
        let old_id = self.entry.note.id.clone();
        let conflict_label = self.label("note_conflict").to_string();
        self.session_attachments
            .extend(collect_attachment_ids(&self.entry.note.document));
        self.record_session_attachments(&document);
        let open_docs = owner.open_documents();
        let mut protected = owner.protected_attachment_ids();
        if !closing {
            protected.extend(self.session_attachments.iter().cloned());
        }
        store.save_with_protected(
            ctx,
            api,
            &mut self.entry,
            document.clone(),
            &conflict_label,
            closing,
            &open_docs,
            &protected,
        )?;
        self.recovery = None;

        if let Some((exp_w, exp_h)) = self.auto_frame {
            if !closing && !self.window_id.is_empty() {
                let frame = api.window_get_bounds(ctx, &self.window_id);
                if frame.success {
                    if let Some(current) = frame.bounds {
                        if frame.restore_bounds.is_some()
                            || (current.width - exp_w).abs() > 1.0
                            || (current.height - exp_h).abs() > 1.0
                        {
                            self.auto_frame = None;
                        } else {
                            let height = document_height(&document);
                            if (current.height - height).abs() > 1.0 {
                                let resized = api.window_set_options(
                                    ctx,
                                    &self.window_id,
                                    WindowSetOptionsOption {
                                        bounds: Some(WindowBounds {
                                            x: current.x,
                                            y: current.y,
                                            width: current.width,
                                            height,
                                            display_id: current.display_id,
                                        }),
                                        ..Default::default()
                                    },
                                );
                                if resized.success {
                                    self.auto_frame = Some((current.width, height));
                                }
                            }
                        }
                    }
                }
            }
        }

        if !self.draft_parent.is_empty() && self.entry.raw.is_some() {
            let dp = std::mem::take(&mut self.draft_parent);
            store.move_note(ctx, api, &self.entry.note.id, &dp)?;
        }
        if old_id != self.entry.note.id {
            self.editor_key = self.entry.note.id.clone();
        }
        if !closing
            && (title(&self.entry.note.document) != old_title
                || old_id != self.entry.note.id
                || (first_save && self.panel == Panel::Browse))
        {
            self.render(ctx, api, store, platform)?;
        }
        Ok(())
    }

    fn flush(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        platform: &str,
        owner: &NoteWindows,
    ) -> Result<(), String> {
        if self.deleted {
            return Ok(());
        }
        if let Some(doc) = self.pending.clone().or_else(|| self.recovery.clone()) {
            self.save(ctx, api, store, platform, doc.clone(), false, owner)?;
            self.pending = if self.entry.raw.is_some() && empty(&doc) {
                Some(doc)
            } else {
                None
            };
        }
        Ok(())
    }

    fn remember_bounds(
        &self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        bounds: &WindowBounds,
        restore: Option<&WindowBounds>,
    ) -> Result<(), String> {
        let chosen = restore.unwrap_or(bounds);
        let bounds_json = serde_json::to_string(chosen).map_err(|e| e.to_string())?;
        store.apply(
            ctx,
            api,
            vec![
                SetSettingEdit::upsert(format!("windowBounds:{}", self.entry.note.id), bounds_json)
                    .is_local(true),
                SetSettingEdit::upsert("sidebar.scroll", self.sidebar_offset.to_string())
                    .is_local(true),
                SetSettingEdit::upsert(
                    format!("windowMaximized:{}", self.entry.note.id),
                    if restore.is_some() { "1" } else { "0" },
                )
                .is_local(true),
            ],
        )
    }

    fn export_file(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        format: ExportFormat,
        owner: &NoteWindows,
    ) -> Result<(), String> {
        self.flush(ctx, api, store, "", owner)?;
        if matches!(format, ExportFormat::Html | ExportFormat::Md) {
            for b in &self.entry.note.document.blocks {
                if let Some(img) = &b.image {
                    if img.url.is_none() && !img.id.is_empty() {
                        let _ = api.ensure_data_file(
                            ctx,
                            EnsureDataFileOption::new(format!("attachments/{}", img.id)),
                        );
                    }
                }
                if let Some(file) = &b.file {
                    if !file.id.is_empty() {
                        let _ = api.ensure_data_file(
                            ctx,
                            EnsureDataFileOption::new(format!("attachments/{}", file.id)),
                        );
                    }
                }
            }
        }
        let doc = &self.entry.note.document;
        let raw_title = title(doc);
        let base_name = if raw_title.is_empty() {
            self.label("plugin_notes_plugin_name").to_string()
        } else {
            raw_title
        };
        let sanitized: String = base_name
            .chars()
            .map(|c| {
                if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                    '_'
                } else {
                    c
                }
            })
            .take(120)
            .collect();
        let ext = format.ext();
        let attachments_root = store.attachments_root.clone();
        let attach_fn = |id: &str| {
            let joined = if attachments_root.ends_with(['/', '\\']) {
                format!("{}{}", attachments_root, id)
            } else {
                format!("{}/{}", attachments_root, id)
            };
            path_to_file_url(&joined)
        };
        let mut content = match format {
            ExportFormat::Txt => export_text(doc),
            ExportFormat::Html => html(doc, Some(&attach_fn)),
            ExportFormat::Md => markdown(doc, Some(&attach_fn)),
        };
        if content.is_empty() {
            content.push('\n');
        }
        let res = api.window_save_file(
            ctx,
            &self.window_id,
            WindowSaveFileOption::new(
                self.label("note_export"),
                format!("{}.{}", sanitized, ext),
                ext,
            )
            .with_content(content),
        );
        if !res.success {
            return Err(res.err_msg);
        }
        Ok(())
    }

    fn settings_changed(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        platform: &str,
        key: &str,
        owner: &NoteWindows,
    ) -> Result<(), String> {
        if self.window_id.is_empty() || self.deleted {
            return Ok(());
        }
        let mut changed = false;
        let id = self.entry.note.id.clone();

        if let Some(target) = self.deletion.clone() {
            let target_key = format!(
                "{}:{}",
                match target.kind {
                    DeleteKind::Group => "group",
                    DeleteKind::Note => "note",
                },
                target.id
            );
            if key == target_key {
                let next_name = match target.kind {
                    DeleteKind::Group => store
                        .tree(ctx, api, false)?
                        .groups
                        .get(&target.id)
                        .filter(|g| !g.deleted.unwrap_or(false))
                        .map(|g| g.name.clone()),
                    DeleteKind::Note => store
                        .get(ctx, api, &target.id)
                        .map(|e| title(&e.note.document)),
                };
                if next_name.as_deref() != Some(target.name.as_str()) {
                    match next_name {
                        None => self.deletion = None,
                        Some(n) => self.request_deletion(target.kind, target.id, n),
                    }
                    changed = true;
                }
            }
        }

        if let Some(rel_path) = key.strip_prefix("__wox_blob_file:") {
            let referenced = self.entry.note.document.blocks.iter().any(|b| {
                b.image.as_ref().is_some_and(|img| {
                    img.url.is_none() && !img.id.is_empty() && format!("attachments/{}", img.id) == rel_path
                })
            });
            if referenced {
                let res = api.ensure_data_file(ctx, EnsureDataFileOption::new(rel_path));
                if res.success && res.found {
                    changed = true;
                }
            }
        }

        if key == format!("note:{}", id) {
            let next = store.get(ctx, api, &id);
            if next.is_none() && self.entry.raw.is_some() {
                self.deleted = true;
                self.remote_delete = true;
                let _ = api.window_close(ctx, &self.window_id, WindowCloseOption {});
                self.closed = true;
                return Ok(());
            }
            if let Some(next_entry) = next {
                if next_entry.raw != self.entry.raw {
                    if self.pending.is_some() || self.recovery.is_some() {
                        self.flush(ctx, api, store, platform, owner)?;
                    } else {
                        if next_entry.note.document != self.entry.note.document {
                            self.previous_editor =
                                Some((self.editor_key.clone(), self.entry.clone()));
                            self.revision += 1;
                            self.editor_key = format!("{}/revision/{}", id, self.revision);
                        }
                        self.entry = next_entry;
                        self.session_attachments
                            .extend(collect_attachment_ids(&self.entry.note.document));
                    }
                    changed = true;
                }
            }
        } else if key == format!("placement:{}", id) {
            self.parent = store
                .tree(ctx, api, false)?
                .placements
                .get(&id)
                .map(|p| p.parent_id.clone())
                .unwrap_or_default();
            if self.panel.is_some() {
                changed = true;
            }
        } else if self.panel.is_some() {
            changed = true;
        }

        if changed {
            self.render(ctx, api, store, platform)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_event(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        platform: &str,
        event: WindowEvent,
        owner: &mut NoteWindows,
        on_event_factory: &dyn Fn(String) -> wox_plugin::callback::WindowEventHandler,
    ) -> Result<(), String> {
        match event.event_type {
            WindowEventType::Closed => {
                self.closed = true;
                let data: Option<ClosedEventData> = serde_json::from_value(event.data).ok();
                let last_doc = data
                    .as_ref()
                    .and_then(|d| d.editors.as_ref())
                    .and_then(|eds| eds.iter().find(|e| e.key == self.editor_key))
                    .map(|e| e.document.clone());
                let unsaved = last_doc
                    .or_else(|| self.pending.clone())
                    .or_else(|| self.recovery.clone());
                if self.remote_delete {
                    if let Some(doc) = unsaved.clone() {
                        let mut copy = self.entry.clone();
                        let open_docs = owner.open_documents();
                        store.save(
                            ctx,
                            api,
                            &mut copy,
                            doc,
                            self.label("note_conflict"),
                            false,
                            &open_docs,
                        )?;
                    }
                    let open_docs = owner.open_documents();
                    let mut candidates = collect_attachment_ids(&self.entry.note.document);
                    candidates.extend(self.session_attachments.iter().cloned());
                    let protected = owner.protected_attachment_ids();
                    store.clean_attachments_from_ids(
                        ctx,
                        api,
                        &candidates,
                        None,
                        &open_docs,
                        &protected,
                    );
                } else if let Some(doc) = unsaved {
                    if !self.deleted {
                        self.save(ctx, api, store, platform, doc, true, owner)?;
                    }
                }
                if !self.remote_delete && !self.deleted {
                    let open_docs = owner.open_documents();
                    let protected = owner.protected_attachment_ids();
                    store.clean_attachments_from_ids(
                        ctx,
                        api,
                        &self.session_attachments,
                        Some(&self.entry.note.document),
                        &open_docs,
                        &protected,
                    );
                }
                if !self.deleted && self.entry.raw.is_some() {
                    if let Some(b) = data.as_ref().and_then(|d| d.bounds.as_ref()) {
                        self.remember_bounds(
                            ctx,
                            api,
                            store,
                            b,
                            data.as_ref().and_then(|d| d.restore_bounds.as_ref()),
                        )?;
                    }
                }
                Ok(())
            }
            WindowEventType::WoxViewEvent => {
                if self.deleted {
                    return Ok(());
                }
                let data: WoxViewEventData =
                    serde_json::from_value(event.data).map_err(|e| e.to_string())?;
                if (data.handler == "edit" || data.handler == "zoom")
                    && data
                        .key
                        .as_deref()
                        .is_some_and(|k| k != self.editor_key)
                {
                    if data.handler == "edit" {
                        if let Some((prev_key, mut prev_entry)) = self.previous_editor.clone() {
                            if Some(prev_key.as_str()) == data.key.as_deref() {
                                if let Some(doc_val) = data.args.get(1) {
                                    if let Ok(doc) = serde_json::from_value::<Document>(doc_val.clone()) {
                                        let open_docs = owner.open_documents();
                                        store.save(
                                            ctx,
                                            api,
                                            &mut prev_entry,
                                            doc,
                                            self.label("note_conflict"),
                                            false,
                                            &open_docs,
                                        )?;
                                        self.previous_editor = Some((prev_key, prev_entry));
                                    }
                                }
                            }
                        }
                    }
                    return Ok(());
                }
                self.handle_woxview_action(
                    ctx,
                    api,
                    store,
                    platform,
                    &data.handler,
                    &data.args,
                    data.key.as_deref(),
                    owner,
                    on_event_factory,
                )
            }
            WindowEventType::Error => Err(event.err_msg),
            _ => Ok(()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_woxview_action(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        platform: &str,
        id: &str,
        args: &[Value],
        key: Option<&str>,
        owner: &mut NoteWindows,
        on_event_factory: &dyn Fn(String) -> wox_plugin::callback::WindowEventHandler,
    ) -> Result<(), String> {
        if id == "treeOffset" {
            if let Some(offset) = args.first().and_then(|v| v.as_f64()) {
                if offset.is_finite() && offset >= 0.0 {
                    self.sidebar_offset = offset;
                }
            }
            return Ok(());
        }
        if let Some(direction) = id.strip_prefix("tree/") {
            let Some(cur_key) = key else {
                return Ok(());
            };
            let Some(index) = self.tree_rows.iter().position(|r| r.key == cur_key) else {
                return Ok(());
            };
            let row = self.tree_rows[index].clone();
            if (direction == "right" && row.expanded == Some(false))
                || (direction == "left" && row.expanded == Some(true))
            {
                return self.handle_woxview_action(
                    ctx,
                    api,
                    store,
                    platform,
                    &row.key,
                    &[],
                    None,
                    owner,
                    on_event_factory,
                );
            }
            let next_key = match direction {
                "left" => self
                    .tree_rows
                    .iter()
                    .find(|r| r.key == format!("expand/{}", row.parent))
                    .map(|r| r.key.clone()),
                "right" if row.expanded.is_none() => None,
                "up" => index
                    .checked_sub(1)
                    .and_then(|i| self.tree_rows.get(i))
                    .map(|r| r.key.clone()),
                _ => self.tree_rows.get(index + 1).map(|r| r.key.clone()),
            };
            if let Some(nk) = next_key {
                let _ = api.window_content_command(
                    ctx,
                    &self.window_id,
                    WindowContentCommandOption {
                        command: "scrollTo".to_string(),
                        key: nk.clone(),
                        ..Default::default()
                    },
                );
                let _ = api.window_content_command(
                    ctx,
                    &self.window_id,
                    WindowContentCommandOption {
                        command: "focus".to_string(),
                        key: nk,
                        ..Default::default()
                    },
                );
            }
            return Ok(());
        }
        if id == "zoom" {
            let raw = args
                .first()
                .and_then(|v| v.as_f64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_string)))
                .unwrap_or_default();
            self.zoom = parse_zoom(&raw);
            return store.apply(
                ctx,
                api,
                vec![SetSettingEdit::upsert(
                    format!("zoom:{}", self.entry.note.id),
                    format!("{:.2}", self.zoom),
                )
                .is_local(true)],
            );
        }
        if id == "edit" {
            if let Some(doc_val) = args.get(1) {
                let doc: Document =
                    serde_json::from_value(doc_val.clone()).map_err(|e| e.to_string())?;
                self.pending = Some(doc);
                self.flush(ctx, api, store, platform, owner)?;
            }
            return Ok(());
        }
        if id == "attachmentAdd" {
            let path = args
                .first()
                .and_then(|v| v.get("path"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if let Some(att_id) = path.strip_prefix("attachments/").filter(|s| !s.is_empty()) {
                self.session_attachments.insert(att_id.to_string());
            } else if let Some(att_id) = args
                .first()
                .and_then(|v| v.get("id"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                self.session_attachments.insert(att_id.to_string());
            }
            if !path.is_empty() {
                let res = api.sync_data_file(ctx, SyncDataFileOption::new(path));
                if !res.success && !res.err_msg.is_empty() {
                    api.log(
                        ctx,
                        LogLevel::Warning,
                        &format!("Failed to sync note attachment {}: {}", path, res.err_msg),
                    );
                }
            }
            return Ok(());
        }
        if id == "attachmentMissing" {
            let path = args
                .first()
                .and_then(|v| v.get("path"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !path.is_empty() {
                let res = api.ensure_data_file(ctx, EnsureDataFileOption::new(path));
                if res.success && res.found {
                    return self.render(ctx, api, store, platform);
                }
                if !res.success && !res.err_msg.is_empty() {
                    api.log(
                        ctx,
                        LogLevel::Warning,
                        &format!("Failed to ensure note attachment {}: {}", path, res.err_msg),
                    );
                }
            }
            return Ok(());
        }
        if id == "attachmentPress" {
            let path = args
                .first()
                .and_then(|v| v.get("path"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let action = args
                .first()
                .and_then(|v| v.get("action"))
                .and_then(|v| v.as_str())
                .unwrap_or("open");
            if path.is_empty() {
                return Ok(());
            }
            let ensured = api.ensure_data_file(ctx, EnsureDataFileOption::new(path));
            if ensured.success && ensured.found {
                let opened = api.open_data_file(
                    ctx,
                    OpenDataFileOption::new(path).with_reveal(action == "reveal"),
                );
                if !opened.success {
                    let detail = if opened.err_msg.is_empty() {
                        self.label("note_attachment_open_error").to_string()
                    } else {
                        format!("{}: {}", self.label("note_attachment_open_error"), opened.err_msg)
                    };
                    api.log(ctx, LogLevel::Warning, &detail);
                    api.show_toast_msg(ctx, ShowToastMsgOption::new(detail));
                }
                return self.render(ctx, api, store, platform);
            }
            if !ensured.success {
                let detail = if ensured.err_msg.is_empty() {
                    self.label("note_attachment_open_error").to_string()
                } else {
                    format!("{}: {}", self.label("note_attachment_open_error"), ensured.err_msg)
                };
                api.log(ctx, LogLevel::Warning, &detail);
                api.show_toast_msg(ctx, ShowToastMsgOption::new(detail));
            } else {
                let msg = self.label("note_attachment_missing").to_string();
                api.log(ctx, LogLevel::Warning, &format!("{}: {}", msg, path));
                api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
            }
            return Ok(());
        }

        self.flush(ctx, api, store, platform, owner)?;

        if let Some(target) = self.deletion.clone() {
            if id == format!("confirmDelete/{}", target.token) {
                match target.kind {
                    DeleteKind::Group => {
                        store.update_group(ctx, api, &target.id, None, None, Some(true))?;
                        if self.selected_group == target.id {
                            self.selected_group.clear();
                        }
                    }
                    DeleteKind::Note if target.id == self.entry.note.id => {
                        let open_docs = owner.open_documents();
                        let protected = owner.protected_attachment_ids();
                        store.remove_with_protected(ctx, api, &mut self.entry, &open_docs, &protected)?;
                        store.clean_attachments_from_ids(
                            ctx,
                            api,
                            &self.session_attachments,
                            None,
                            &open_docs,
                            &protected,
                        );
                        self.deleted = true;
                        let _ = api.window_close(ctx, &self.window_id, WindowCloseOption {});
                        self.closed = true;
                        return Ok(());
                    }
                    DeleteKind::Note => {
                        if let Some(mut other) = store.get(ctx, api, &target.id) {
                            let open_docs = owner.open_documents();
                            let mut protected = owner.protected_attachment_ids();
                            protected.extend(self.session_attachments.iter().cloned());
                            store.remove_with_protected(ctx, api, &mut other, &open_docs, &protected)?;
                        }
                    }
                }
            } else if id != format!("cancelDelete/{}", target.token) {
                return Ok(());
            }
            self.deletion = None;
            return self.render(ctx, api, store, platform);
        }
        if id.starts_with("confirmDelete/") || id.starts_with("cancelDelete/") {
            return Ok(());
        }

        if id == "new" {
            return owner.open(
                ctx,
                api,
                store,
                draft(None),
                OpenAction::None,
                ExportFormat::Md,
                on_event_factory,
            );
        }

        if id == "searchNext" || id == "searchPrev" {
            if self.search_ids.is_empty() {
                return Ok(());
            }
            self.search_navigating = true;
            if id == "searchNext" {
                self.search_index = (self.search_index + 1).min(self.search_ids.len() - 1);
            } else {
                self.search_index = self.search_index.saturating_sub(1);
            }
            self.shown = self.shown.max(self.search_index + 1);
            self.render(ctx, api, store, platform)?;
            if let Some(target_id) = self.search_ids.get(self.search_index) {
                let _ = api.window_content_command(
                    ctx,
                    &self.window_id,
                    WindowContentCommandOption {
                        command: "scrollTo".to_string(),
                        key: format!("open/{}", target_id),
                        ..Default::default()
                    },
                );
            }
            return Ok(());
        }

        if id == "searchEscape" || id == "searchOpen" {
            let target = if id == "searchOpen" {
                self.search_ids.get(self.search_index).cloned()
            } else {
                None
            };
            self.search.clear();
            self.search_navigating = false;
            if let Some(tid) = target {
                self.select_by_id(ctx, api, store, platform, &tid, owner)?;
            }
            self.render(ctx, api, store, platform)?;
            let _ = api.window_content_command(
                ctx,
                &self.window_id,
                WindowContentCommandOption {
                    command: "focus".to_string(),
                    key: self.editor_key.clone(),
                    ..Default::default()
                },
            );
            return Ok(());
        }

        if let Some(pin_id) = id.strip_prefix("pin/") {
            store.favorite(ctx, api, pin_id)?;
            return self.render(ctx, api, store, platform);
        }

        if let Some(note_id) = id.strip_prefix("deleteNote/") {
            let target_entry = if note_id == self.entry.note.id {
                Some(self.entry.clone())
            } else {
                store.get(ctx, api, note_id)
            };
            if let Some(e) = target_entry {
                self.request_deletion(DeleteKind::Note, note_id.to_string(), title(&e.note.document));
                self.render(ctx, api, store, platform)?;
            }
            return Ok(());
        }

        let mut action_id = id.to_string();
        if let Some(gid) = action_id.strip_prefix("newGroupIn/") {
            self.selected_group = gid.to_string();
            self.creating_group = false;
            action_id = "createGroup".to_string();
        }
        if let Some(gid) = action_id.strip_prefix("newIn/") {
            return self.select_entry(ctx, api, store, platform, draft(None), gid, owner);
        }
        if action_id == "sidebarNew" {
            let target_group = if !self.selected_group.is_empty() {
                self.selected_group.clone()
            } else {
                self.parent.clone()
            };
            return self.select_entry(ctx, api, store, platform, draft(None), &target_group, owner);
        }
        if let Some(idx_str) = action_id.strip_prefix("favoriteIndex/") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                let favs: Vec<Entry> = store
                    .notes(ctx, api, false)?
                    .into_iter()
                    .filter(|e| e.note.pinned_at.unwrap_or(0) > 0)
                    .collect();
                if let Some(fav) = favs.get(idx) {
                    action_id = format!("open/{}", fav.note.id);
                } else {
                    return Ok(());
                }
            }
        }
        if let Some(open_id) = action_id.strip_prefix("open/") {
            self.search_navigating = false;
            self.select_by_id(ctx, api, store, platform, open_id, owner)?;
            return Ok(());
        }
        if action_id == "copyLink" {
            api.copy(ctx, CopyParams::text(note_link(&self.entry.note.id)));
            return Ok(());
        }
        if action_id == "format" {
            self.format_visible = !self.format_visible;
        } else if action_id == "source" {
            self.source_mode = !self.source_mode;
        } else if action_id == "findNote" {
            self.panel = Panel::Browse;
            self.search_navigating = true;
            self.render(ctx, api, store, platform)?;
            let _ = api.window_content_command(
                ctx,
                &self.window_id,
                WindowContentCommandOption {
                    command: "focus".to_string(),
                    key: "search".to_string(),
                    ..Default::default()
                },
            );
            return Ok(());
        } else if action_id == "delete" {
            self.request_deletion(
                DeleteKind::Note,
                self.entry.note.id.clone(),
                title(&self.entry.note.document),
            );
        } else if let Some(fmt_str) = action_id.strip_prefix("export/") {
            if let Some(fmt) = ExportFormat::parse(fmt_str) {
                self.export_file(ctx, api, store, fmt, owner)?;
            }
            return Ok(());
        } else if let Some(target_key) = action_id.strip_prefix("drop/") {
            let source_key = args.first().and_then(|v| v.as_str()).unwrap_or("");
            let pos_str = args.get(1).and_then(|v| v.as_str()).unwrap_or("");
            if let Some(pos) = DropPosition::parse(pos_str) {
                drop_row(ctx, api, store, source_key, target_key, pos)?;
                self.parent = store
                    .tree(ctx, api, false)?
                    .placements
                    .get(&self.entry.note.id)
                    .map(|p| p.parent_id.clone())
                    .unwrap_or_default();
            }
        } else if action_id == "toggleAll" {
            let tree = store.tree(ctx, api, false)?;
            let groups: Vec<_> = tree
                .groups
                .values()
                .filter(|g| !g.deleted.unwrap_or(false))
                .collect();
            let open = !groups
                .iter()
                .any(|g| self.expanded.get(&g.id).copied().unwrap_or(false));
            self.expanded = groups.into_iter().map(|g| (g.id.clone(), open)).collect();
            let val = serde_json::to_string(&self.expanded).map_err(|e| e.to_string())?;
            store.apply(
                ctx,
                api,
                vec![SetSettingEdit::upsert("sidebar.expanded", val).is_local(true)],
            )?;
        } else if action_id == "createGroup" {
            self.creating_group = !self.creating_group;
            self.editing_group.clear();
            self.group_name.clear();
            self.render(ctx, api, store, platform)?;
            if self.creating_group {
                let _ = api.window_content_command(
                    ctx,
                    &self.window_id,
                    WindowContentCommandOption {
                        command: "focus".to_string(),
                        key: "groupName".to_string(),
                        ..Default::default()
                    },
                );
            }
            return Ok(());
        } else if action_id == "createGroupSubmit" {
            let fallback = args.first().and_then(|v| v.as_str()).unwrap_or("").trim();
            let name = if self.group_name.trim().is_empty() {
                fallback.to_string()
            } else {
                self.group_name.trim().to_string()
            };
            if name.is_empty() {
                return Ok(());
            }
            let parent = if !self.selected_group.is_empty() {
                self.selected_group.clone()
            } else {
                self.parent.clone()
            };
            store.create_group(ctx, api, &name, &parent, None)?;
            if !parent.is_empty() {
                self.expanded.insert(parent, true);
            }
            self.creating_group = false;
            self.group_name.clear();
        } else if action_id == "topmost" {
            let value = !self.pinned;
            let res = api.window_set_options(
                ctx,
                &self.window_id,
                WindowSetOptionsOption {
                    topmost: Some(value),
                    ..Default::default()
                },
            );
            if !res.success {
                return Err(res.err_msg);
            }
            self.pinned = value;
            store.apply(
                ctx,
                api,
                vec![SetSettingEdit::upsert(
                    format!("windowPinned:{}", self.entry.note.id),
                    if value { "1" } else { "0" },
                )
                .is_local(true)],
            )?;
        } else if action_id == "browse" || action_id == "move" {
            let target_panel = if action_id == "browse" {
                Panel::Browse
            } else {
                Panel::Move
            };
            self.panel = if self.panel == target_panel {
                Panel::None
            } else {
                target_panel
            };
            self.creating_group = false;
            if action_id == "browse" {
                self.sidebar_open = self.panel == Panel::Browse;
            }
            self.editing_group.clear();
            self.moving_group.clear();
            self.shown = 80;
            if action_id == "browse" {
                store.apply(
                    ctx,
                    api,
                    vec![SetSettingEdit::upsert(
                        "sidebar.open",
                        if self.panel == Panel::Browse { "1" } else { "0" },
                    )
                    .is_local(true)],
                )?;
            }
        } else if action_id == "search" {
            self.search = args
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            self.search_index = 0;
            self.search_navigating = true;
            self.shown = 80;
        } else if action_id == "groupName" {
            self.group_name = args
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            return Ok(());
        } else if action_id == "dismiss" {
            self.panel = if self.sidebar_open {
                Panel::Browse
            } else {
                Panel::None
            };
        } else if action_id == "more" {
            self.shown += 80;
        } else if let Some(group) = action_id.strip_prefix("hover/") {
            if self.panel != Panel::Browse
                || !self.search.is_empty()
                || self.expanded.get(group).copied().unwrap_or(false)
            {
                return Ok(());
            }
            self.expanded.insert(group.to_string(), true);
            let val = serde_json::to_string(&self.expanded).map_err(|e| e.to_string())?;
            store.apply(
                ctx,
                api,
                vec![SetSettingEdit::upsert("sidebar.expanded", val).is_local(true)],
            )?;
        } else if let Some(group) = action_id.strip_prefix("expand/") {
            self.search_navigating = false;
            self.selected_group = group.to_string();
            let next = !self.expanded.get(group).copied().unwrap_or(false);
            self.expanded.insert(group.to_string(), next);
            let val = serde_json::to_string(&self.expanded).map_err(|e| e.to_string())?;
            store.apply(
                ctx,
                api,
                vec![SetSettingEdit::upsert("sidebar.expanded", val).is_local(true)],
            )?;
        } else if let Some(group) = action_id.strip_prefix("rename/") {
            self.editing_group = group.to_string();
            self.group_name = store
                .tree(ctx, api, false)?
                .groups
                .get(group)
                .map(|g| g.name.clone())
                .unwrap_or_default();
        } else if let Some(group) = action_id.strip_prefix("relocate/") {
            self.moving_group = group.to_string();
            self.panel = Panel::Move;
        } else if let Some(group) = action_id.strip_prefix("remove/") {
            if let Some(target) = store
                .tree(ctx, api, false)?
                .groups
                .get(group)
                .filter(|g| !g.deleted.unwrap_or(false))
            {
                self.request_deletion(DeleteKind::Group, group.to_string(), target.name.clone());
            } else {
                return Ok(());
            }
        } else if action_id == "renameGroup" {
            if !self.group_name.trim().is_empty() {
                store.update_group(
                    ctx,
                    api,
                    &self.editing_group,
                    Some(self.group_name.trim().to_string()),
                    None,
                    None,
                )?;
            }
            self.editing_group.clear();
            self.group_name.clear();
        } else if action_id.starts_with("group/") || action_id == "newGroup" {
            let mut parent = action_id.strip_prefix("group/").unwrap_or("").to_string();
            if action_id == "newGroup" {
                let name = if self.group_name.is_empty() {
                    args.first().and_then(|v| v.as_str()).unwrap_or("")
                } else {
                    self.group_name.as_str()
                };
                let Some(created) =
                    store.create_group(ctx, api, name, &self.parent, Some(&self.entry.note.id))?
                else {
                    return Ok(());
                };
                parent = created;
            } else {
                if parent == "root" {
                    parent.clear();
                }
                if !self.moving_group.is_empty() {
                    let mg = std::mem::take(&mut self.moving_group);
                    store.update_group(ctx, api, &mg, None, Some(parent.clone()), None)?;
                } else {
                    store.move_note(ctx, api, &self.entry.note.id, &parent)?;
                }
            }
            self.parent = parent;
            self.panel = if self.sidebar_open {
                Panel::Browse
            } else {
                Panel::None
            };
            self.group_name.clear();
        } else if action_id == "link" {
            let url = args.first().and_then(|v| v.as_str()).unwrap_or("");
            let lower = url.to_ascii_lowercase();
            if lower.starts_with("http://")
                || lower.starts_with("https://")
                || lower.starts_with("mailto:")
            {
                let res = api.open_url(ctx, OpenUrlOption::new(url));
                if !res.success {
                    api.log(ctx, LogLevel::Warning, "Could not open note link");
                }
            }
            return Ok(());
        }

        self.render(ctx, api, store, platform)
    }

    fn select_by_id(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        platform: &str,
        id: &str,
        owner: &mut NoteWindows,
    ) -> Result<(), String> {
        let Some(entry) = store.get(ctx, api, id) else {
            return Ok(());
        };
        self.selected_group.clear();
        let parent = store
            .tree(ctx, api, false)?
            .placements
            .get(&entry.note.id)
            .map(|p| p.parent_id.clone())
            .unwrap_or_default();
        self.select_entry(ctx, api, store, platform, entry, &parent, owner)
    }

    fn select_entry(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        store: &mut Store,
        platform: &str,
        next: Entry,
        parent: &str,
        owner: &mut NoteWindows,
    ) -> Result<(), String> {
        if next.note.id == self.entry.note.id {
            return Ok(());
        }
        if owner.focus_existing(ctx, api, &next.note.id)? {
            return Ok(());
        }
        if self.entry.raw.is_some() && !self.window_id.is_empty() {
            let frame = api.window_get_bounds(ctx, &self.window_id);
            if frame.success {
                if let Some(b) = frame.bounds {
                    self.remember_bounds(ctx, api, store, &b, frame.restore_bounds.as_ref())?;
                }
            }
        }
        let old_entry = self.entry.clone();
        let old_key = self.editor_key.clone();
        let old_zoom = self.zoom;
        self.zoom = parse_zoom(&api.get_setting(ctx, &format!("zoom:{}", next.note.id)));
        self.entry = next.clone();
        self.editor_key = next.note.id.clone();
        if let Err(err) = self.render(ctx, api, store, platform) {
            self.entry = old_entry;
            self.zoom = old_zoom;
            self.editor_key = old_key;
            return Err(err);
        }
        let open_docs = owner.open_documents();
        let protected = owner.protected_attachment_ids();
        store.clean_attachments_from_ids(
            ctx,
            api,
            &self.session_attachments,
            Some(&old_entry.note.document),
            &open_docs,
            &protected,
        );
        self.session_attachments = collect_attachment_ids(&self.entry.note.document);
        self.pending = None;
        self.previous_editor = None;
        self.parent = parent.to_string();
        self.draft_parent = if next.raw.is_some() {
            String::new()
        } else {
            parent.to_string()
        };
        store.apply(
            ctx,
            api,
            vec![SetSettingEdit::upsert("currentNoteId", &next.note.id).is_local(true)],
        )
    }
}

fn parse_zoom(value: &str) -> f64 {
    value
        .parse::<f64>()
        .ok()
        .filter(|z| z.is_finite() && *z > 0.0)
        .map(|z| z.clamp(0.75, 2.0))
        .unwrap_or(1.0)
}

fn document_height(doc: &Document) -> f64 {
    let lines: usize = doc
        .blocks
        .iter()
        .map(|b| {
            let chars = b.text.as_deref().unwrap_or("").chars().count();
            ((chars + 35) / 36).max(1)
        })
        .sum();
    (98.0 + 20.0 * (lines as f64)).clamp(240.0, 640.0)
}
