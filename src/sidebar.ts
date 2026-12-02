import { plain, title } from "./document"
import { groupPath } from "./storage"
import type { Entry, Group, Placement } from "./storage"

export type SidebarRow = { group: boolean; id: string; parent: string; label: string; depth: number; expanded?: boolean }

// Keep empty groups visible and orphaned notes reachable, including records received out of order.
export function sidebarRows(
  notes: Entry[],
  groups: Map<string, Group>,
  placements: Map<string, Placement>,
  expanded: Record<string, boolean>,
  search: string,
  scores?: Map<string, number>
): SidebarRow[] {
  const folders = new Map<string, Group[]>()
  const entries = new Map<string, Entry[]>()
  function parentOf(id: string): string {
    if (!groupPath(id, groups)) return ""
    while (groups.get(id)?.deleted) id = groups.get(id)!.parentId
    return id
  }
  for (const g of groups.values()) {
    if (g.deleted) continue
    const parent = parentOf(g.parentId)
    if (!folders.has(parent)) folders.set(parent, [])
    folders.get(parent)!.push(g)
  }
  const query = search.trim().toLocaleLowerCase()
  for (const e of notes) {
    const parent = parentOf(placements.get(e.note.id)?.parentId || "")
    if (scores ? !scores.has(e.note.id) : query && !(groupPath(parent, groups) + " " + plain(e.note.document)).toLocaleLowerCase().includes(query)) continue
    if (!entries.has(parent)) entries.set(parent, [])
    entries.get(parent)!.push(e)
  }
  const rows: SidebarRow[] = []
  const appendNotes = (parent: string, items: Entry[], depth: number) => {
    items.sort((a, b) => {
      const x = placements.get(a.note.id),
        y = placements.get(b.note.id)
      if (x && !y) return -1
      if (y && !x) return 1
      const order = x && y ? x.order - y.order : b.note.updatedAt - a.note.updatedAt
      return order || a.note.id.localeCompare(b.note.id)
    })
    for (const e of items) rows.push({ group: false, id: e.note.id, parent, depth, label: title(e.note.document) })
  }
  if (query) {
    for (const [parent, items] of entries) appendNotes(parent, items, 0)
    if (scores) rows.sort((a, b) => scores.get(b.id)! - scores.get(a.id)!)
  } else {
    const visit = (parent: string, depth: number) => {
      const children = folders.get(parent) || []
      children.sort((a, b) => a.order - b.order || a.id.localeCompare(b.id))
      for (const group of children) {
        rows.push({ group: true, id: group.id, parent, depth, label: group.name, expanded: !!expanded[group.id] })
        if (expanded[group.id]) visit(group.id, depth + 1)
      }
      appendNotes(parent, entries.get(parent) || [], depth)
    }
    visit("", 0)
  }
  return rows
}
