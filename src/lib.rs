mod document;
mod import;
mod organization;
mod sidebar;
mod storage;
mod util;
mod widget;
mod windows;

use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use wox_plugin::{
    export_wox_plugin, Context, CopyParams, GetWidgetSnapshotsOption, GetWidgetSnapshotsResult,
    InitParams, InvokePluginToolHandlerOption, InvokePluginToolHandlerResult, ListDataFilesOption,
    PluginResult, PluginToolError, Query, QueryResponse, QueryResult, QueryResultRestore,
    QueryType, RefreshQueryParam, RestoreQueryResultRequest, ResultActionContext,
    RunWidgetActionOption, RunWidgetActionResult, StatPathOption, WoxApi, WoxImage, WoxPlugin,
    WoxPreview, WoxPreviewType,
};

use crate::document::{empty, from_input, markdown, title};
use crate::import::{import_note, ImportCandidate, ImportLookup, ImportNoteArgs};
use crate::storage::{draft, note_link, Entry, Store};
use crate::util::{format_timestamp_ms, now_ms, path_to_file_url};
use crate::windows::{ExportFormat, NoteWindows, OpenAction};

struct NoteState {
    store: Store,
    windows: NoteWindows,
}

thread_local! {
    static STATE: RefCell<Option<NoteState>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut NoteState) -> R) -> R {
    STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let state = borrow.get_or_insert_with(|| NoteState {
            store: Store::new(String::new()),
            windows: NoteWindows::new(String::new()),
        });
        f(state)
    })
}

fn make_event_handler(_note_id: String) -> wox_plugin::callback::WindowEventHandler {
    Box::new(|ctx, api, event| {
        let win_id = event.window_id.clone();
        with_state(|state| {
            state.windows.handle_window_event(
                ctx,
                api,
                &mut state.store,
                &win_id,
                event,
                &make_event_handler,
            );
        });
    })
}

fn open_note_window(
    ctx: &Context,
    api: &WoxApi,
    entry: Entry,
    action: OpenAction,
    format: ExportFormat,
) -> Result<(), String> {
    with_state(|state| {
        state.windows.open(
            ctx,
            api,
            &mut state.store,
            entry,
            action,
            format,
            &make_event_handler,
        )
    })
}

fn icon() -> WoxImage {
    WoxImage::relative_path("images/app.svg")
}

fn i18n(s: &str) -> String {
    format!("i18n:plugin_notes_{}", s)
}

fn save_capture(ctx: &Context, api: &WoxApi, name: &str, text: &str, path: &str) -> Result<(), String> {
    let doc_name = if name == text { "" } else { name };
    let doc = from_input(ctx, api, doc_name, text, path)?;
    if empty(&doc) {
        return Ok(());
    }
    let mut entry = draft(None);
    with_state(|state| {
        let open_docs = state.windows.open_documents();
        state
            .store
            .save(ctx, api, &mut entry, doc, "", false, &open_docs)
    })?;
    open_note_window(ctx, api, entry, OpenAction::None, ExportFormat::Md)
}

fn fresh_entry(ctx: &Context, api: &WoxApi, id: &str) -> Result<Entry, String> {
    with_state(|state| state.store.get(ctx, api, id)).ok_or_else(|| "Note no longer exists".to_string())
}

fn new_row(ctx: &Context, api: &WoxApi) -> QueryResult {
    let ctx_data = HashMap::from([("noteId".to_string(), "new".to_string())]);
    let action = api
        .action(ctx, i18n("action_new"), |c, a, _| {
            let _ = open_note_window(c, a, draft(None), OpenAction::None, ExportFormat::Md);
        })
        .with_context_data(ctx_data.clone());
    QueryResult::new(i18n("new"))
        .with_id("notes:new")
        .with_identity_key("note:new")
        .with_restore(QueryResultRestore::new().with_data(ctx_data))
        .with_subtitle(i18n("new_subtitle"))
        .with_icon(icon())
        .with_score(1_000_000)
        .with_actions(vec![action])
}

