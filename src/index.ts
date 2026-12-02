import type { Context, Plugin, PluginToolHandler, Result } from "@wox-launcher/wox-plugin"
import { isAbsolute, join } from "node:path"
import { stat } from "node:fs/promises"
import { pathToFileURL } from "node:url"
import { draft, noteLink, Store } from "./storage"
import { importLookup, importNote } from "./import"
import type { ImportCandidate } from "./import"
import type { Entry, StorageAPI } from "./storage"
import { empty, fromInput, markdown, title } from "./document"
import { NoteWindows } from "./windows"
import type { Format } from "./windows"

const icon = { ImageType: "relative" as const, ImageData: "images/app.svg" }
const i18n = (s: string) => "i18n:plugin_notes_" + s
let store: Store, windows: NoteWindows, attachments: string
const obj = (properties: Record<string, unknown>, required: string[] = []) => ({ type: "object", properties, required })
const str = { type: "string" }
async function register(
  ctx: Context,
  name: string,
  description: string,
  input: Record<string, unknown>,
  output: Record<string, unknown>,
  handler: PluginToolHandler,
  flags: { ui?: boolean; readOnly?: boolean; idempotent?: boolean } = {}
) {
  const result = await store.api.RegisterPluginTool(ctx, {
    Tool: {
      Name: name,
      Description: description,
      InputSchema: input,
      OutputSchema: output,
      Annotations: { ReadOnly: !!flags.readOnly, Destructive: false, Idempotent: !!flags.idempotent, RequiresUI: !!flags.ui }
    },
    Handler: async (c, o) => {
      try {
        return await handler(c, o)
      } catch (error) {
        return { Error: { Code: "EXECUTION_FAILED", Message: String(error) } }
      }
    }
  })
  if (result.Error) throw Error(result.Error.Message)
}
// Persist before opening the editor so closing it without edits keeps the capture.
async function saveCapture(ctx: Context, name: string, text: string, path: string) {
  const document = await fromInput(name === text ? "" : name, text, path, attachments)
  if (empty(document)) return
  const entry = draft()
  await store.save(ctx, entry, document, "")
  await windows.open(ctx, entry)
}

