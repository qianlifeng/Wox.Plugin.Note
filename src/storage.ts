import { randomUUID } from "node:crypto"
import type { Context, PublicAPI } from "@wox-launcher/wox-plugin"
import { unlink } from "node:fs/promises"
import { join } from "node:path"
import { empty, exportText, fromMarkdown, title } from "./document"
import type { Document } from "./document"

export const pluginID = "4d8b0a4e-1fd5-4d96-9c51-6d64793683fa"
export const noteLink = (id: string) => "wox://plugin/" + pluginID + "?action=open&id=" + encodeURIComponent(id)
type Edit = { Key: string; Value?: string; Delete?: boolean; ExpectedValue?: string; ExpectMissing?: boolean; IsLocal?: boolean }
// Keep older hosts usable until the SDK exposing result actions is published.
export type NoteActionSubject = {
  Payload: { Type: "text" | "image" | "file" | "directory"; Text?: string; Path?: string; URL?: string; Title?: string }
  Source: { PluginId: string; Title: string }
}
export interface StorageAPI extends PublicAPI {
  RegisterResultAction?(
    ctx: Context,
    option: {
      Action: { Id: string; Name: string; Icon: { ImageType: "relative"; ImageData: string }; Matcher: { Types: string[] } }
      Handler: (ctx: Context, subject: NoteActionSubject) => Promise<void>
    }
  ): Promise<{ Success: boolean; ErrMsg?: string }>
  MatchStrings(ctx: Context, option: { Query: string; Candidates: string[] }): Promise<{ Matches: { Matched: boolean; Score: number }[] }>
  ListSettings(
    ctx: Context,
    option: { Prefix: string; Cursor?: string; Limit?: number }
  ): Promise<{ Success: boolean; Items: { Key: string; Value: string }[] | null; NextCursor: string; ErrMsg: string }>
  SetSettings(ctx: Context, option: { Items: Edit[] }): Promise<{ Success: boolean; ConflictKey: string; ErrMsg: string }>
  GetDataFolder(ctx: Context, option: Record<string, never>): Promise<{ Success: boolean; Path: string; ErrMsg: string }>
}
export type Note = {
  id: string
  document: Document
  schemaVersion: number
  revision: string
  createdAt: number
  updatedAt: number
  pinnedAt?: number
  deletedAt?: number
  importFingerprint?: string
  importSource?: string
}
export type Entry = { note: Note; raw?: string }
export type Group = { id: string; name: string; parentId: string; order: number; deleted?: boolean }
export type Placement = { noteId: string; parentId: string; order: number }
export function draft(document = fromMarkdown("")): Entry {
  const ts = Date.now()
  return { note: { schemaVersion: 1, id: randomUUID(), revision: randomUUID(), document, createdAt: ts, updatedAt: ts } }
}

export class Store {
  attachments = ""
  openDocuments: () => Document[] = () => []
  private notesCache?: Entry[]
  private notesEpoch = 0
  private treeCache?: { groups: Map<string, Group>; placements: Map<string, Placement> }
  private treeEpoch = 0
  constructor(readonly api: StorageAPI) {}

  invalidate(key?: string) {
    if (!key || key.startsWith("note:")) {
      this.notesCache = undefined
      this.notesEpoch++
    }
    if (!key || key.startsWith("group:") || key.startsWith("placement:")) {
      this.treeCache = undefined
      this.treeEpoch++
    }
  }

  // Score titles and bodies together with the same pinyin and fuzzy matching as the launcher.
  async match(ctx: Context, notes: Entry[], query: string, path?: (entry: Entry) => string) {
    const scores = new Map<string, number>()
    for (let start = 0; start < notes.length; start += 100) {
      const page = notes.slice(start, start + 100)
      const result = await this.api.MatchStrings(ctx, { Query: query, Candidates: page.flatMap(e => [title(e.note.document), [path?.(e), exportText(e.note.document)].filter(Boolean).join(" ")]) })
      for (const [i, e] of page.entries()) {
        const [heading, body] = result.Matches.slice(2 * i, 2 * i + 2)
        if (heading.Matched || body.Matched) scores.set(e.note.id, Math.max(heading.Matched ? heading.Score * 2 : 0, body.Matched ? body.Score : 0))
      }
    }
    return scores
  }

