import type { Context, PluginWindow, WindowEvent } from "@wox-launcher/wox-plugin"
import { extname, isAbsolute, join } from "node:path"
import { writeFile } from "node:fs/promises"
import { pathToFileURL } from "node:url"
import { execFile } from "node:child_process"
import { dropRow } from "./organization"
import type { Position } from "./organization"
import { sidebarRows } from "./sidebar"
import { draft, groupPath, noteLink, Store } from "./storage"
import type { Entry } from "./storage"
import { empty, exportText, html, markdown, title } from "./document"
import type { Document } from "./document"

type Panel = "" | "browse" | "move"
type OpenAction = Panel | "export" | "delete"
export type Format = "md" | "html" | "txt"
type Bounds = { X: number; Y: number; Width: number; Height: number; DisplayID?: string }
type NotePluginWindow = PluginWindow & {
  GetBounds(ctx: Context, o: Record<string, never>): Promise<{ Success: boolean; Bounds?: Bounds; RestoreBounds?: Bounds; ErrMsg?: string }>
  SaveFile(ctx: Context, o: { Title: string; DefaultFileName: string; Extension: string }): Promise<{ Success: boolean; Path?: string; Cancelled?: boolean; ErrMsg?: string }>
}

type Node = { type: string; key?: string; props?: Record<string, unknown>; children?: Node[] }
const handler = (name: string) => ({ $handler: name })
const btn = (label: string, id: string): Node => ({ type: "button", key: id, props: { label, variant: "text", onPress: handler(id) } })
const field = (id: string, placeholder: string, onSubmit: string, value = ""): Node => ({
  type: "text-field",
  key: id,
  props: { value, placeholder, onChange: handler(id), onSubmit: handler(onSubmit) }
})

const action = (label: string, id: string, icon?: string, iconColor?: string) => ({ label, icon, iconColor, onPress: handler(id) })
const iconButton = (label: string, icon: string, key: string, size = 32): Node => ({
  type: "icon-button",
  key,
  props: { label, tooltip: label, icon, iconColorMode: "tint", onPress: handler(key), style: { width: size, height: size, color: "$textSecondary" } }
})
const glyph = (icon: string, size: number): Node => ({ type: "image", props: { icon, iconColorMode: "tint", style: { width: size, height: size, color: "$textSecondary" } } })
const text = (value: string): Node => ({ type: "text", props: { text: value, style: { fontSize: 13, maxLines: 1 } } })

export class NoteWindows {
  private readonly openWindows = new Map<string, NoteWindow>()
  private readonly creating = new Map<string, Promise<void>>()
  constructor(
    readonly store: Store,
    readonly attachments: string
  ) {
    store.openDocuments = () => [...this.openWindows.values()].flatMap(w => w.unsavedDocuments())
  }

  async toggle(ctx: Context) {
    const sessions = [...this.openWindows.values()]
    if (!sessions.length) return false
    if (sessions.some(w => w.visible)) await Promise.all(sessions.filter(w => w.visible).map(w => w.hide(ctx)))
    else {
      const active = this.openWindows.get(await this.store.api.GetSetting(ctx, "currentNoteId"))
      for (const w of sessions) if (w !== active) await w.show(ctx, "", "md")
      if (active) await active.show(ctx, "", "md")
    }
    return true
  }
  async open(ctx: Context, entry: Entry, panel: OpenAction = "", format: Format = "md") {
    const id = entry.note.id
    const pending = this.creating.get(id)
    if (pending) await pending
    const previous = this.openWindows.get(id)
    if (previous) {
      await previous.show(ctx, panel, format)
      return
    }
    const session = new NoteWindow(this, entry)
    const opening = session.create(ctx, panel, format)
    this.creating.set(id, opening)
    try {
      await opening
    } finally {
      this.creating.delete(id)
    }
  }
  async settingsChanged(ctx: Context, key: string) {
    if (!/^(note|group|placement):/.test(key)) return
    await Promise.all([...this.openWindows.values()].map(w => w.settingsChanged(ctx, key)))
  }
  async focusExisting(ctx: Context, id: string) {
    const pending = this.creating.get(id)
    if (pending) await pending
    const window = this.openWindows.get(id)
    if (!window) return false
    await window.show(ctx, "", "md")
    return true
  }
  track(id: string, session: NoteWindow) {
    this.openWindows.set(id, session)
  }
  forget(id: string, session: NoteWindow) {
    if (this.openWindows.get(id) === session) this.openWindows.delete(id)
  }
}

