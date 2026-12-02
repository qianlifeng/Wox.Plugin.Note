import { sidebarRows } from "./sidebar"
import type { Group, Placement, Store } from "./storage"
import type { Context } from "@wox-launcher/wox-plugin"

export type Position = "before" | "inside" | "after"

// Use the same visible order as the sidebar, including legacy notes with no placement.
// Compare-and-set the affected sibling list and destination ancestry in one transaction.
export async function dropRow(ctx: Context, store: Store, sourceKey: string, targetKey: string, position: Position) {
  if (sourceKey === targetKey || !["before", "after", "inside"].includes(position)) return
  const [notes, groupRecords, placementRecords] = await Promise.all([store.notes(ctx), store.rows<Group>(ctx, "group:", g => g.id), store.rows<Placement>(ctx, "placement:", p => p.noteId)])
  const groups = new Map(groupRecords.map(r => [r.value.id, r.value]))
  const placements = new Map(placementRecords.map(r => [r.value.noteId, r.value]))
  const rows = sidebarRows(notes, groups, placements, Object.fromEntries([...groups.keys()].map(id => [id, true])), "")
  const key = (row: (typeof rows)[number]) => (row.group ? "expand/" : "open/") + row.id
  const source = rows.find(r => key(r) === sourceKey),
    target = rows.find(r => key(r) === targetKey)
  if (!source || (!target && targetKey !== "root")) return
  if (position === "inside" ? target && !target.group : !target || target.group !== source.group) return
  const parent = position === "inside" ? target?.id || "" : target!.parent
  const ancestors = new Set<string>()
  for (let id = parent; id; id = groups.get(id)?.parentId || "") {
    if (ancestors.has(id) || (source.group && id === source.id)) return
    ancestors.add(id)
  }
  const siblings = rows.filter(r => r.group === source.group && r.parent === parent && r.id !== source.id)
  const index = position === "inside" ? siblings.length : siblings.findIndex(r => r.id === target!.id) + (position === "after" ? 1 : 0)
  siblings.splice(index, 0, source)
  const edits: Parameters<Store["apply"]>[1] = []
  const records = new Map<string, string>([...groupRecords.map(r => ["group:" + r.value.id, r.raw] as const), ...placementRecords.map(r => ["placement:" + r.value.noteId, r.raw] as const)])
  for (const [order, row] of siblings.entries()) {
    const k = (row.group ? "group:" : "placement:") + row.id
    const raw = records.get(k)
    const value = raw ? JSON.parse(raw) : { noteId: row.id }
    edits.push({
      Key: k,
      Value: value.parentId === parent && value.order === order ? raw : JSON.stringify({ ...value, parentId: parent, order }),
      ...(raw ? { ExpectedValue: raw } : { ExpectMissing: true })
    })
  }
  for (const id of ancestors) {
    const k = "group:" + id,
      raw = records.get(k)
    if (raw) edits.push({ Key: k, Value: raw, ExpectedValue: raw })
  }
  if (!source.group) {
    const note = notes.find(n => n.note.id === source.id)!
    edits.push({ Key: "note:" + source.id, Value: note.raw, ExpectedValue: note.raw })
  }
  await store.apply(ctx, edits)
}