fn note_row(ctx: &Context, api: &WoxApi, entry: &Entry, attachments_root: &str) -> QueryResult {
    let n = &entry.note;
    let id = n.id.clone();
    let ctx_data = HashMap::from([("noteId".to_string(), id.clone())]);

    let age = now_ms().saturating_sub(n.updated_at);
    let (group_key, group_score) = if n.pinned_at.unwrap_or(0) > 0 {
        ("favorites", 100)
    } else if age < 86_400_000 {
        ("today", 90)
    } else if age < 172_800_000 {
        ("yesterday", 80)
    } else {
        ("history", 10)
    };

    let root = attachments_root.to_string();
    let attach_fn = |img_id: &str| {
        let joined = if root.ends_with(['/', '\\']) {
            format!("{}{}", root, img_id)
        } else {
            format!("{}/{}", root, img_id)
        };
        path_to_file_url(&joined)
    };
    let preview_md = markdown(&n.document, Some(&attach_fn));

    let id_open = id.clone();
    let open_act = api
        .action(ctx, i18n("action_open"), move |c, a, _| {
            if let Ok(e) = fresh_entry(c, a, &id_open) {
                let _ = open_note_window(c, a, e, OpenAction::None, ExportFormat::Md);
            }
        })
        .with_default(true)
        .with_context_data(ctx_data.clone());

    let id_pin = id.clone();
    let is_pinned = n.pinned_at.unwrap_or(0) > 0;
    let pin_act = api
        .action(
            ctx,
            i18n(if is_pinned {
                "action_remove_favorite"
            } else {
                "action_add_favorite"
            }),
            move |c, a, _| {
                let _ = with_state(|state| state.store.favorite(c, a, &id_pin));
                let mut refresh = RefreshQueryParam::default();
                refresh.preserve_selected_index = true;
                a.refresh_query(c, refresh);
            },
        )
        .with_prevent_hide(true)
        .with_context_data(ctx_data.clone());

    let id_link = id.clone();
    let copy_act = api
        .action(ctx, i18n("action_copy_link"), move |c, a, _| {
            a.copy(c, CopyParams::text(note_link(&id_link)));
        })
        .with_context_data(ctx_data.clone());

    let mut actions = vec![open_act, pin_act, copy_act];
    for (fmt, label_key) in [
        (ExportFormat::Md, "action_export_markdown"),
        (ExportFormat::Txt, "action_export_text"),
        (ExportFormat::Html, "action_export_html"),
    ] {
        let id_exp = id.clone();
        let act = api
            .action(ctx, i18n(label_key), move |c, a, _| {
                if let Ok(e) = fresh_entry(c, a, &id_exp) {
                    let _ = open_note_window(c, a, e, OpenAction::Export, fmt);
                }
            })
            .with_context_data(ctx_data.clone());
        actions.push(act);
    }

    let id_del = id.clone();
    let del_act = api
        .action(ctx, i18n("action_delete"), move |c, a, _| {
            if let Ok(e) = fresh_entry(c, a, &id_del) {
                let _ = open_note_window(c, a, e, OpenAction::Delete, ExportFormat::Md);
            }
        })
        .with_context_data(ctx_data.clone());
    actions.push(del_act);

    let doc_title = title(&n.document);
    let mut row = QueryResult::new(if doc_title.is_empty() {
        i18n("new")
    } else {
        doc_title
    })
    .with_id(id.clone())
    .with_identity_key(format!("note:{}", id))
    .with_restore(QueryResultRestore::new().with_data(ctx_data))
    .with_subtitle(format_timestamp_ms(n.updated_at))
    .with_icon(icon())
    .with_score(n.pinned_at.unwrap_or(n.updated_at))
    .with_group(i18n(&format!("group_{}", group_key)), group_score)
    .with_preview(WoxPreview {
        preview_type: WoxPreviewType::Markdown,
        preview_data: preview_md,
        ..Default::default()
    })
    .with_actions(actions);
    row.id = id;
    row
}

#[derive(Default)]
pub struct NotePlugin;