class NoteWindow {
  private window?: NotePluginWindow
  private panel: Panel = ""
  private sequence = 0
  private queue: Promise<void> = Promise.resolve()
  private minimumWidth = 0
  private pinned = true
  private search = ""
  private parent = ""
  private groupName = ""
  private shown = 80
  private editingGroup = ""
  private movingGroup = ""
  private expanded: Record<string, boolean> = {}
  private pending?: Document
  private timer?: ReturnType<typeof setTimeout>
  private editorKey: string
  private mountedEditorKey = ""
  visible = false
  private deletion?: { kind: "note" | "group"; id: string; name: string; token: number }
  private deletionSequence = 0
  private searchIndex = 0
  private searchIDs: string[] = []
  private treeRows: { key: string; parent: string; expanded?: boolean }[] = []
  private sidebarOffset = 0
  private searchNavigating = false
  private autoFrame?: { Width: number; Height: number }
  private zoom = 1
  private previousEditor?: { key: string; entry: Entry }
  private remoteDelete = false
  private revision = 0
  private changedKeys = new Set<string>()
  private sidebarOpen = true
  private formatVisible = true
  private sourceMode = false
  private creatingGroup = false
  private selectedGroup = ""
  private draftParent = ""
  private labels: Record<string, string> = {}
  constructor(
    private readonly owner: NoteWindows,
    private entry: Entry,
    private recovery?: Document
  ) {
    this.editorKey = entry.note.id
  }
  unsavedDocuments() {
    return [this.pending, this.recovery].filter((d): d is Document => !!d && !this.deleted)
  }
  async hide(ctx: Context) {
    const hidden = await this.window?.Hide(ctx, {})
    if (hidden && !hidden.Success) throw Error(hidden.ErrMsg)
    this.visible = false
  }
  private get api() {
    return this.owner.store.api
  }
  private async pref(ctx: Context, key: string, current: string) {
    const id = this.entry.note.id
    return (await this.api.GetSetting(ctx, key + ":" + id)) || (id === current ? await this.api.GetSetting(ctx, key) : "")
  }
  private requestDeletion(kind: "note" | "group", id: string, name: string) {
    this.deletion = { kind, id, name, token: ++this.deletionSequence }
  }
  async create(ctx: Context, panel: OpenAction, format: Format) {
    this.panel = panel === "delete" || panel === "export" ? "" : panel
    if (panel === "delete") this.requestDeletion("note", this.entry.note.id, title(this.entry.note.document))
    const keys = [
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
      "note_save_error"
    ]
    await Promise.all(
      keys.map(async k => {
        this.labels[k] = await this.api.GetTranslation(ctx, k)
      })
    )
    const current = await this.api.GetSetting(ctx, "currentNoteId")
    this.sidebarOffset = Math.max(0, Number(await this.api.GetSetting(ctx, "sidebar.scroll")) || 0)
    this.sidebarOpen = (await this.api.GetSetting(ctx, "sidebar.open")) !== "0"
    if (!this.panel && this.sidebarOpen) this.panel = "browse"
    try {
      const saved = JSON.parse((await this.api.GetSetting(ctx, "sidebar.expanded")) || "{}")
      this.expanded = Array.isArray(saved) ? Object.fromEntries(saved.map((id: string) => [id, true])) : saved || {}
    } catch {
      /* Invalid presentation preferences do not hide notes. */
    }
    const placement = await this.api.GetSetting(ctx, "placement:" + this.entry.note.id)
    if (placement) {
      try {
        this.parent = JSON.parse(placement).parentId || ""
      } catch {
        /* Keep notes with malformed placements reachable. */
      }
    }
    this.zoom = parseZoom(await this.pref(ctx, "zoom", current))
    this.pinned = (await this.pref(ctx, "windowPinned", current)) !== "0"
    let bounds: Partial<Bounds> = {}
    try {
      bounds = JSON.parse((await this.pref(ctx, "windowBounds", current)) || "{}") || {}
    } catch {
      /* Use the default size for obsolete geometry. */
    }
    const minimumWidth = this.panel ? 716 : 460
    this.minimumWidth = minimumWidth
    const hasBounds = [bounds.X, bounds.Y, bounds.Width, bounds.Height].every(Number.isFinite) && bounds.Width! > 0 && bounds.Width! <= 16384 && bounds.Height! > 0 && bounds.Height! <= 16384
    const maximized = (await this.pref(ctx, "windowMaximized", current)) === "1"
    const initialHeight = hasBounds ? bounds.Height! : documentHeight(this.entry.note.document)
    if (!hasBounds && !maximized) this.autoFrame = { Width: minimumWidth, Height: initialHeight }
    const geometry = { Maximized: maximized, MinWidth: minimumWidth, MinHeight: 240, ...(hasBounds ? { Bounds: bounds as Bounds } : {}) }
    const key = this.editorKey
    const created = await this.api.CreateWindow(ctx, {
      Window: {
        Title: title(this.entry.note.document) || this.labels.plugin_notes_plugin_name,
        ...geometry,
        Width: Math.max(minimumWidth, Math.min(bounds.Width || minimumWidth, 1800)),
        Height: initialHeight,
        Topmost: this.pinned,
        Presentation: "window",
        Anchor: "center",
        OffsetY: 0,
        Movable: true,
        Focusable: true,
        Resizable: true,
        Closable: true
      },
      Content: { Type: "woxview", Data: await this.content(ctx, true) },
      OnEvent: (c, e) => this.event(c, e)
    })
    if (!created.Success || !created.Window) throw Error(created.ErrMsg || "Cannot create note window")
    this.mountedEditorKey = key
    this.window = created.Window as NotePluginWindow
    this.owner.track(this.entry.note.id, this)
    try {
      const shown = await this.window.Show(ctx, { Activate: true })
      if (!shown.Success) throw Error(shown.ErrMsg)
      this.visible = true
      await this.owner.store.apply(ctx, [{ Key: "currentNoteId", Value: this.entry.note.id, IsLocal: true }])
    } catch (error) {
      await this.window.Close(ctx, {})
      throw error
    }
    if (panel === "export") await this.exportFile(ctx, format)
  }
  async show(ctx: Context, panel: OpenAction, format: Format) {
    if (panel && panel !== "export") {
      if (panel === "delete") this.requestDeletion("note", this.entry.note.id, title(this.entry.note.document))
      else {
        this.panel = panel
        this.deletion = undefined
      }
      await this.render(ctx)
    }
    const shown = await this.window?.Show(ctx, { Activate: true })
    if (shown && !shown.Success) throw Error(shown.ErrMsg)
    this.visible = true
    if (panel === "export") await this.exportFile(ctx, format)
  }
  private async content(ctx: Context, includeDocument = true): Promise<string> {
    const l = this.labels
    const shortcut = process.platform === "darwin" ? "Cmd" : "Ctrl"
    const displayed = this.recovery || this.entry.note.document
    const menu = iconButton(l.note_menu, "control.menu", "menu")
    delete menu.props!.onPress
    menu.props!.menuOnPress = true
    menu.props!.contextMenu = [
      action((this.sourceMode ? l.note_view_rich : l.note_view_markdown) + " (" + shortcut + "+E)", "source", this.sourceMode ? "control.article" : "control.code"),
      action(l.plugin_notes_action_copy_link, "copyLink", "control.link"),
      action(l.note_move, "move", "control.folder-move"),
      action(l.plugin_notes_action_export_markdown, "export/md", "control.markdown"),
      action(l.plugin_notes_action_export_text, "export/txt", "control.document"),
      action(l.plugin_notes_action_export_html, "export/html", "control.code"),
      action(l.plugin_notes_action_delete, "delete", "control.delete", "$error")
    ]
    const titlebar: Node = {
      type: "window-titlebar",
      key: "titlebar",
      props: { title: title(displayed) || l.plugin_notes_plugin_name },
      children: [
        {
          type: "row",
          key: "leading",
          props: { style: { width: 36, alignItems: "center" } },
          children: [iconButton(l.note_browse, this.panel ? "control.sidebar-open" : "control.sidebar", "browse", 36)]
        },
        {
          type: "row",
          key: "trailing",
          props: { style: { width: 134, gap: 2, alignItems: "center" } },
          children: [
            iconButton(this.pinned ? l.note_unpin : l.note_topmost, this.pinned ? "control.pin-filled" : "control.pin", "topmost"),
            iconButton(l.note_toggle_toolbar, this.formatVisible ? "control.toolbar-toggle" : "control.toolbar-hidden", "format"),
            iconButton(l.plugin_notes_action_new, "control.add", "new"),
            menu
          ]
        }
      ]
    }
    const body: Node[] = []
    if (this.panel) {
      const tree = await this.owner.store.tree(ctx)
      const groups = [...tree.groups.values()].filter(g => !g.deleted)
      const expanded = groups.some(g => this.expanded[g.id])
      const navigation: Node[] = []
      const choices: Node[] = []
      if (this.panel === "browse") {
        navigation.push({
          type: "row",
          key: "organize",
          props: { style: { height: 32, alignItems: "center", justifyContent: "end" } },
          children: [
            iconButton(l.note_new_group, "control.folder-open", "createGroup", 28),
            iconButton(l.plugin_notes_action_new, "control.add", "sidebarNew", 28),
            iconButton(l.note_toggle_groups, expanded ? "control.collapse-all" : "control.expand-all", "toggleAll", 28)
          ]
        })
        if (this.creatingGroup || this.editingGroup)
          navigation.push(field("groupName", this.editingGroup ? l.note_group_rename : l.note_new_group, this.editingGroup ? "renameGroup" : "createGroupSubmit", this.groupName))
        const search = field("search", l.note_search_hint.replace("%s", shortcut + "+P"), "searchOpen", this.search)
        search.props!.shortcuts = [
          { key: "down", onPress: handler("searchNext") },
          { key: "up", onPress: handler("searchPrev") },
          { key: "escape", onPress: handler("searchEscape") }
        ]
        search.props!.style = { height: 32, borderRadius: 8, borderColor: "#00000000", backgroundColor: { light: "#0000000d", dark: "#ffffff0f" } }
        navigation.push(search)
        const notes = await this.owner.store.notes(ctx)
        const scores = this.search.trim() ? await this.owner.store.match(ctx, notes, this.search.trim(), e => groupPath(tree.placements.get(e.note.id)?.parentId || "", tree.groups)) : undefined
        const rows = sidebarRows(notes, tree.groups, tree.placements, this.expanded, this.search, scores)
        this.searchIDs = rows.filter(r => !r.group).map(r => r.id)
        this.searchIndex = Math.min(this.searchIndex, Math.max(0, this.searchIDs.length - 1))
        const pinned = new Set(notes.filter(e => e.note.pinnedAt).map(e => e.note.id))
        const noteMenu = (id: string) => [
          action(pinned.has(id) ? l.plugin_notes_action_remove_favorite : l.plugin_notes_action_add_favorite, "pin/" + id, pinned.has(id) ? "action.unstar" : "action.star"),
          action(l.plugin_notes_action_delete, "deleteNote/" + id, "control.delete", "$error")
        ]
        const treeShortcuts = ["up", "down", "left", "right"].map(key => ({ key, onPress: handler("tree/" + key) }))
        this.treeRows = []
        const favorites = this.search.trim() ? [] : notes.filter(e => e.note.pinnedAt)
        if (favorites.length) {
          choices.push(text(l.plugin_notes_group_favorites))
          for (const { note } of favorites.slice(0, this.shown)) {
            const label = title(note.document)
            this.treeRows.push({ key: "favorite/" + note.id, parent: "" })
            choices.push({
              type: "row",
              key: "favorite/" + note.id,
              props: {
                label,
                tooltip: label,
                tooltipOnlyWhenTruncated: true,
                shortcuts: treeShortcuts,
                contextMenu: noteMenu(note.id),
                onPress: handler("open/" + note.id),
                style: { height: 38, alignItems: "center", gap: 6 }
              },
              children: [glyph("control.pin", 14), text(label)]
            })
          }
          choices.push(text(l.note_all))
        }
        for (const item of rows.slice(0, this.shown)) {
          const id = (item.group ? "expand/" : "open/") + item.id
          this.treeRows.push({ key: id, parent: item.parent, ...(item.group ? { expanded: !!item.expanded } : {}) })
          const selected = this.searchNavigating
            ? !item.group && this.searchIDs[this.searchIndex] === item.id
            : item.group
              ? item.id === this.selectedGroup
              : !this.selectedGroup && item.id === this.entry.note.id
          choices.push({
            type: "column",
            key: id,
            props: {
              label: item.label,
              onPress: handler(id),
              tooltip: item.label,
              tooltipOnlyWhenTruncated: true,
              shortcuts: treeShortcuts,
              ...(!this.search.trim()
                ? {
                    dragType: item.group ? "group" : "note",
                    dropTarget: {
                      accept: item.group
                        ? [
                            { type: "group", positions: ["before", "inside", "after"] },
                            { type: "note", positions: ["inside"] }
                          ]
                        : [{ type: "note", positions: ["before", "after"] }],
                      ...(item.group && !item.expanded ? { onHoverInside: handler("hover/" + item.id) } : {}),
                      onDrop: handler("drop/" + id)
                    }
                  }
                : {}),
              contextMenu: item.group
                ? [
                    action(l.plugin_notes_action_new, "newIn/" + item.id, "control.document-add"),
                    action(l.note_new_group, "newGroupIn/" + item.id, "control.folder-add"),
                    action(l.note_group_rename, "rename/" + item.id, "control.edit"),
                    action(l.note_group_move, "relocate/" + item.id, "control.folder-move"),
                    action(l.note_group_remove, "remove/" + item.id, "control.delete", "$error")
                  ]
                : noteMenu(item.id),
              style: {
                height: 38,
                width: 224,
                padding: { left: 8 + Math.min(item.depth, 7) * 14, right: 6 },
                justifyContent: "center",
                borderRadius: 5,
                ...(selected ? { backgroundColor: "$selected" } : {})
              },
              hoverStyle: { backgroundColor: "$hover" },
              focusStyle: { borderColor: "$focus", borderWidth: 1 }
            },
            children: [
              {
                type: "row",
                props: { style: { gap: 6, alignItems: "center" } },
                children: [...(item.group ? [glyph(item.expanded ? "control.chevron-down" : "control.chevron-right", 12), glyph("control.folder-open", 16)] : []), text(item.label)]
              }
            ]
          })
        }
        if (rows.length > this.shown) choices.push(btn(l.note_more, "more"))
      } else {
        navigation.push(iconButton(l.note_close, "control.chevron-right", "dismiss", 28))
        navigation.push(field("groupName", l.note_new_group, "newGroup", this.groupName))
        choices.push(btn(l.note_root, "group/root"))
        for (const g of groups
          .filter(g => g.id !== this.movingGroup)
          .sort((a, b) => a.order - b.order || a.name.localeCompare(b.name))
          .slice(0, this.shown))
          choices.push(btn(groupPath(g.id, tree.groups) || g.name, "group/" + g.id))
        if (groups.length > this.shown) choices.push(btn(l.note_more, "more"))
      }
      navigation.push({
        type: "scroll",
        key: this.panel === "browse" && !this.search.trim() ? "tree-scroll" : "filtered-scroll",
        props: {
          style: { flex: 1 },
          ...(this.panel === "browse" && !this.search.trim()
            ? {
                initialOffset: this.sidebarOffset,
                onOffsetChange: handler("treeOffset"),
                dragAutoScroll: true,
                dropTarget: { accept: [{ type: "note" }, { type: "group" }], onDrop: handler("drop/root") }
              }
            : {})
        },
        children: [{ type: "column", props: { style: { alignItems: "stretch" } }, children: choices }]
      })
      body.push({
        type: "column",
        key: "sidebar",
        props: {
          style: {
            width: 240,
            margin: 8,
            padding: 8,
            gap: 8,
            alignItems: "stretch",
            borderRadius: 12,
            borderWidth: 1,
            backgroundColor: { light: "#00000006", dark: "#ffffff08" },
            borderColor: { light: "#00000018", dark: "#ffffff14" }
          }
        },
        children: navigation
      })
    }
    body.push({
      type: "markdown-editor",
      key: this.editorKey,
      props: {
        ...(includeDocument ? { document: displayed } : {}),
        zoom: this.zoom,
        onZoomChange: handler("zoom"),
        attachmentDirectory: "attachments",
        autofocus: true,
        label: l.plugin_notes_plugin_name,
        contentPadding: { left: 40, right: 40, top: 12, bottom: 24 },
        edgeFade: 24,
        toolbarAlign: "end",
        showSourceToggle: false,
        showCharacterCount: true,
        showToolbar: this.formatVisible,
        sourceMode: this.sourceMode,
        changeDebounce: 200,
        onChange: handler("edit"),
        onLinkPress: handler("link"),
        style: { flex: 1 }
      }
    })
    const shortcuts = [
      { key: "mod+shift+p", onPress: handler("topmost") },
      ...Array.from({ length: 9 }, (_, i) => ({ key: "mod+" + (i + 1), onPress: handler("favoriteIndex/" + i) })),
      { key: "mod+p", onPress: handler("findNote") },
      { key: "mod+b", onPress: handler("browse") },
      { key: "mod+e", onPress: handler("source") },
      { key: "mod+n", onPress: handler("new") }
    ]
    const layers: Node[] = [
      {
        type: "column",
        key: "page",
        props: { style: { left: 0, top: 0, right: 0, bottom: 0, alignItems: "stretch" } },
        children: [titlebar, { type: "row", key: "workspace", props: { style: { flex: 1, alignItems: "stretch" } }, children: body }]
      }
    ]
    if (this.deletion) {
      const { kind, name, token } = this.deletion
      layers.push({
        type: "confirm-dialog",
        key: "deletion-" + token,
        props: {
          title: (kind === "group" ? l.note_delete_group_title : l.note_delete_note_title).replace("%s", () => name || l.note_untitled),
          message: kind === "group" ? l.note_confirm_delete_group : l.note_confirm_delete,
          cancelLabel: l.note_cancel,
          confirmLabel: kind === "group" ? l.note_group_remove : l.plugin_notes_action_delete,
          destructive: true,
          onCancel: handler("cancelDelete/" + token),
          onConfirm: handler("confirmDelete/" + token)
        }
      })
    }
    return JSON.stringify({ version: 1, root: { type: "stack", props: { shortcuts }, children: layers } })
  }
  // Coalesce a batch of settings changes and serialize it with local edits and window events.
  settingsChanged(ctx: Context, key: string) {
    if (this.changedKeys.size) {
      this.changedKeys.add(key)
      return this.queue
    }
    this.changedKeys.add(key)
    this.queue = this.queue
      .then(async () => {
        const keys = this.changedKeys
        this.changedKeys = new Set()
        if (!this.window || this.deleted) return
        let changed = false
        const id = this.entry.note.id
        const target = this.deletion
        if (target && keys.has(target.kind + ":" + target.id)) {
          // Another window or a sync update can rename or remove the item while the question is open.
          let name: string | undefined
          if (target.kind === "group") {
            const group = (await this.owner.store.tree(ctx)).groups.get(target.id)
            if (group && !group.deleted) name = group.name
          } else {
            const entry = await this.owner.store.get(ctx, target.id)
            if (entry) name = title(entry.note.document)
          }
          if (this.deletion === target && name !== target.name) {
            if (name === undefined) this.deletion = undefined
            else this.requestDeletion(target.kind, target.id, name)
            changed = true
          }
        }
        if (keys.has("note:" + id)) {
          const next = await this.owner.store.get(ctx, id)
          if (!next && this.entry.raw) {
            this.deleted = true
            this.remoteDelete = true
            clearTimeout(this.timer)
            await this.window.Close(ctx, {})
            return
          }
          if (next && next.raw !== this.entry.raw) {
            // Keep the original conditional-write base for unsaved text. A concurrent edit
            // is preserved by Store.save, while metadata-only updates merge into it.
            if (this.pending || this.recovery) await this.flush(ctx)
            else {
              if (JSON.stringify(next.note.document) !== JSON.stringify(this.entry.note.document)) {
                this.previousEditor = { key: this.editorKey, entry: this.entry }
                this.editorKey = id + "/revision/" + ++this.revision
              }
              this.entry = next
            }
            changed = true
          }
          keys.delete("note:" + id)
        }
        if (keys.has("placement:" + this.entry.note.id)) {
          this.parent = (await this.owner.store.tree(ctx)).placements.get(this.entry.note.id)?.parentId || ""
        }
        if (changed || (this.panel && keys.size)) await this.render(ctx)
      })
      .catch(async error => {
        await this.api.ShowToastMsg(ctx, { Message: this.labels.note_save_error + ": " + String(error) })
      })
    return this.queue
  }
  private async render(ctx: Context) {
    const sequence = ++this.sequence,
      key = this.editorKey,
      data = await this.content(ctx, key !== this.mountedEditorKey)
    if (sequence !== this.sequence || !this.window) return
    const minimum = this.panel ? 716 : 460
    if (minimum !== this.minimumWidth) {
      const options: Parameters<PluginWindow["SetOptions"]>[1] & { MinWidth: number; MinHeight: number } = { MinWidth: minimum, MinHeight: 240 }
      const sized = await this.window.SetOptions(ctx, options)
      if (!sized.Success) throw Error(sized.ErrMsg)
      this.minimumWidth = minimum
    }
    const res = await this.window.Content.Update(ctx, { Data: data, Sequence: sequence })
    if (!res.Success) throw Error(res.ErrMsg)
    this.mountedEditorKey = key
  }
  private async save(ctx: Context, document: Document, closing = false) {
    const firstSave = !this.entry.raw
    const oldTitle = title(this.entry.note.document)
    const id = this.entry.note.id
    await this.owner.store.save(ctx, this.entry, document, this.labels.note_conflict, closing)
    this.recovery = undefined
    if (this.autoFrame && !closing && this.window) {
      const frame = await this.window.GetBounds(ctx, {})
      if (frame.Success && frame.Bounds) {
        const current = frame.Bounds,
          expected = this.autoFrame
        if (frame.RestoreBounds || Math.abs(current.Width - expected.Width) > 1 || Math.abs(current.Height - expected.Height) > 1) this.autoFrame = undefined
        else {
          const height = documentHeight(document)
          if (Math.abs(current.Height - height) > 1) {
            const resized = await this.window.SetOptions(ctx, { Bounds: { ...current, Height: height } } as Parameters<PluginWindow["SetOptions"]>[1])
            if (resized.Success) this.autoFrame = { Width: current.Width, Height: height }
          }
        }
      }
    }
    if (this.draftParent && this.entry.raw) {
      await this.owner.store.move(ctx, this.entry.note.id, this.draftParent)
      this.draftParent = ""
    }
    if (id !== this.entry.note.id) {
      this.editorKey = this.entry.note.id
      this.owner.forget(id, this)
      this.owner.track(this.entry.note.id, this)
    }
    if (!closing && (title(this.entry.note.document) !== oldTitle || id !== this.entry.note.id || (firstSave && this.panel === "browse"))) await this.render(ctx)
  }
  private event(ctx: Context, event: WindowEvent): Promise<void> {
    this.queue = this.queue
      .then(async () => {
        if (event.Type === "closed") {
          clearTimeout(this.timer)
          const data = event.Data as { Bounds?: Bounds; RestoreBounds?: Bounds; Editors?: { Key: string; Document: Document }[] } | undefined
          try {
            const last = data?.Editors?.find(e => e.Key === this.editorKey)
            const unsaved = last?.Document || this.pending || this.recovery
            if (this.remoteDelete && unsaved) {
              // The deleted key stays deleted. A genuinely newer local snapshot can still
              // be preserved as a separate note through the normal conditional save.
              await this.owner.store.save(ctx, { ...this.entry }, unsaved, this.labels.note_conflict)
            }
            if (this.remoteDelete) await this.owner.store.cleanAttachments(ctx, this.entry.note.document)
            if (unsaved && !this.deleted) {
              const doc = unsaved
              try {
                await this.save(ctx, doc, true)
              } catch (error) {
                this.owner.forget(this.entry.note.id, this)
                const retry = new NoteWindow(this.owner, this.entry, doc)
                await retry.create(ctx, "", "md")
                throw error
              }
            }
            if (data?.Bounds && this.entry.raw && !this.deleted) await this.rememberBounds(ctx, data.Bounds, data.RestoreBounds)
          } finally {
            this.owner.forget(this.entry.note.id, this)
            this.window = undefined
          }
        } else if (event.Type === "woxview_event") {
          const { Handler, Args, Key } = event.Data as { Handler: string; Args: unknown[]; Key?: string }
          if (this.deleted) return
          if ((Handler === "edit" || Handler === "zoom") && Key && Key !== this.editorKey) {
            // A native edit may already be in flight when sync replaces the mounted editor.
            if (Handler === "edit" && this.previousEditor?.key === Key) {
              await this.owner.store.save(ctx, this.previousEditor.entry, Args[1] as Document, this.labels.note_conflict)
            }
            return
          }
          await this.handle(ctx, Handler, Args || [], Key)
        } else if (event.Type === "error") throw Error(event.ErrMsg)
      })
      .catch(async error => {
        await this.api.ShowToastMsg(ctx, { Message: this.labels.note_save_error + ": " + String(error) })
      })
    return this.queue
  }
  private async flush(ctx: Context) {
    clearTimeout(this.timer)
    if (this.deleted) return
    if (this.pending || this.recovery) {
      const doc = this.pending || this.recovery!
      await this.save(ctx, doc)
      this.pending = this.entry.raw && empty(doc) ? doc : undefined
    }
  }
  // Keep the native window and tree while remounting only the selected document's editor.
  private async select(ctx: Context, next: Entry, parent: string) {
    if (next.note.id === this.entry.note.id) return
    if (await this.owner.focusExisting(ctx, next.note.id)) return
    if (this.entry.raw && this.window) {
      const frame = await this.window.GetBounds(ctx, {})
      if (frame.Success && frame.Bounds) await this.rememberBounds(ctx, frame.Bounds, frame.RestoreBounds)
    }
    const old = this.entry
    const oldKey = this.editorKey
    const oldZoom = this.zoom
    this.zoom = parseZoom(await this.api.GetSetting(ctx, "zoom:" + next.note.id))
    this.entry = next
    this.editorKey = next.note.id
    try {
      await this.render(ctx)
    } catch (error) {
      this.entry = old
      this.zoom = oldZoom
      this.editorKey = oldKey
      throw error
    }
    this.pending = undefined
    this.previousEditor = undefined
    this.owner.forget(old.note.id, this)
    this.owner.track(next.note.id, this)
    this.parent = parent
    this.draftParent = next.raw ? "" : parent
    await this.owner.store.apply(ctx, [{ Key: "currentNoteId", Value: next.note.id, IsLocal: true }])
  }
  private async rememberBounds(ctx: Context, bounds: Bounds, restore?: Bounds) {
    await this.owner.store.apply(ctx, [
      { Key: "windowBounds:" + this.entry.note.id, Value: JSON.stringify(restore || bounds), IsLocal: true },
      { Key: "sidebar.scroll", Value: String(this.sidebarOffset), IsLocal: true },
      { Key: "windowMaximized:" + this.entry.note.id, Value: restore ? "1" : "0", IsLocal: true }
    ])
  }
  // The system picker owns overwrite confirmation. Only write after the user selected a destination.
  private async exportFile(ctx: Context, format: Format) {
    await this.flush(ctx)
    const doc = this.entry.note.document
    const name = (title(doc) || this.labels.plugin_notes_plugin_name).replace(/[<>:"/\\|?*]/g, "_").slice(0, 120)
    const result = await this.window!.SaveFile(ctx, { Title: this.labels.note_export, DefaultFileName: name + "." + format, Extension: format })
    if (!result.Success) throw Error(result.ErrMsg)
    if (result.Cancelled || !result.Path) return
    const attachment = (id: string) => pathToFileURL(join(this.owner.attachments, id)).href
    const path = extname(result.Path) ? result.Path : result.Path + "." + format
    await writeFile(path, format === "txt" ? exportText(doc) : format === "html" ? html(doc, attachment) : markdown(doc, attachment), { mode: 0o600 })
  }
  private async handle(ctx: Context, id: string, args: unknown[], key?: string) {
    const store = this.owner.store
    if (id === "treeOffset") {
      const offset = Number(args[0])
      if (Number.isFinite(offset) && offset >= 0) this.sidebarOffset = offset
      return
    }
    if (id.startsWith("tree/")) {
      const index = this.treeRows.findIndex(r => r.key === key)
      if (index < 0) return
      const row = this.treeRows[index],
        direction = id.slice(5)
      if ((direction === "right" && row.expanded === false) || (direction === "left" && row.expanded === true)) {
        await this.handle(ctx, row.key, [])
        return
      }
      const next =
        direction === "left"
          ? this.treeRows.find(r => r.key === "expand/" + row.parent)
          : direction === "right" && row.expanded === undefined
            ? undefined
            : this.treeRows[index + (direction === "up" ? -1 : 1)]
      if (next) {
        await this.window?.Content.Command(ctx, { Command: "scrollTo", Key: next.key })
        await this.window?.Content.Command(ctx, { Command: "focus", Key: next.key })
      }
      return
    }
    if (id === "zoom") {
      this.zoom = parseZoom(String(args[0]))
      await store.apply(ctx, [{ Key: "zoom:" + this.entry.note.id, Value: this.zoom.toFixed(2), IsLocal: true }])
      return
    }
    if (id === "edit") {
      this.pending = args[1] as Document
      clearTimeout(this.timer)
      this.timer = setTimeout(() => {
        this.queue = this.queue
          .then(() => this.flush(ctx))
          .catch(async e => {
            await this.api.ShowToastMsg(ctx, { Message: this.labels.note_save_error + ": " + String(e) })
          })
      }, 50)
      return
    }
    await this.flush(ctx)
    if (this.deletion) {
      const target = this.deletion
      if (id === "confirmDelete/" + target.token) {
        if (target.kind === "group") {
          await store.updateGroup(ctx, target.id, { deleted: true })
          if (this.selectedGroup === target.id) this.selectedGroup = ""
        } else if (target.id === this.entry.note.id) {
          await store.remove(ctx, this.entry)
          // Closing must not save the deleted note's last editor snapshot.
          this.deleted = true
          await this.window?.Close(ctx, {})
          return
        } else {
          const other = await store.get(ctx, target.id)
          if (other) await store.remove(ctx, other)
        }
      } else if (id !== "cancelDelete/" + target.token) return
      this.deletion = undefined
      await this.render(ctx)
      return
    }
    if (id.startsWith("confirmDelete/") || id.startsWith("cancelDelete/")) return
    if (id === "new") {
      await this.owner.open(ctx, draft())
      return
    }
    if (id === "searchNext" || id === "searchPrev") {
      if (!this.searchIDs.length) return
      this.searchNavigating = true
      this.searchIndex = Math.max(0, Math.min(this.searchIDs.length - 1, this.searchIndex + (id === "searchNext" ? 1 : -1)))
      this.shown = Math.max(this.shown, this.searchIndex + 1)
      await this.render(ctx)
      await this.window?.Content.Command(ctx, { Command: "scrollTo", Key: "open/" + this.searchIDs[this.searchIndex] })
      return
    }
    if (id === "searchEscape" || id === "searchOpen") {
      const target = id === "searchOpen" && this.searchIDs[this.searchIndex]
      this.search = ""
      this.searchNavigating = false
      if (target) await this.handle(ctx, "open/" + target, [])
      await this.render(ctx)
      await this.window?.Content.Command(ctx, { Command: "focus", Key: this.editorKey })
      return
    }
    if (id.startsWith("pin/")) {
      await store.favorite(ctx, id.slice(4))
      return
    }
    if (id.startsWith("deleteNote/")) {
      const noteId = id.slice(11)
      const entry = noteId === this.entry.note.id ? this.entry : await store.get(ctx, noteId)
      if (!entry) return
      this.requestDeletion("note", noteId, title(entry.note.document))
      await this.render(ctx)
      return
    }
    if (id.startsWith("newGroupIn/")) {
      this.selectedGroup = id.slice(11)
      this.creatingGroup = false
      id = "createGroup"
    }
    if (id.startsWith("newIn/")) {
      await this.select(ctx, draft(), id.slice(6))
      return
    }
    if (id === "sidebarNew") {
      await this.select(ctx, draft(), this.selectedGroup || this.parent)
      return
    }
    if (id.startsWith("favoriteIndex/")) {
      const entry = (await store.notes(ctx)).filter(e => e.note.pinnedAt)[Number(id.split("/")[1])]
      if (!entry) return
      id = "open/" + entry.note.id
    }
    if (id.startsWith("open/")) {
      this.searchNavigating = false
      const entry = await store.get(ctx, id.slice(5))
      if (entry) {
        this.selectedGroup = ""
        const location = (await store.tree(ctx)).placements.get(entry.note.id)
        await this.select(ctx, entry, location?.parentId || "")
      }
      return
    }
    if (id === "copyLink") {
      await this.api.Copy(ctx, { type: "text", text: noteLink(this.entry.note.id) })
      return
    }
    if (id === "format") this.formatVisible = !this.formatVisible
    else if (id === "source") this.sourceMode = !this.sourceMode
    else if (id === "findNote") {
      this.panel = "browse"
      this.searchNavigating = true
      await this.render(ctx)
      await this.window?.Content.Command(ctx, { Key: "search", Command: "focus" })
      return
    } else if (id === "delete") {
      this.requestDeletion("note", this.entry.note.id, title(this.entry.note.document))
    } else if (id.startsWith("export/")) {
      await this.exportFile(ctx, id.slice(7) as Format)
      return
    } else if (id.startsWith("drop/")) {
      await dropRow(ctx, store, String(args[0]), id.slice(5), args[1] as Position)
      this.parent = (await store.tree(ctx)).placements.get(this.entry.note.id)?.parentId || ""
    } else if (id === "toggleAll") {
      const groups = [...(await store.tree(ctx)).groups.values()].filter(g => !g.deleted)
      const open = !groups.some(g => this.expanded[g.id])
      this.expanded = Object.fromEntries(groups.map(g => [g.id, open]))
      await store.apply(ctx, [{ Key: "sidebar.expanded", IsLocal: true, Value: JSON.stringify(this.expanded) }])
    } else if (id === "createGroup") {
      this.creatingGroup = !this.creatingGroup
      this.editingGroup = ""
      this.groupName = ""
      await this.render(ctx)
      if (this.creatingGroup) await this.window?.Content.Command(ctx, { Key: "groupName", Command: "focus" })
      return
    } else if (id === "createGroupSubmit") {
      const name = this.groupName.trim() || String(args[0] || "").trim()
      if (!name) return
      const parent = this.selectedGroup || this.parent
      await store.group(ctx, name, parent)
      if (parent) this.expanded[parent] = true
      this.creatingGroup = false
      this.groupName = ""
    } else if (id === "topmost") {
      const value = !this.pinned
      const res = await this.window?.SetOptions(ctx, { Topmost: value })
      if (!res?.Success) throw Error(res?.ErrMsg)
      this.pinned = value
      await store.apply(ctx, [{ Key: "windowPinned:" + this.entry.note.id, Value: value ? "1" : "0", IsLocal: true }])
    } else if (id === "browse" || id === "move") {
      this.panel = this.panel === id ? "" : id
      this.creatingGroup = false
      if (id === "browse") this.sidebarOpen = this.panel === "browse"
      this.editingGroup = ""
      this.movingGroup = ""
      this.shown = 80
      if (id === "browse") await store.apply(ctx, [{ Key: "sidebar.open", Value: this.panel === "browse" ? "1" : "0", IsLocal: true }])
    } else if (id === "search") {
      this.search = String(args[0] || "")
      this.searchIndex = 0
      this.searchNavigating = true
      this.shown = 80
    } else if (id === "groupName") {
      this.groupName = String(args[0] || "")
      return
    } else if (id === "dismiss") this.panel = this.sidebarOpen ? "browse" : ""
    else if (id === "more") {
      this.shown += 80
    } else if (id.startsWith("hover/")) {
      const group = id.slice(6)
      if (this.panel !== "browse" || this.search || this.expanded[group]) return
      this.expanded[group] = true
      await store.apply(ctx, [{ Key: "sidebar.expanded", IsLocal: true, Value: JSON.stringify(this.expanded) }])
    } else if (id.startsWith("expand/")) {
      const group = id.slice(7)
      this.searchNavigating = false
      this.selectedGroup = group
      this.expanded[group] = !this.expanded[group]
      await store.apply(ctx, [{ Key: "sidebar.expanded", IsLocal: true, Value: JSON.stringify(this.expanded) }])
    } else if (id.startsWith("rename/") || id.startsWith("relocate/") || id.startsWith("remove/")) {
      const [action, group] = id.split("/")
      if (action === "rename") {
        this.editingGroup = group
        this.groupName = (await store.tree(ctx)).groups.get(group)?.name || ""
      } else if (action === "relocate") {
        this.movingGroup = group
        this.panel = "move"
      } else {
        const target = (await store.tree(ctx)).groups.get(group)
        if (!target || target.deleted) return
        this.requestDeletion("group", group, target.name)
      }
    } else if (id === "renameGroup") {
      if (this.groupName.trim()) await store.updateGroup(ctx, this.editingGroup, { name: this.groupName.trim() })
      this.editingGroup = ""
      this.groupName = ""
    } else if (id.startsWith("group/") || id === "newGroup") {
      let parent = id.slice(6)
      if (id === "newGroup") {
        const created = await store.group(ctx, this.groupName || String(args[0] || ""), this.parent, this.entry.note.id)
        if (!created) return
        parent = created
      } else {
        if (parent === "root") parent = ""
        if (this.movingGroup) {
          await store.updateGroup(ctx, this.movingGroup, { parentId: parent })
          this.movingGroup = ""
        } else await store.move(ctx, this.entry.note.id, parent)
      }
      this.parent = parent
      this.panel = this.sidebarOpen ? "browse" : ""
      this.groupName = ""
    } else if (id === "link") {
      const url = String(args[0] || "")
      if (!/^(https?:\/\/|mailto:)/i.test(url) && !isAbsolute(url)) return
      const cmd = process.platform === "win32" ? "explorer.exe" : process.platform === "darwin" ? "open" : "xdg-open"
      execFile(cmd, [url], error => {
        if (error) void this.api.Log(ctx, "Warning", "Could not open note link")
      })
      return
    }
    await this.render(ctx)
  }
  private deleted = false
}

function parseZoom(value: string) {
  const zoom = Number(value)
  return Number.isFinite(zoom) && zoom > 0 ? Math.min(2, Math.max(0.75, zoom)) : 1
}

function documentHeight(doc: Document) {
  const lines = doc.blocks.reduce((n, b) => n + Math.max(1, Math.ceil(Array.from(b.text || "").length / 36)), 0)
  return Math.max(240, Math.min(640, 98 + 20 * lines))
}
