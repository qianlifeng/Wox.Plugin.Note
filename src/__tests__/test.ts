import { dropRow } from "../organization"
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import type { Context, CreateWindowOption, PluginToolHandler, Query } from "@wox-launcher/wox-plugin"
import { sidebarRows } from "../sidebar"
import { plugin } from "../index"
import { draft, Store } from "../storage"
import type { StorageAPI } from "../storage"
import { exportText, fromMarkdown, html, markdown, plain } from "../document"

const ctx = {} as Context
function host() {
  const rows = new Map<string, string>(),
    tools = new Map<string, PluginToolHandler>(),
    windows: CreateWindowOption[] = []
  const saveFile = jest.fn(),
    update = jest.fn<Promise<{ Success: boolean }>, [Context, { Data: string }]>().mockResolvedValue({ Success: true }),
    close = jest.fn(async () => ({ Success: true })),
    hide = jest.fn(async () => ({ Success: true })),
    show = jest.fn(async () => ({ Success: true })),
    command = jest.fn(async () => ({ Success: true }))
  const getBounds = jest.fn(async () => ({ Success: true, Bounds: { X: 0, Y: 0, Width: 716, Height: 240 } })),
    setOptions = jest.fn(async () => ({ Success: true }))
  const matchStrings = jest.fn(async (_: Context, o: { Query: string; Candidates: string[] }) => ({ Matches: o.Candidates.map(v => ({ Matched: v.includes(o.Query), Score: 10 })) }))
  const api = {
    MatchStrings: matchStrings,
    GetDataFolder: async () => ({ Success: true, Path: "/tmp/test-note" }),
    GetSetting: async (_: Context, k: string) => rows.get(k) || "",
    ListSettings: async (_: Context, o: { Prefix: string; Cursor: string }) => {
      const keys = [...rows.keys()].filter(k => k.startsWith(o.Prefix) && k > o.Cursor).sort()
      return { Success: true, Items: keys.slice(0, 1).map(Key => ({ Key, Value: rows.get(Key) })), NextCursor: keys.length > 1 ? keys[0] : "" }
    },
    SetSettings: async (_: Context, { Items }: Parameters<StorageAPI["SetSettings"]>[1]) => {
      for (const e of Items)
        if ((e.ExpectMissing && rows.has(e.Key)) || (e.ExpectedValue !== undefined && rows.get(e.Key) !== e.ExpectedValue)) return { Success: false, ConflictKey: e.Key, ErrMsg: "conflict" }
      for (const e of Items) {
        if (e.Delete) rows.delete(e.Key)
        else rows.set(e.Key, e.Value || "")
      }
      return { Success: true }
    },
    GetTranslation: async (_: Context, s: string) => s,
    OnSettingChanged: jest.fn(),
    OnDeepLink: jest.fn(),
    OnMRURestore: jest.fn(),
    RegisterResultAction: jest.fn(async () => ({ Success: true })),
    RegisterPluginTool: async (_: Context, o: Parameters<StorageAPI["RegisterPluginTool"]>[1]) => {
      tools.set(o.Tool.Name, o.Handler)
      return {}
    },
    ShowToastMsg: jest.fn(),
    CreateWindow: async (_: Context, o: CreateWindowOption) => {
      windows.push(o)
      return {
        Success: true,
        Window: { ID: "1", SaveFile: saveFile, Show: show, Hide: hide, Close: close, GetBounds: getBounds, SetOptions: setOptions, Content: { Update: update, Command: command } }
      }
    }
  } as unknown as StorageAPI
  return { rows, api, tools, windows, saveFile, update, close, hide, show, command, setOptions }
}
test("captures matched subjects and selections only when invoked", async () => {
  const { api, rows, windows } = host()
  type Register = NonNullable<StorageAPI["RegisterResultAction"]>
  const register = api.RegisterResultAction as jest.MockedFunction<Register>
  const dir = await mkdtemp(join(tmpdir(), "wox-notes-capture-"))
  api.GetDataFolder = async () => ({ Success: true, Path: dir, ErrMsg: "" })
  try {
    await plugin.init(ctx, { API: api, PluginDirectory: "." })
    const { Action, Handler } = register.mock.calls[0][1]
    expect(Action.Matcher.Types).toEqual(["text", "image", "file", "directory"])
    const path = join(dir, "sample.txt"),
      image = join(dir, "capture.png")
    await writeFile(path, "file contents")
    await writeFile(image, Buffer.from("fixture image"))
    const source = { PluginId: "producer", Title: "Source title" }
    await Handler(ctx, { Payload: { Type: "text", Text: "line one\nline two" }, Source: source })
    await Handler(ctx, { Payload: { Type: "file", Path: path, Title: "Explicit Heading" }, Source: source })
    await Handler(ctx, { Payload: { Type: "image", Path: image }, Source: { PluginId: "producer", Title: "Image (1200x800)" } })
    for (const selection of [
      { Type: "text" as const, Text: "selection", FilePaths: [] },
      { Type: "file" as const, Text: "", FilePaths: [path] }
    ]) {
      const result = await plugin.query(ctx, { Type: "selection", Selection: selection } as Query)
      if (Array.isArray(result)) throw Error("Expected query response")
      expect(result.Results).toHaveLength(1)
      const action = result.Results[0].Actions![0]
      if (!("Action" in action) || !action.Action) throw Error("Missing save action")
      await action.Action(ctx, { ResultId: "", ResultActionId: "", ContextData: {} })
    }
    const notes = [...rows].filter(([key]) => key.startsWith("note:"))
    expect(notes).toHaveLength(5)
    expect(windows.length).toBeGreaterThan(0)
    const serializedNotes = notes.map(([, value]) => value).join(" ")
    expect(serializedNotes).toContain("file contents")
    expect(serializedNotes).toContain("Explicit Heading")
    expect(serializedNotes).not.toContain("Source title")
    expect(serializedNotes).not.toContain("Image (1200x800)")
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test("opens original rich records and persists the native close snapshot", async () => {
  const { rows, api, tools, windows } = host()
  const entry = draft(fromMarkdown("# 旧笔记\n\n| A | B |\n|---|---|\n| a | b |"))
  rows.set("note:" + entry.note.id, JSON.stringify(entry.note))
  await plugin.init(ctx, { API: api, PluginDirectory: "." })
  const response = await plugin.query(ctx, { Command: "search", Search: "旧笔记" } as Query)
  if (Array.isArray(response)) throw Error("Expected query response")
  expect(response.Results[0].IdentityKey).toBe("note:" + entry.note.id)
  const tool = tools.get("open_note")!
  await Promise.all([tool(ctx, { Arguments: { noteId: entry.note.id } }), tool(ctx, { Arguments: { noteId: entry.note.id } })])
  expect(windows).toHaveLength(1)
  const tree = JSON.parse(windows[0].Content.Data)
  const [header, workspace] = tree.root.children[0].children
  expect(header).toMatchObject({ type: "window-titlebar", props: { title: "旧笔记" } })
  expect(header.children[1].children.map((node: { key: string }) => node.key)).toEqual(["topmost", "format", "new", "menu"])
  expect(workspace.children[0].key).toBe("sidebar")
  expect(workspace.children.at(-1).props.document.blocks[1].type).toBe("table")
  const doc = fromMarkdown("# 修改后\n\n- [x] 完成")
  await windows[0].OnEvent!(ctx, { Type: "closed", WindowID: "1", Data: { Editors: [{ Key: entry.note.id, Document: doc }] } })
  expect(JSON.parse(rows.get("note:" + entry.note.id)!).document).toEqual(doc)
  expect(api.ShowToastMsg).not.toHaveBeenCalled()
})
test("conditional editor saves preserve a stale draft and its group", async () => {
  const { rows, api } = host(),
    store = new Store(api),
    first = draft()
  await store.save(ctx, first, fromMarkdown("1"), "draft")
  await store.move(ctx, first.note.id, "work")
  const stale = await store.get(ctx, first.note.id)
  await store.save(ctx, first, fromMarkdown("2"), "draft")
  await store.save(ctx, stale!, fromMarkdown("3"), "draft")
  expect(await store.notes(ctx)).toHaveLength(2)
  expect(plain(first.note.document)).toBe("2")
  expect(plain(stale!.note.document)).toContain("3")
  expect(JSON.parse(rows.get("placement:" + stale!.note.id)!).parentId).toBe("work")
})
test("headless note creation carries Unicode span ranges and task blocks", async () => {
  const { api, tools, rows } = host()
  await plugin.init(ctx, { API: api, PluginDirectory: "." })
  const res = await tools.get("create_note")!(ctx, { Arguments: { text: "😀 **bold**\n\n- [x] done" } })
  const doc = JSON.parse(rows.get("note:" + res.Output?.noteId)!).document
  expect(doc.blocks[0].spans[0]).toMatchObject({ start: 2, end: 6, bold: true })
  expect(markdown(doc)).toContain("- [x] done")
})
test("creating a nested group and placing a note uses one conditional batch", async () => {
  const { api, rows } = host(),
    store = new Store(api)
  const entry = draft()
  await store.save(ctx, entry, fromMarkdown("my note"), "draft")
  const apply = jest.spyOn(api, "SetSettings")
  const parent = await store.group(ctx, "Projects", "", entry.note.id)
  expect(apply.mock.calls[apply.mock.calls.length - 1][1].Items).toHaveLength(2)
  const child = await store.group(ctx, "Design", parent!, entry.note.id)
  expect(JSON.parse(rows.get("placement:" + entry.note.id)!).parentId).toBe(child)
  await expect(store.updateGroup(ctx, parent!, { parentId: child })).rejects.toThrow("descendant")
})

test("Raycast preview and apply agree for Unicode checklists, local edits and legacy records", async () => {
  const { api, tools, rows } = host()
  await plugin.init(ctx, { API: api, PluginDirectory: "." })
  const item = {
    fingerprint: "a02beb5aa1dbff2a11a074f4862e707c672c5c67618b85bb44cc3f29a5454c0f",
    titleHash: "188bc79127e8665017dae5c4f15929d8ecb26dfa61b99019dc2e4c05f7bb14b2",
    bodyHash: "a5cd22be7adfee0904795248d05cc6575c44debbeb6ad8aa74a99999a0afb500"
  }
  const doc = fromMarkdown("# 清单\n\n- [x] 完成")
  const args = { title: "清单", body: "☑ 完成", source: "raycast", fingerprint: item.fingerprint, document: doc }
  const preview = async () => (await tools.get("preview_note_imports")!(ctx, { Arguments: { items: [item] } })).Output?.statuses
  const apply = async () => (await tools.get("import_note")!(ctx, { Arguments: args })).Output?.status

  expect(await preview()).toEqual(["new"])
  expect(rows.size).toBe(0)
  expect(await Promise.all([apply(), apply()])).toEqual(["imported", "exists"])
  expect(await preview()).toEqual(["exists"])
  expect(await apply()).toBe("exists")
  const [key, raw] = [...rows][0]
  const saved = JSON.parse(raw)
  saved.document.blocks[1].checked = false
  rows.set(key, JSON.stringify(saved))
  expect(await preview()).toEqual(["conflict"])
  expect(await apply()).toBe("conflict")
  expect(rows.size).toBe(1)
  expect(JSON.parse(rows.get(key)!).document.blocks[1].checked).toBe(false)

  // Built-in Notes stored some imports as one paragraph, without an import fingerprint.
  delete saved.importFingerprint
  saved.document = { version: 1, blocks: [{ id: "old", type: "paragraph", text: "清单\n\n☑ 完成" }] }
  rows.set(key, JSON.stringify(saved))
  expect(await preview()).toEqual(["exists"])
  expect(await apply()).toBe("exists")
  rows.set(key, JSON.stringify({ ...saved, deletedAt: 1 }))
  expect(await preview()).toEqual(["new"])
})

test("sidebar keeps empty and collapsed folders visible and searches inside closed folders", () => {
  const note = draft(fromMarkdown("# Design"))
  const groups = new Map([
    ["a", { id: "a", parentId: "", name: "Work", order: 1 }],
    ["b", { id: "b", parentId: "a", name: "UI", order: 2 }],
    ["empty", { id: "empty", parentId: "", name: "Empty", order: 0 }]
  ])
  const placements = new Map([[note.note.id, { noteId: note.note.id, parentId: "b", order: 0 }]])
  const rows = (expanded: Record<string, boolean>, q = "") => sidebarRows([note], groups, placements, expanded, q)
  expect(rows({}).map(r => r.label)).toEqual(["Empty", "Work"])
  expect(rows({ a: true, b: true }).map(r => [r.label, r.depth])).toEqual([
    ["Empty", 0],
    ["Work", 0],
    ["UI", 1],
    ["Design", 2]
  ])
  expect(rows({}, "design").map(r => r.label)).toEqual(["Design"])
})

test("dragging orders legacy notes, supports nested groups and rejects ancestry cycles", async () => {
  const { rows, api } = host(),
    store = new Store(api)
  for (const id of ["one", "two", "three"]) {
    const e = draft(fromMarkdown(id))
    e.note.id = id
    rows.set("note:" + id, JSON.stringify(e.note))
  }
  for (const [id, parentId] of [
    ["a", ""],
    ["b", "a"]
  ])
    rows.set("group:" + id, JSON.stringify({ id, parentId, name: id, order: 1 }))
  await dropRow(ctx, store, "open/three", "open/one", "before")
  let tree = await store.tree(ctx)
  const list = sidebarRows(await store.notes(ctx), tree.groups, tree.placements, {}, "")
    .filter(r => !r.group)
    .map(r => r.id)
  expect(list.indexOf("three") + 1).toBe(list.indexOf("one"))
  await dropRow(ctx, store, "open/three", "expand/b", "inside")
  expect((await store.tree(ctx)).placements.get("three")?.parentId).toBe("b")
  await dropRow(ctx, store, "expand/a", "expand/b", "inside")
  expect((await store.tree(ctx)).groups.get("a")?.parentId).toBe("")
  await dropRow(ctx, store, "expand/b", "root", "inside")
  await dropRow(ctx, store, "expand/b", "expand/a", "before")
  tree = await store.tree(ctx)
  expect(tree.groups.get("b")!.order).toBeLessThan(tree.groups.get("a")!.order)
})

test("restores the saved frame and exports only the path confirmed by the native dialog", async () => {
  const { rows, api, tools, windows, saveFile } = host(),
    entry = draft(fromMarkdown("# Checklist"))
  rows.set("note:" + entry.note.id, JSON.stringify(entry.note))
  const bounds = { X: -800, Y: 62, Width: 880, Height: 540, DisplayID: "external" }
  rows.set("windowBounds:" + entry.note.id, JSON.stringify(bounds))
  await plugin.init(ctx, { API: api, PluginDirectory: "." })
  await tools.get("open_note")!(ctx, { Arguments: { noteId: entry.note.id } })
  expect(windows[0].Window).toHaveProperty("Bounds", bounds)
  const dir = await mkdtemp(join(tmpdir(), "note-export-"))
  try {
    const path = join(dir, "renamed.md")
    await writeFile(path, "original")
    const event = () => windows[0].OnEvent!(ctx, { Type: "woxview_event", WindowID: "1", Data: { Handler: "export/md", Args: [] } })
    saveFile.mockResolvedValueOnce({ Success: true, Cancelled: true })
    await event()
    expect(await readFile(path, "utf8")).toBe("original")
    saveFile.mockResolvedValueOnce({ Success: true, Path: path })
    await event()
    expect(await readFile(path, "utf8")).toContain("Checklist")
    expect(saveFile.mock.calls[0][1]).toMatchObject({ DefaultFileName: "Checklist.md", Extension: "md" })
    const moved = { ...bounds, X: 5, Y: 7 }
    await windows[0].OnEvent!(ctx, { Type: "closed", WindowID: "1", Data: { Bounds: moved } })
    expect(JSON.parse(rows.get("windowBounds:" + entry.note.id)!)).toEqual(moved)
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test("live updates replace clean text, preserve a concurrent draft and respect deletion", async () => {
  const h = host(),
    entry = draft(fromMarkdown("one")),
    key = "note:" + entry.note.id
  h.rows.set(key, JSON.stringify(entry.note))
  await plugin.init(ctx, { API: h.api, PluginDirectory: "." })
  await h.tools.get("open_note")!(ctx, { Arguments: { noteId: entry.note.id } })
  const notice = (h.api.OnSettingChanged as jest.Mock).mock.calls[0][1]
  const event = (handler: string, args: unknown[], key?: string) => h.windows[0].OnEvent!(ctx, { Type: "woxview_event", WindowID: "1", Data: { Handler: handler, Args: args, Key: key } })
  h.rows.set(key, JSON.stringify({ ...entry.note, document: fromMarkdown("two") }))
  await notice(ctx, key, "out of order")
  const root = JSON.parse(h.update.mock.calls[h.update.mock.calls.length - 1][1].Data).root
  const editor = root.children[0].children[1].children.at(-1)
  expect(editor.props.document.blocks[0].text).toBe("two")
  expect(editor.key).not.toBe(entry.note.id)
  await event("edit", ["late", fromMarkdown("late")], entry.note.id)
  expect((await new Store(h.api).notes(ctx)).some(e => plain(e.note.document).includes("late"))).toBe(true)
  await event("edit", ["typing", fromMarkdown("typing")], editor.key)
  h.rows.delete(key)
  await notice(ctx, key, "")
  expect(h.close).toHaveBeenCalledTimes(1)
  await h.windows[0].OnEvent!(ctx, { Type: "closed", WindowID: "1", Data: {} })
  expect(h.rows.has(key)).toBe(false)
  expect((await new Store(h.api).notes(ctx)).some(e => plain(e.note.document).includes("typing"))).toBe(true)
})
test("group removal needs confirmation and cancelled removal keeps the group and its notes", async () => {
  const h = host(),
    entry = draft(fromMarkdown("one")),
    group = { id: "work", name: "Work", parentId: "", order: 1 }
  h.rows.set("group:work", JSON.stringify(group))
  h.rows.set("note:" + entry.note.id, JSON.stringify(entry.note))
  h.rows.set("placement:" + entry.note.id, JSON.stringify({ noteId: entry.note.id, parentId: "work", order: 1 }))
  await plugin.init(ctx, { API: h.api, PluginDirectory: "." })
  await h.tools.get("open_note")!(ctx, { Arguments: { noteId: entry.note.id } })
  const event = (id: string) => h.windows[0].OnEvent!(ctx, { Type: "woxview_event", WindowID: "1", Data: { Handler: id, Args: [] } })
  await event("remove/work")
  expect(JSON.parse(h.rows.get("group:work")!).deleted).toBeUndefined()
  const layers = () => JSON.parse(h.update.mock.calls[h.update.mock.calls.length - 1][1].Data).root.children
  const [page, first] = layers()
  expect(page.children[1].children[0].key).toBe("sidebar")
  expect(first).toMatchObject({ type: "confirm-dialog", props: { destructive: true } })
  await event(first.props.onCancel.$handler)
  expect(layers()).toHaveLength(1)
  await event(first.props.onConfirm.$handler)
  expect(JSON.parse(h.rows.get("group:work")!).deleted).toBeUndefined()
  await event("remove/work")
  const beforeRename = layers()[1]
  h.rows.set("group:work", JSON.stringify({ ...group, name: "Renamed" }))
  const notice = (h.api.OnSettingChanged as jest.Mock).mock.calls[0][1]
  await notice(ctx, "group:work", "")
  const second = layers()[1]
  expect(second.key).not.toBe(beforeRename.key)
  await event(beforeRename.props.onConfirm.$handler)
  await event(first.props.onConfirm.$handler)
  expect(JSON.parse(h.rows.get("group:work")!).deleted).toBeUndefined()
  await event(second.props.onConfirm.$handler)
  expect(layers()).toHaveLength(1)
  expect(JSON.parse(h.rows.get("group:work")!).deleted).toBe(true)
  expect(h.rows.has("note:" + entry.note.id)).toBe(true)
  expect(h.close).not.toHaveBeenCalled()
})
test("confirming deletion of a different note preserves the active editor and hidden sidebar", async () => {
  const h = host(),
    active = draft(fromMarkdown("Active")),
    other = draft(fromMarkdown("Other"))
  h.rows.set("sidebar.open", "0")
  for (const e of [active, other]) h.rows.set("note:" + e.note.id, JSON.stringify(e.note))
  await plugin.init(ctx, { API: h.api, PluginDirectory: "." })
  await h.tools.get("open_note")!(ctx, { Arguments: { noteId: active.note.id } })
  const event = (id: string) => h.windows[0].OnEvent!(ctx, { Type: "woxview_event", WindowID: "1", Data: { Handler: id, Args: [] } })
  await event("deleteNote/" + other.note.id)
  const [page, dialog] = JSON.parse(h.update.mock.calls[0][1].Data).root.children
  expect(page.children[1].children.map((n: { key: string }) => n.key)).toEqual([active.note.id])
  expect(dialog.type).toBe("confirm-dialog")
  await event(dialog.props.onConfirm.$handler)
  expect(h.rows.has("note:" + active.note.id)).toBe(true)
  expect(h.rows.has("note:" + other.note.id)).toBe(false)
  expect(h.close).not.toHaveBeenCalled()
})
test("export preserves list states, nested indentation, literal text, styled Unicode table cells and image attributes", () => {
  const doc = fromMarkdown("# Tasks\n\n- [x] Done\n- [ ] Next\n\n1. Once\n2. Twice")
  doc.blocks.push({
    id: "table",
    type: "table",
    table: {
      headerRows: 0,
      rows: [
        [
          {
            text: "😀<script>",
            spans: [
              { start: 0, end: 1, underline: true },
              { start: 1, end: 9, link: "javascript:alert(1)" }
            ]
          }
        ]
      ]
    }
  })
  doc.blocks.push({ id: "photo", type: "image", image: { id: "x.png", fileName: "photo", width: 80, height: 60, scale: 50 } })
  doc.blocks[2].indent = 1
  expect(exportText(doc)).toContain("☑ Done\n    ☐ Next\n1. Once\n2. Twice")
  const page = html(doc, id => "file:///tmp/" + id)
  expect(page).toContain("<td><u>😀</u>&lt;script&gt;</td>")
  expect(page).toContain('data-notes-image-scale="50"')
  expect(page).toContain('data-checked="true"')
  expect(page).not.toContain("javascript:")
  expect(markdown(doc)).toContain("1. Once\n2. Twice")
  expect(markdown(doc)).toContain("notes-image:x.png?scale=50&width=80&height=60")
})
test("restores per-note zoom and normal window frame after maximize", async () => {
  const h = host(),
    entry = draft(fromMarkdown("one")),
    id = entry.note.id
  h.rows.set("note:" + id, JSON.stringify(entry.note))
  h.rows.set("zoom:" + id, "1.30")
  h.rows.set("windowMaximized:" + id, "1")
  await plugin.init(ctx, { API: h.api, PluginDirectory: "." })
  await h.tools.get("open_note")!(ctx, { Arguments: { noteId: id } })
  expect(h.windows[0].Window).toHaveProperty("Maximized", true)
  expect(JSON.parse(h.windows[0].Content.Data).root.children[0].children[1].children.at(-1).props.zoom).toBe(1.3)
  await h.windows[0].OnEvent!(ctx, { Type: "woxview_event", WindowID: "1", Data: { Key: id, Handler: "zoom", Args: [1.4] } })
  expect(h.rows.get("zoom:" + id)).toBe("1.40")
  const restored = { X: -10, Y: 2, Width: 720, Height: 450 }
  await h.windows[0].OnEvent!(ctx, { Type: "closed", WindowID: "1", Data: { Bounds: { X: 0, Y: 0, Width: 1500, Height: 900 }, RestoreBounds: restored } })
  expect(JSON.parse(h.rows.get("windowBounds:" + id)!)).toEqual(restored)
  expect(h.rows.get("windowMaximized:" + id)).toBe("1")
})

test("shared attachments survive until the last saved or unsaved reference is removed", async () => {
  const h = host(),
    store = new Store(h.api),
    dir = await mkdtemp(join(tmpdir(), "note-images-"))
  store.attachments = dir
  const file = join(dir, "shared.png"),
    doc = fromMarkdown("![picture](notes-image:shared.png)")
  try {
    await writeFile(file, "picture")
    const a = draft(doc),
      b = draft(doc)
    await store.save(ctx, a, doc, "")
    await store.save(ctx, b, doc, "")
    await store.remove(ctx, a)
    expect(await readFile(file, "utf8")).toBe("picture")
    store.openDocuments = () => [doc]
    await store.remove(ctx, b)
    expect(await readFile(file, "utf8")).toBe("picture")
    store.openDocuments = () => []
    await store.cleanAttachments(ctx, doc)
    await expect(readFile(file)).rejects.toMatchObject({ code: "ENOENT" })
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})
test("default deeplink hides all open windows and restores them together", async () => {
  const h = host()
  await plugin.init(ctx, { API: h.api, PluginDirectory: "." })
  const deeplink = (h.api.OnDeepLink as jest.Mock).mock.calls[0][1]
  await deeplink(ctx, { action: "new" })
  await deeplink(ctx, { action: "new" })
  expect(h.windows).toHaveLength(2)
  await deeplink(ctx, {})
  expect(h.hide).toHaveBeenCalledTimes(2)
  await deeplink(ctx, {})
  expect(h.show).toHaveBeenCalledTimes(4)
  expect(h.windows).toHaveLength(2)
})

test("non-switching renders omit document and markdown-editor enables changeDebounce", async () => {
  const h = host(),
    first = draft(fromMarkdown("# First")),
    second = draft(fromMarkdown("# Second"))
  h.rows.set("note:" + first.note.id, JSON.stringify(first.note))
  h.rows.set("note:" + second.note.id, JSON.stringify(second.note))
  await plugin.init(ctx, { API: h.api, PluginDirectory: "." })
  await h.tools.get("open_note")!(ctx, { Arguments: { noteId: first.note.id } })

  const editorOf = (raw: string) => JSON.parse(raw).root.children[0].children[1].children.at(-1)
  const initialEditor = editorOf(h.windows[0].Content.Data)
  expect(initialEditor.key).toBe(first.note.id)
  expect(initialEditor.props.document).toEqual(first.note.document)
  expect(initialEditor.props.changeDebounce).toBe(200)

  await h.windows[0].OnEvent!(ctx, { Type: "woxview_event", WindowID: "1", Data: { Handler: "format", Args: [] } })
  const toggleEditor = editorOf(h.update.mock.calls[0][1].Data)
  expect(toggleEditor.key).toBe(first.note.id)
  expect(toggleEditor.props.document).toBeUndefined()
  expect(toggleEditor.props.changeDebounce).toBe(200)

  await h.windows[0].OnEvent!(ctx, { Type: "woxview_event", WindowID: "1", Data: { Handler: "open/" + second.note.id, Args: [] } })
  const switchEditor = editorOf(h.update.mock.calls[1][1].Data)
  expect(switchEditor.key).toBe(second.note.id)
  expect(switchEditor.props.document).toEqual(second.note.document)
  expect(switchEditor.props.changeDebounce).toBe(200)
})

test("Store caches notes and tree until writes or OnSettingChanged invalidate them", async () => {
  const h = host(),
    store = new Store(h.api),
    entry = draft(fromMarkdown("# Cached"))
  h.rows.set("note:" + entry.note.id, JSON.stringify(entry.note))
  const listSpy = jest.spyOn(h.api, "ListSettings")

  await store.notes(ctx)
  await store.tree(ctx)
  const afterCold = listSpy.mock.calls.length
  expect(afterCold).toBeGreaterThan(0)

  await store.notes(ctx)
  await store.tree(ctx)
  expect(listSpy.mock.calls.length).toBe(afterCold)

  await store.save(ctx, entry, fromMarkdown("# Updated"), "conflict")
  await store.notes(ctx)
  const afterSave = listSpy.mock.calls.length
  expect(afterSave).toBeGreaterThan(afterCold)

  await store.move(ctx, entry.note.id, "folder-1")
  await store.tree(ctx)
  const afterMove = listSpy.mock.calls.length
  expect(afterMove).toBeGreaterThan(afterSave)

  await store.notes(ctx)
  expect(listSpy.mock.calls.length).toBe(afterMove)

  store.invalidate("note:" + entry.note.id)
  await store.notes(ctx)
  expect(listSpy.mock.calls.length).toBeGreaterThan(afterMove)
})