impl WoxPlugin for NotePlugin {
    fn init(&mut self, ctx: &Context, api: &WoxApi, params: InitParams) -> PluginResult<()> {
        let list_res = api.list_data_files(ctx, ListDataFilesOption::with_prefix("attachments"));
        if !list_res.success {
            return Err(list_res.err_msg);
        }
        let attachments_root = if list_res.root_path.is_empty() {
            "attachments".to_string()
        } else if list_res.root_path.ends_with(['/', '\\']) {
            format!("{}attachments", list_res.root_path)
        } else {
            format!("{}/attachments", list_res.root_path)
        };

        STATE.with(|cell| {
            *cell.borrow_mut() = Some(NoteState {
                store: Store::new(attachments_root),
                windows: NoteWindows::new(params.platform),
            });
        });

        api.on_setting_changed(ctx, |c, a, key, _| {
            with_state(|state| {
                state.store.invalidate(Some(&key));
                let _ = state.windows.settings_changed(c, a, &mut state.store, &key);
            });
        });

        api.on_deep_link(
            ctx,
            Box::new(|c, a, args| {
                let action = args.get("action").map(|s| s.as_str()).unwrap_or("");
                if (action.is_empty() || action == "toggle")
                    && with_state(|state| state.windows.toggle(c, a).unwrap_or(false))
                {
                    return;
                }
                let entry = if action == "open" {
                    let id = args.get("id").map(|s| s.as_str()).unwrap_or("");
                    with_state(|state| state.store.get(c, a, id))
                } else if action != "new" {
                    let cur = a.get_setting(c, "currentNoteId");
                    with_state(|state| state.store.get(c, a, &cur))
                } else {
                    None
                };
                if entry.is_none() && action == "open" {
                    return;
                }
                let _ = open_note_window(
                    c,
                    a,
                    entry.unwrap_or_else(|| draft(None)),
                    OpenAction::None,
                    ExportFormat::Md,
                );
            }),
        );

        Ok(())
    }

