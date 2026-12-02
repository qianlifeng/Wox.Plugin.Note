import type { Context } from "@wox-launcher/wox-plugin"
import { createHash, randomUUID } from "node:crypto"
import { exportText, title } from "./document"
import type { Document } from "./document"
import { draft, Store } from "./storage"
import type { Entry } from "./storage"

export type ImportCandidate = { fingerprint: string; titleHash: string; bodyHash: string }

function hash(value: string): string {
  return createHash("sha256").update(value).digest("hex")
}

// Preserve the visible list markers used by Raycast and by the built-in importer.
// Older records may hold the title and the entire body in one paragraph.
function importBody(doc: Document): string {
  const value = exportText(doc).replace(/\r\n/g, "\n")
  const heading = title(doc)
  return (value.startsWith(heading) ? value.slice(heading.length) : value).replace(/^\n+|\n+$/g, "")
}

// Both preview and apply use the same decisions. A changed imported record takes
// precedence over an unrelated note that happens to contain the incoming text.
export function importLookup(entries: Entry[]) {
  const byFingerprint = new Map<string, string>()
  const byContent = new Set<string>()
  for (const { note } of entries) {
    const body = hash(importBody(note.document))
    if (note.importFingerprint && !byFingerprint.has(note.importFingerprint)) byFingerprint.set(note.importFingerprint, body)
    byContent.add(hash(title(note.document)) + body)
  }
  return (item: ImportCandidate): "new" | "exists" | "conflict" => {
    const previous = byFingerprint.get(item.fingerprint)
    if (previous !== undefined) return previous === item.bodyHash ? "exists" : "conflict"
    return byContent.has(item.titleHash + item.bodyHash) ? "exists" : "new"
  }
}

export async function importNote(ctx: Context, store: Store, args: Record<string, unknown>) {
  const name = String(args.title || "").trim(),
    body = String(args.body || "").replace(/\r\n/g, "\n")
  const structured = args.document as Document | undefined
  if (!name && !structured?.blocks?.length) throw Error("Missing note title")
  const document: Document = structured?.blocks?.length ? structured : { version: 1, blocks: [{ id: randomUUID(), type: "paragraph", text: body ? name + "\n\n" + body : name }] }
  const fingerprint = String(args.fingerprint || "").trim()
  const notes = await store.notes(ctx, true)
  const status = importLookup(notes)({ fingerprint, titleHash: hash(name || title(document)), bodyHash: hash(body || importBody(document)) })
  if (status !== "new") return status
  const entry = draft()
  entry.note.importSource = String(args.source || "")
  entry.note.importFingerprint = fingerprint
  const taken = new Set(notes.map(n => title(n.note.document)))
  const base = title(document)
  let suffix = 2
  if (taken.has(base)) {
    while (taken.has(base + " (" + suffix + ")")) suffix++
    const heading = document.blocks.find(b => b.text?.trim())
    if (heading?.text) heading.text = heading.text.replace(base, () => base + " (" + suffix + ")")
  }
  await store.save(ctx, entry, document, "")
  return "imported"
}