function newRow(): Result {
  return {
    Id: "notes:new",
    IdentityKey: "note:new",
    Title: i18n("new"),
    SubTitle: i18n("new_subtitle"),
    Icon: icon,
    Score: 1000000,
    Actions: [{ Id: "new", Name: i18n("action_new"), ContextData: { noteId: "new" }, Action: async c => windows.open(c, draft()) }]
  }
}
function noteRow(entry: Entry): Result {
  const n = entry.note,
    context = { noteId: n.id }
  const fresh = async (c: Context) => {
    const entry = await store.get(c, n.id)
    if (!entry) throw Error("Note no longer exists")
    return entry
  }
  const group = n.pinnedAt ? "favorites" : Date.now() - n.updatedAt < 86400000 ? "today" : Date.now() - n.updatedAt < 172800000 ? "yesterday" : "history"
  const exports = (["md", "txt", "html"] as Format[]).map((format, i) => ({
    Id: "export-" + format,
    Name: i18n("action_export_" + ["markdown", "text", "html"][i]),
    ContextData: context,
    Action: async (c: Context) => windows.open(c, await fresh(c), "export", format)
  }))
  return {
    Id: n.id,
    IdentityKey: "note:" + n.id,
    Title: title(n.document) || i18n("new"),
    SubTitle: new Date(n.updatedAt).toLocaleString(),
    Icon: icon,
    Score: n.pinnedAt || n.updatedAt,
    Group: i18n("group_" + group),
    GroupScore: { favorites: 100, today: 90, yesterday: 80, history: 10 }[group],
    Preview: { PreviewType: "markdown", PreviewData: markdown(n.document, id => pathToFileURL(join(attachments, id)).href) },
    Actions: [
      { Id: "open", Name: i18n("action_open"), IsDefault: true, ContextData: context, Action: async c => windows.open(c, await fresh(c)) },
      {
        Id: "pin",
        Name: i18n(n.pinnedAt ? "action_remove_favorite" : "action_add_favorite"),
        PreventHideAfterAction: true,
        ContextData: context,
        Action: async c => {
          await store.favorite(c, n.id)
          await store.api.RefreshQuery(c, { PreserveSelectedIndex: true })
        }
      },
      {
        Id: "copy-link",
        Name: i18n("action_copy_link"),
        ContextData: context,
        Action: async c => {
          await store.api.Copy(c, { type: "text", text: noteLink(n.id) })
        }
      },
      ...exports,
      { Id: "delete", Name: i18n("action_delete"), ContextData: context, Action: async c => windows.open(c, await fresh(c), "delete") }
    ]
  }
}
export const plugin: Plugin = {
  init: async (ctx, params) => {
    store = new Store(params.API as StorageAPI)
    const folder = await store.api.GetDataFolder(ctx, {})
    if (!folder.Success) throw Error(folder.ErrMsg)
    attachments = store.attachments = join(folder.Path, "attachments")
    windows = new NoteWindows(store, attachments)
    if (store.api.RegisterResultAction) {
      const registration = await store.api.RegisterResultAction(ctx, {
        Action: { Id: "save_to_notes", Name: i18n("action_save"), Icon: icon, Matcher: { Types: ["text", "image", "file", "directory"] } },
        Handler: (c, { Payload }) => saveCapture(c, Payload.Title || "", Payload.Text || Payload.URL || "", Payload.Path || "")
      })
      if (!registration.Success) throw Error(registration.ErrMsg || "Unable to register Save to Notes")
    }
    await store.api.OnSettingChanged(ctx, (c, key) => {
      store.invalidate(key)
      return windows.settingsChanged(c, key)
    })
    await store.api.OnDeepLink(ctx, async (c, args) => {
      if ((!args.action || args.action === "toggle") && (await windows.toggle(ctx))) return
      let entry: Entry | undefined
      if (args.action === "open") entry = await store.get(c, args.id)
      else if (args.action !== "new") entry = await store.get(c, await store.api.GetSetting(c, "currentNoteId"))
      if (!entry && args.action === "open") return
      await windows.open(c, entry || draft())
    })
    await store.api.OnMRURestore(ctx, async (c, mru) => {
      const id = mru.ContextData.noteId
      if (id === "new") return newRow()
      const entry = await store.get(c, id)
      if (!entry) return null
      return { ...noteRow(entry), Group: "", GroupScore: 0 }
    })
    await register(
      ctx,
      "create_note",
      i18n("tool_create_note"),
      { ...obj({ title: str, text: str, path: str }), anyOf: [{ required: ["text"] }, { required: ["path"] }] },
      obj({ noteId: str }, ["noteId"]),
      async (c, { Arguments: a }) => {
        const doc = await fromInput(String(a.title || ""), String(a.text || ""), String(a.path || "").trim(), attachments)
        if (empty(doc)) throw Error("Note content is empty")
        const entry = draft()
        await store.save(c, entry, doc, "")
        return { Output: { noteId: entry.note.id } }
      }
    )
    await register(
      ctx,
      "open_note",
      i18n("tool_open_note"),
      obj({ noteId: str }, ["noteId"]),
      obj({}),
      async (c, { Arguments: a }) => {
        const entry = await store.get(c, String(a.noteId))
        if (!entry) return { Error: { Code: "NOTE_NOT_FOUND", Message: "Note not found" } }
        await windows.open(c, entry)
        return { Output: {} }
      },
      { ui: true }
    )
    const digest = { type: "string", pattern: "^[a-f0-9]{64}$" }
    await register(
      ctx,
      "preview_note_imports",
      i18n("tool_preview_imports"),
      obj({ items: { type: "array", maxItems: 512, items: obj({ fingerprint: str, titleHash: digest, bodyHash: digest }, ["fingerprint", "titleHash", "bodyHash"]) } }, ["items"]),
      obj({ statuses: { type: "array", items: { type: "string", enum: ["new", "exists", "conflict"] } } }, ["statuses"]),
      async (c, { Arguments: a }) => {
        const lookup = importLookup(await store.notes(c, true))
        return { Output: { statuses: (a.items as ImportCandidate[]).map(lookup) } }
      },
      { readOnly: true, idempotent: true }
    )
    // Two callers can preview the same missing note. Serialize the final check and write.
    let importQueue = Promise.resolve()
    await register(
      ctx,
      "import_note",
      i18n("tool_create_note"),
      obj({ source: str, sourceId: str, fingerprint: str, title: str, body: str, document: { type: "object" } }),
      obj({ status: str }, ["status"]),
      async (c, { Arguments: a }) => {
        const result = importQueue.then(() => importNote(c, store, a))
        importQueue = result.then(
          () => undefined,
          () => undefined
        )
        return { Output: { status: await result } }
      },
      { idempotent: true }
    )
  },
  query: async (ctx, q) => {
    if (q.Type === "selection") {
      // Older hosts supply their own Notes selection row.
      if (!store.api.RegisterResultAction) return { Results: [] }
      let text = "",
        path = ""
      if (q.Selection.Type === "text") {
        text = q.Selection.Text
        const candidate = text.trim()
        if (!candidate) return { Results: [] }
        if (
          isAbsolute(candidate) &&
          (await stat(candidate).then(
            () => true,
            () => false
          ))
        ) {
          path = candidate
          text = ""
        }
      } else if (q.Selection.Type === "file" && q.Selection.FilePaths.length === 1) {
        path = q.Selection.FilePaths[0]
      } else return { Results: [] }
      return { Results: [{ Title: i18n("action_save"), Icon: icon, Actions: [{ Name: i18n("action_save"), Action: c => saveCapture(c, "", text, path) }] }] }
    }
    if (q.Command === "new") return { Results: [newRow()] }
    const search = q.Search.trim().toLocaleLowerCase()
    const notes = (await store.notes(ctx)).filter(e => !empty(e.note.document))
    const scores = search ? await store.match(ctx, notes, search) : undefined
    const results = notes
      .filter(e => !scores || scores.has(e.note.id))
      .map(e => {
        const row = noteRow(e)
        if (scores) row.Score = scores.get(e.note.id)
        return row
      })
    if (!results.length) results.push({ ...newRow(), Title: i18n("no_results"), SubTitle: i18n("no_results_subtitle") })
    return { Results: results }
  }
}