    fn restore_query_result(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        request: RestoreQueryResultRequest,
    ) -> PluginResult<Option<QueryResult>> {
        let id = request
            .data
            .get("noteId")
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| request.identity_key.strip_prefix("note:"))
            .unwrap_or("");
        if id.is_empty() {
            return Ok(None);
        }
        if id == "new" {
            return Ok(Some(new_row(ctx, api)));
        }
        let (entry, attachments_root) = with_state(|state| {
            (
                state.store.get(ctx, api, id),
                state.store.attachments_root.clone(),
            )
        });
        let Some(entry) = entry else {
            return Ok(None);
        };
        let mut row = note_row(ctx, api, &entry, &attachments_root);
        row.group.clear();
        row.group_score = 0;
        Ok(Some(row))
    }

    fn on_manifest_tool(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        handler: &str,
        opt: InvokePluginToolHandlerOption,
    ) -> InvokePluginToolHandlerResult {
        match handler {
            "create_note" => {
                let title_arg = opt
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let text_arg = opt
                    .arguments
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let path_arg = opt
                    .arguments
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                match from_input(ctx, api, title_arg, text_arg, path_arg) {
                    Ok(doc) => {
                        if empty(&doc) {
                            return InvokePluginToolHandlerResult::err(
                                "EXECUTION_FAILED",
                                "Note content is empty",
                            );
                        }
                        let mut entry = draft(None);
                        let res = with_state(|state| {
                            let open_docs = state.windows.open_documents();
                            state
                                .store
                                .save(ctx, api, &mut entry, doc, "", false, &open_docs)
                        });
                        match res {
                            Ok(()) => {
                                let mut m = serde_json::Map::new();
                                m.insert("noteId".to_string(), json!(entry.note.id));
                                InvokePluginToolHandlerResult::ok(m)
                            }
                            Err(e) => InvokePluginToolHandlerResult::err("EXECUTION_FAILED", e),
                        }
                    }
                    Err(e) => InvokePluginToolHandlerResult::err("EXECUTION_FAILED", e),
                }
            }
            "open_note" => {
                let note_id = opt
                    .arguments
                    .get("noteId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let entry = with_state(|state| state.store.get(ctx, api, note_id));
                let Some(entry) = entry else {
                    return InvokePluginToolHandlerResult {
                        output: None,
                        error: Some(PluginToolError {
                            code: "NOTE_NOT_FOUND".to_string(),
                            message: "Note not found".to_string(),
                        }),
                    };
                };
                match open_note_window(ctx, api, entry, OpenAction::None, ExportFormat::Md) {
                    Ok(()) => InvokePluginToolHandlerResult::ok(serde_json::Map::new()),
                    Err(e) => InvokePluginToolHandlerResult::err("EXECUTION_FAILED", e),
                }
            }
            "preview_note_imports" => {
                let items: Vec<ImportCandidate> = match opt
                    .arguments
                    .get("items")
                    .cloned()
                    .ok_or_else(|| "Missing items".to_string())
                    .and_then(|v| serde_json::from_value(v).map_err(|e| e.to_string()))
                {
                    Ok(v) => v,
                    Err(e) => return InvokePluginToolHandlerResult::err("EXECUTION_FAILED", e),
                };
                let notes = match with_state(|state| state.store.notes(ctx, api, true)) {
                    Ok(n) => n,
                    Err(e) => return InvokePluginToolHandlerResult::err("EXECUTION_FAILED", e),
                };
                let lookup = ImportLookup::new(&notes);
                let statuses: Vec<&'static str> = items.iter().map(|i| lookup.check(i)).collect();
                let mut m = serde_json::Map::new();
                m.insert("statuses".to_string(), json!(statuses));
                InvokePluginToolHandlerResult::ok(m)
            }
            "import_note" => {
                let args: ImportNoteArgs =
                    match serde_json::from_value(Value::Object(opt.arguments)) {
                        Ok(v) => v,
                        Err(e) => {
                            return InvokePluginToolHandlerResult::err(
                                "EXECUTION_FAILED",
                                e.to_string(),
                            )
                        }
                    };
                let res = with_state(|state| {
                    let open_docs = state.windows.open_documents();
                    import_note(ctx, api, &mut state.store, args, &open_docs)
                });
                match res {
                    Ok(status) => {
                        let mut m = serde_json::Map::new();
                        m.insert("status".to_string(), json!(status));
                        InvokePluginToolHandlerResult::ok(m)
                    }
                    Err(e) => InvokePluginToolHandlerResult::err("EXECUTION_FAILED", e),
                }
            }
            _ => InvokePluginToolHandlerResult::err(
                "TOOL_NOT_FOUND",
                format!("unhandled manifest tool handler: {handler}"),
            ),
        }
    }

    fn on_manifest_result_action(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        handler: &str,
        subject: ResultActionContext,
    ) {
        if handler == "save_to_notes" {
            let p = &subject.payload;
            let text = if !p.text.is_empty() {
                p.text.as_str()
            } else {
                p.url.as_str()
            };
            let _ = save_capture(ctx, api, &p.title, text, &p.path);
        }
    }

    fn query(&mut self, ctx: &Context, api: &WoxApi, query: Query) -> PluginResult<QueryResponse> {
        if query.query_type == QueryType::Selection {
            let mut text = String::new();
            let mut path = String::new();
            if query.selection.selection_type == "text" {
                text = query.selection.text.clone();
                let candidate = text.trim();
                if candidate.is_empty() {
                    return Ok(QueryResponse::from_results(vec![]));
                }
                let stat = api.stat_path(ctx, StatPathOption::new(candidate));
                if stat.success && stat.exists {
                    path = candidate.to_string();
                    text.clear();
                }
            } else if query.selection.selection_type == "file"
                && query.selection.file_paths.len() == 1
            {
                path = query.selection.file_paths[0].clone();
            } else {
                return Ok(QueryResponse::from_results(vec![]));
            }
            let act = api.action(ctx, i18n("action_save"), move |c, a, _| {
                let _ = save_capture(c, a, "", &text, &path);
            });
            return Ok(QueryResponse::from_results(vec![QueryResult::new(i18n("action_save"))
                .with_icon(icon())
                .with_actions(vec![act])]));
        }

        if query.command == "new" {
            return Ok(QueryResponse::from_results(vec![new_row(ctx, api)]));
        }

        let search = query.search.trim().to_lowercase();
        let (notes, scores, attachments_root) = with_state(|state| {
            let all_notes = state
                .store
                .notes(ctx, api, false)?
                .into_iter()
                .filter(|e| !empty(&e.note.document))
                .collect::<Vec<_>>();
            let scores = if search.is_empty() {
                None
            } else {
                Some(state.store.match_notes(ctx, api, &all_notes, &search, None))
            };
            Ok::<_, String>((all_notes, scores, state.store.attachments_root.clone()))
        })?;

        let mut results: Vec<QueryResult> = notes
            .iter()
            .filter(|e| scores.as_ref().is_none_or(|s| s.contains_key(&e.note.id)))
            .map(|e| {
                let mut row = note_row(ctx, api, e, &attachments_root);
                if let Some(s) = scores.as_ref().and_then(|map| map.get(&e.note.id)) {
                    row.score = *s;
                }
                row
            })
            .collect();

        if results.is_empty() {
            let mut empty_row = new_row(ctx, api);
            empty_row.title = i18n("no_results");
            empty_row.sub_title = i18n("no_results_subtitle");
            empty_row.identity_key.clear();
            empty_row.restore = None;
            results.push(empty_row);
        }
        Ok(QueryResponse::from_results(results))
    }

    fn get_widget_snapshots(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        option: GetWidgetSnapshotsOption,
    ) -> PluginResult<GetWidgetSnapshotsResult> {
        widget::snapshots(ctx, api, option)
    }

    fn run_widget_action(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        option: RunWidgetActionOption,
    ) -> PluginResult<RunWidgetActionResult> {
        widget::widget_action(ctx, api, option)
    }
}