  // Only consider files removed by this edit. Other persisted notes, including trash,
  // and unsaved editor snapshots may still reference a shared attachment.
  async cleanAttachments(ctx: Context, previous: Document, next?: Document) {
    if (!this.attachments) return
    const ids = (doc: Document) => doc.blocks.flatMap(b => (b.image?.id && !b.image.url ? [b.image.id] : []))
    const removed = new Set(ids(previous).filter(id => id !== "." && id !== ".." && !/[\\/:]/.test(id) && !id.includes("\0")))
    if (next) for (const id of ids(next)) removed.delete(id)
    if (!removed.size) return
    try {
      const records = await this.rows<Note>(ctx, "note:", n => (Array.isArray(n.document?.blocks) ? n.id : ""))
      for (const doc of [...records.map(r => r.value.document), ...this.openDocuments()]) for (const id of ids(doc)) removed.delete(id)
      for (const id of removed) {
        try {
          await unlink(join(this.attachments, id))
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error
        }
      }
    } catch (error) {
      await this.api.Log(ctx, "Warning", "Could not clean unused note images: " + String(error))
    }
  }
  async rows<T>(ctx: Context, prefix: string, id: (v: T) => string): Promise<{ value: T; raw: string }[]> {
    const result: { value: T; raw: string }[] = []
    let cursor = ""
    do {
      const page = await this.api.ListSettings(ctx, { Prefix: prefix, Cursor: cursor, Limit: 200 })
      if (!page.Success) throw Error(page.ErrMsg)
      for (const { Key, Value } of page.Items || []) {
        try {
          const value: T = JSON.parse(Value)
          if (id(value) && Key === prefix + id(value)) result.push({ value, raw: Value })
        } catch {
          /* Ignore individual malformed legacy records. */
        }
      }
      cursor = page.NextCursor
    } while (cursor)
    return result
  }
  async notes(ctx: Context, fresh = false): Promise<Entry[]> {
    if (!fresh && this.notesCache) return [...this.notesCache]
    const epoch = this.notesEpoch
    const entries = (await this.rows<Note>(ctx, "note:", v => (v.document?.blocks instanceof Array ? v.id : "")))
      .filter(r => !r.value.deletedAt)
      .map(r => ({ note: r.value, raw: r.raw }))
      .sort((a, b) => (b.note.pinnedAt || 0) - (a.note.pinnedAt || 0) || b.note.updatedAt - a.note.updatedAt)
    if (this.notesEpoch === epoch) this.notesCache = entries
    return [...entries]
  }
  async get(ctx: Context, id: string): Promise<Entry | undefined> {
    if (!id) return
    const raw = await this.api.GetSetting(ctx, "note:" + id)
    if (!raw) return
    const note: Note = JSON.parse(raw)
    if (note.id === id && !note.deletedAt && Array.isArray(note.document?.blocks)) return { note, raw }
    return undefined
  }
  async apply(ctx: Context, edits: Edit[]) {
    const result = await this.api.SetSettings(ctx, { Items: edits })
    if (!result.Success) throw Error(result.ErrMsg)
    for (const edit of edits) this.invalidate(edit.Key)
  }
  async save(ctx: Context, entry: Entry, document: Document, conflictLabel: string, closing = false): Promise<void> {
    if (empty(document)) {
      if (closing && entry.raw) await this.remove(ctx, entry)
      return
    }
    if (entry.raw && JSON.stringify(document) === JSON.stringify(entry.note.document)) return
    const previous = entry.note.document
    let note = { ...entry.note, document, revision: randomUUID(), updatedAt: Date.now() }
    let raw = JSON.stringify(note)
    const result = await this.api.SetSettings(ctx, { Items: [{ Key: "note:" + note.id, Value: raw, ...(entry.raw === undefined ? { ExpectMissing: true } : { ExpectedValue: entry.raw }) }] })
    if (!result.Success) {
      if (!result.ConflictKey) throw Error(result.ErrMsg)
      const latest = await this.get(ctx, note.id)
      if (latest && entry.raw && JSON.stringify(latest.note.document) === JSON.stringify(entry.note.document)) {
        // A favorite or metadata change can be carried forward without forking the text.
        note = { ...latest.note, document, revision: randomUUID(), updatedAt: Date.now() }
        raw = JSON.stringify(note)
        const retry = await this.api.SetSettings(ctx, { Items: [{ Key: "note:" + note.id, Value: raw, ExpectedValue: latest.raw }] })
        if (retry.Success) {
          this.invalidate("note:" + note.id)
          Object.assign(entry, { note, raw })
          await this.cleanAttachments(ctx, previous, document)
          return
        }
        if (!retry.ConflictKey) throw Error(retry.ErrMsg)
      }
      // Another editor or device advanced the record. Continue this window on the preserved draft.
      const original = note.id,
        copy = draft(document).note
      const blocks = document.blocks.map(b => ({ ...b })),
        heading = blocks.find(b => b.text?.trim())
      if (heading) heading.text += " (" + conflictLabel + ")"
      else blocks.unshift({ id: randomUUID(), type: "heading1", text: conflictLabel })
      note = { ...copy, revision: randomUUID(), document: { ...document, blocks } }
      raw = JSON.stringify(note)
      const edits: Edit[] = [{ Key: "note:" + note.id, Value: raw, ExpectMissing: true }]
      const location = await this.api.GetSetting(ctx, "placement:" + original)
      if (location) edits.push({ Key: "placement:" + note.id, Value: JSON.stringify({ ...JSON.parse(location), noteId: note.id }), ExpectMissing: true })
      await this.apply(ctx, edits)
    }
    this.invalidate("note:" + note.id)
    Object.assign(entry, { note, raw })
    await this.cleanAttachments(ctx, previous, document)
  }
  async remove(ctx: Context, entry: Entry) {
    if (!entry.raw) return
    await this.apply(ctx, [
      { Key: "note:" + entry.note.id, Delete: true, ExpectedValue: entry.raw },
      { Key: "placement:" + entry.note.id, Delete: true }
    ])
    entry.raw = undefined
    await this.cleanAttachments(ctx, entry.note.document)
  }
  async favorite(ctx: Context, id: string) {
    const entry = await this.get(ctx, id)
    if (!entry) return
    const note = { ...entry.note, revision: randomUUID(), updatedAt: Date.now(), pinnedAt: entry.note.pinnedAt ? 0 : Date.now() }
    await this.apply(ctx, [{ Key: "note:" + id, Value: JSON.stringify(note), ExpectedValue: entry.raw }])
  }
  async tree(ctx: Context, fresh = false) {
    if (!fresh && this.treeCache) return this.treeCache
    const epoch = this.treeEpoch
    const [groups, placements] = await Promise.all([this.rows<Group>(ctx, "group:", g => g.id), this.rows<Placement>(ctx, "placement:", p => p.noteId)])
    const result = { groups: new Map(groups.map(g => [g.value.id, g.value])), placements: new Map(placements.map(p => [p.value.noteId, p.value])) }
    if (this.treeEpoch === epoch) this.treeCache = result
    return result
  }
  async updateGroup(ctx: Context, id: string, change: Partial<Pick<Group, "name" | "parentId" | "deleted">>) {
    const key = "group:" + id,
      raw = await this.api.GetSetting(ctx, key)
    if (!raw) throw Error("Group no longer exists")
    const edits: Edit[] = [{ Key: key, ExpectedValue: raw, Value: JSON.stringify({ ...JSON.parse(raw), ...change }) }]
    if (change.parentId) {
      const groups = new Map((await this.rows<Group>(ctx, "group:", g => g.id)).map(row => [row.value.id, row]))
      const seen = new Set([id])
      for (let parent = change.parentId; parent; ) {
        if (seen.has(parent)) throw Error("Cannot move a group into its descendant")
        const row = groups.get(parent)
        if (!row || row.value.deleted) throw Error("Destination group no longer exists")
        seen.add(parent)
        // Guard the full ancestry against simultaneous moves from another window.
        edits.push({ Key: "group:" + parent, ExpectedValue: row.raw, Value: row.raw })
        parent = row.value.parentId
      }
    }
    await this.apply(ctx, edits)
  }
  async move(ctx: Context, noteId: string, parentId: string) {
    const key = "placement:" + noteId,
      raw = await this.api.GetSetting(ctx, key)
    await this.apply(ctx, [{ Key: key, Value: JSON.stringify({ noteId, parentId, order: Date.now() }), ...(raw ? { ExpectedValue: raw } : { ExpectMissing: true }) }])
  }
  async group(ctx: Context, name: string, parentId: string, noteId?: string) {
    if (!name.trim()) return
    const id = randomUUID()
    const edits: Edit[] = [{ Key: "group:" + id, Value: JSON.stringify({ id, name: name.trim(), parentId, order: Date.now() }), ExpectMissing: true }]
    if (noteId) {
      const key = "placement:" + noteId
      const previous = await this.api.GetSetting(ctx, key)
      edits.push({ Key: key, Value: JSON.stringify({ noteId, parentId: id, order: Date.now() }), ...(previous ? { ExpectedValue: previous } : { ExpectMissing: true }) })
    }
    await this.apply(ctx, edits)
    return id
  }
}

// Damaged parent cycles and missing groups must leave their notes reachable.
export function groupPath(parent: string, groups: Map<string, Group>): string {
  const path: string[] = [],
    visited = new Set<string>()
  while (parent) {
    const group = groups.get(parent)
    if (!group || visited.has(parent)) return ""
    visited.add(parent)
    if (!group.deleted) path.unshift(group.name)
    parent = group.parentId
  }
  return path.join(" / ")
}
