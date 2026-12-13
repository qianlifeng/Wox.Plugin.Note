use crate::document::{empty, title};
use crate::storage::{draft, Entry};
use crate::util::format_timestamp_ms;
use crate::windows::{ExportFormat, OpenAction};
use crate::{fresh_entry, open_note_window, with_state};
use wox_plugin::{
    Context, GetWidgetSnapshotsOption, GetWidgetSnapshotsResult, PluginResult,
    RunWidgetActionOption, RunWidgetActionResult, WidgetAction, WidgetEmptyState, WidgetItem,
    WidgetSnapshot, WoxApi,
};

pub const RECENT_NOTES_WIDGET_ID: &str = "recent-notes";
const ACTION_NEW: &str = "new";
const MAX_ITEMS: usize = 12;

fn build_notes_card(notes: &[Entry], pinned_only: bool, open_label: &str) -> WidgetSnapshot {
    let mut visible: Vec<&Entry> = notes
        .iter()
        .filter(|e| !empty(&e.note.document))
        .filter(|e| !pinned_only || e.note.pinned_at.unwrap_or(0) > 0)
        .collect();
    visible.sort_by(|a, b| {
        let a_pinned = a.note.pinned_at.unwrap_or(0);
        let b_pinned = b.note.pinned_at.unwrap_or(0);
        (b_pinned > 0)
            .cmp(&(a_pinned > 0))
            .then_with(|| b_pinned.cmp(&a_pinned))
            .then_with(|| b.note.updated_at.cmp(&a.note.updated_at))
    });

    let mut items = Vec::new();
    let mut actions = vec![WidgetAction {
        id: ACTION_NEW.into(),
        title: "i18n:plugin_notes_action_new".into(),
        ..Default::default()
    }];

    for entry in visible.into_iter().take(MAX_ITEMS) {
        let n = &entry.note;
        let doc_title = title(&n.document);
        let display_title = if doc_title.is_empty() {
            "i18n:note_untitled".to_string()
        } else {
            doc_title.clone()
        };
        let action_id = format!("open/{}", n.id);
        let is_pinned = n.pinned_at.unwrap_or(0) > 0;

        items.push(WidgetItem {
            id: n.id.clone(),
            title: display_title.clone(),
            subtitle: Some(format_timestamp_ms(n.updated_at)),
            accessory: (!pinned_only && is_pinned).then(|| "★".to_string()),
            action_id: Some(action_id.clone()),
            ..Default::default()
        });
        let label_title = if doc_title.is_empty() {
            "Untitled note"
        } else {
            doc_title.as_str()
        };
        actions.push(WidgetAction {
            id: action_id,
            title: open_label.replace("{title}", label_title),
            toolbar_title: Some("i18n:plugin_notes_action_open".into()),
            search_aliases: Some(vec![format!("Open {label_title}")]),
        });
    }

    WidgetSnapshot {
        items: Some(items),
        actions: Some(actions),
        card_action_ids: Some(vec![ACTION_NEW.into()]),
        empty_state: Some(WidgetEmptyState {
            title: if pinned_only {
                "i18n:plugin_notes_widget_empty_pinned".into()
            } else {
                "i18n:plugin_notes_widget_empty".into()
            },
            subtitle: Some("i18n:plugin_notes_widget_empty_subtitle".into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub(crate) fn snapshots(
    ctx: &Context,
    api: &WoxApi,
    option: GetWidgetSnapshotsOption,
) -> PluginResult<GetWidgetSnapshotsResult> {
    let requests: Vec<_> = option
        .instances
        .into_iter()
        .filter(|r| r.widget_id == RECENT_NOTES_WIDGET_ID)
        .collect();
    if requests.is_empty() {
        return Ok(GetWidgetSnapshotsResult::default());
    }

    let notes = with_state(|state| state.store.notes(ctx, api, false))?;
    let open_label = {
        let val = api.get_translation(ctx, "plugin_notes_widget_open_note");
        if val.is_empty() || val == "plugin_notes_widget_open_note" {
            "Open {title}".to_string()
        } else {
            val
        }
    };

    let all_card = requests
        .iter()
        .any(|r| r.settings.get("filter").map(String::as_str) != Some("pinned"))
        .then(|| build_notes_card(&notes, false, &open_label));
    let pinned_card = requests
        .iter()
        .any(|r| r.settings.get("filter").map(String::as_str) == Some("pinned"))
        .then(|| build_notes_card(&notes, true, &open_label));

    let snapshots = requests
        .into_iter()
        .filter_map(|req| {
            let pinned_only = req.settings.get("filter").map(String::as_str) == Some("pinned");
            let card = if pinned_only {
                pinned_card.as_ref()
            } else {
                all_card.as_ref()
            }?;
            Some(WidgetSnapshot {
                instance_id: req.instance_id,
                ..card.clone()
            })
        })
        .collect();

    Ok(GetWidgetSnapshotsResult { snapshots })
}

pub(crate) fn widget_action(
    ctx: &Context,
    api: &WoxApi,
    option: RunWidgetActionOption,
) -> PluginResult<RunWidgetActionResult> {
    if option.widget_id != RECENT_NOTES_WIDGET_ID {
        return Ok(RunWidgetActionResult { success: false });
    }
    if option.action_id == ACTION_NEW {
        let ok =
            open_note_window(ctx, api, draft(None), OpenAction::None, ExportFormat::Md).is_ok();
        return Ok(RunWidgetActionResult { success: ok });
    }
    if let Some(id) = option.action_id.strip_prefix("open/") {
        if let Ok(entry) = fresh_entry(ctx, api, id) {
            let ok = open_note_window(ctx, api, entry, OpenAction::None, ExportFormat::Md).is_ok();
            return Ok(RunWidgetActionResult { success: ok });
        }
    }
    Ok(RunWidgetActionResult { success: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::from_markdown;
    use crate::storage::Note;

    fn make_entry(id: &str, md: &str, updated_at: i64, pinned_at: Option<i64>) -> Entry {
        Entry {
            note: Note {
                id: id.into(),
                document: from_markdown(md),
                created_at: updated_at,
                updated_at,
                pinned_at,
                ..Default::default()
            },
            raw: None,
        }
    }

    #[test]
    fn sorts_pinned_first_and_filters_pinned_only() {
        let notes = vec![
            make_entry("n1", "# Older", 1_000, None),
            make_entry("n2", "# Pinned", 500, Some(900)),
            make_entry("n3", "# Newer", 2_000, None),
        ];

        let all = build_notes_card(&notes, false, "Open {title}");
        let ids: Vec<&str> = all
            .items
            .as_ref()
            .unwrap()
            .iter()
            .map(|i| i.id.as_str())
            .collect();
        assert_eq!(ids, vec!["n2", "n3", "n1"]);
        assert_eq!(
            all.items.as_ref().unwrap()[0].accessory.as_deref(),
            Some("★")
        );
        assert_eq!(
            all.card_action_ids.as_deref(),
            Some(&[ACTION_NEW.to_string()][..])
        );

        let pinned = build_notes_card(&notes, true, "Open {title}");
        let pinned_items = pinned.items.unwrap();
        assert_eq!(pinned_items.len(), 1);
        assert_eq!(pinned_items[0].id, "n2");
        assert!(pinned_items[0].accessory.is_none());
    }
}