export_wox_plugin!(NotePlugin);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{from_markdown, html, markdown, plain, title, Cell, Span};
    use crate::import::{sha256_hex, ImportCandidate, ImportLookup};
    use crate::sidebar::sidebar_rows;
    use crate::storage::{Group, Note, Placement};

    #[test]
    fn markdown_roundtrip_and_unicode_spans() {
        let md = "# 标题 🚀\n\nHello **世界** and `code` [link](https://example.com)\n\n- [x] Done\n\n---\n\n```rust\nfn main() {}\n```";
        let doc = from_markdown(md);
        assert_eq!(title(&doc), "标题 🚀");
        assert!(!empty(&doc));

        // Verify Unicode scalar offsets for "Hello 世界"
        let para = &doc.blocks[1];
        assert_eq!(para.block_type, "paragraph");
        let text = para.text.as_deref().unwrap();
        assert!(text.starts_with("Hello 世界"));
        let spans = para.spans.as_ref().unwrap();
        assert_eq!(spans[0].start, 6);
        assert_eq!(spans[0].end, 8);
        assert_eq!(spans[0].bold, Some(true));

        let exported_md = markdown(&doc, None);
        assert!(exported_md.contains("# 标题 🚀"));
        assert!(exported_md.contains("- [x] Done"));
        assert!(exported_md.contains("```\nfn main() {}\n```"));

        let exported_html = html(&doc, None);
        assert!(exported_html.contains("Content-Security-Policy"));
        assert!(exported_html.contains("<strong>世界</strong>"));
        assert!(exported_html.contains("data-task=\"true\" data-checked=\"true\""));
    }

    #[test]
    fn sidebar_rows_handles_groups_search_and_orphans() {
        let mut groups = HashMap::new();
        groups.insert(
            "g1".to_string(),
            Group {
                id: "g1".to_string(),
                name: "Work".to_string(),
                parent_id: String::new(),
                order: 1,
                deleted: None,
            },
        );
        let mut placements = HashMap::new();
        placements.insert(
            "n1".to_string(),
            Placement {
                note_id: "n1".to_string(),
                parent_id: "g1".to_string(),
                order: 1,
            },
        );
        placements.insert(
            "n2".to_string(),
            Placement {
                note_id: "n2".to_string(),
                parent_id: "missing-group".to_string(),
                order: 2,
            },
        );
        let notes = vec![
            Entry {
                note: Note {
                    id: "n1".to_string(),
                    document: from_markdown("# Sprint Plan"),
                    updated_at: 100,
                    ..Default::default()
                },
                raw: None,
            },
            Entry {
                note: Note {
                    id: "n2".to_string(),
                    document: from_markdown("# Orphan Note"),
                    updated_at: 200,
                    ..Default::default()
                },
                raw: None,
            },
        ];

        let mut expanded = HashMap::new();
        expanded.insert("g1".to_string(), true);

        let rows = sidebar_rows(&notes, &groups, &placements, &expanded, "", None);
        assert_eq!(rows.len(), 3);
        assert!(rows[0].group && rows[0].id == "g1");
        assert!(!rows[1].group && rows[1].id == "n1" && rows[1].depth == 1);
        assert!(!rows[2].group && rows[2].id == "n2" && rows[2].depth == 0);

        let filtered = sidebar_rows(&notes, &groups, &placements, &expanded, "sprint", None);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "n1");
    }

    #[test]
    fn import_lookup_detects_new_exists_and_conflict() {
        let doc = from_markdown("# My Note\n\nBody line");
        let entry = Entry {
            note: Note {
                id: "n1".to_string(),
                document: doc.clone(),
                import_fingerprint: Some("fp-1".to_string()),
                ..Default::default()
            },
            raw: None,
        };
        let lookup = ImportLookup::new(&[entry]);

        let body_hash = sha256_hex(&crate::import::import_body(&doc));
        let title_hash = sha256_hex(&title(&doc));
        assert_eq!(
            lookup.check(&ImportCandidate {
                fingerprint: "fp-1".to_string(),
                title_hash: title_hash.clone(),
                body_hash: body_hash.clone(),
            }),
            "exists"
        );
        assert_eq!(
            lookup.check(&ImportCandidate {
                fingerprint: "fp-1".to_string(),
                title_hash: title_hash.clone(),
                body_hash: sha256_hex("Changed"),
            }),
            "conflict"
        );
        assert_eq!(
            lookup.check(&ImportCandidate {
                fingerprint: "fp-2".to_string(),
                title_hash,
                body_hash,
            }),
            "exists"
        );
        assert_eq!(
            lookup.check(&ImportCandidate {
                fingerprint: "fp-3".to_string(),
                title_hash: sha256_hex("Other"),
                body_hash: sha256_hex("Other body"),
            }),
            "new"
        );
    }

    #[test]
    fn plain_text_includes_tables() {
        let doc = from_markdown("| A | B |\n| --- | --- |\n| 1 | 2 |");
        let p = plain(&doc);
        assert!(p.contains("A\tB"));
        assert!(p.contains("1\t2"));
        let _ = Cell::default();
        let _ = Span::default();
    }

    #[test]
    fn file_attachment_block_round_trips_and_exports() {
        let doc = from_markdown("[report.pdf](notes-file:abc123.pdf?size=4096)");
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.blocks[0].block_type, "file");
        assert_eq!(
            doc.blocks[0].file,
            Some(crate::document::AttachmentFile {
                id: "abc123.pdf".to_string(),
                file_name: Some("report.pdf".to_string()),
                size: Some(4096),
            })
        );
        assert!(!empty(&doc));
        assert_eq!(plain(&doc), "report.pdf");
        assert_eq!(crate::document::export_text(&doc), "report.pdf");
        assert_eq!(
            markdown(&doc, None),
            "[report.pdf](notes-file:abc123.pdf?size=4096)"
        );
        assert_eq!(
            markdown(&doc, Some(&|id| format!("file:///tmp/{}", id))),
            "[report.pdf](file:///tmp/abc123.pdf)"
        );
        let rendered = html(&doc, Some(&|id| format!("file:///tmp/{}", id)));
        assert!(rendered.contains("data-notes-file=\"abc123.pdf\""));
        assert!(rendered.contains("data-notes-file-size=\"4096\""));
        assert!(rendered.contains("href=\"file:///tmp/abc123.pdf\""));
    }
}
