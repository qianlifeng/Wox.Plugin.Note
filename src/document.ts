import { randomUUID } from "node:crypto"
import { marked } from "marked"
import type { Token, Tokens, TokensList } from "marked"
import { basename, extname, join } from "node:path"
import { copyFile, mkdir, readFile, stat } from "node:fs/promises"
import { constants } from "node:fs"

export type Span = { start: number; end: number; bold?: boolean; italic?: boolean; underline?: boolean; strike?: boolean; code?: boolean; link?: string }
type Cell = { text?: string; spans?: Span[] }
type Picture = { id: string; fileName?: string; url?: string; width?: number; height?: number; scale?: number }
type Block = Cell & { id: string; type: string; checked?: boolean; indent?: number; image?: Picture; table?: { headerRows?: number; rows: Cell[][] } }
export type Document = { version: number; blocks: Block[] }
const block = (type: string, payload: Partial<Block> = {}): Block => ({ id: randomUUID(), type, ...payload })
const unescapeText = (s: string) => s.replace(/&(amp|lt|gt|quot|#39);/g, (_, key: string) => ({ amp: "&", lt: "<", gt: ">", quot: '"', "#39": "'" })[key] || _)

// Span offsets use Unicode code points, as required by the native editor.
function inline(tokens: Token[]): Cell {
  let text = "",
    offset = 0
  const spans: Span[] = []
  function visit(tokens: Token[], style: Partial<Span> = {}) {
    for (const node of tokens) {
      const next = { ...style }
      switch (node.type) {
        case "strong":
          next.bold = true
          break
        case "em":
          next.italic = true
          break
        case "del":
          next.strike = true
          break
        case "codespan":
          next.code = true
          break
        case "link":
          next.link = node.href
          break
      }
      if ("tokens" in node && node.tokens?.length) {
        visit(node.tokens, next)
        continue
      }
      const value = unescapeText(node.type === "br" ? "\n" : "text" in node ? node.text : node.raw)
      const start = offset
      text += value
      offset += Array.from(value).length
      if (offset > start && Object.keys(next).length) spans.push({ start, end: offset, ...next })
    }
  }
  visit(tokens)
  return { text, ...(spans.length ? { spans } : {}) }
}

export function fromMarkdown(source: string): Document {
  const blocks: Block[] = []
  function visit(tokens: Token[] | TokensList, indent = 0) {
    for (const token of tokens) {
      switch (token.type) {
        case "space":
          break
        case "heading":
          blocks.push(block("heading" + Math.min(3, token.depth), inline(token.tokens || [])))
          break
        case "hr":
          blocks.push(block("divider"))
          break
        case "code":
          blocks.push(block("code", { text: token.text }))
          break
        case "blockquote":
          blocks.push(block("quote", inline(token.tokens || [])))
          break
        case "table": {
          const rows = [token.header, ...token.rows].map((row: Tokens.TableCell[]) => row.map(c => inline(c.tokens)))
          blocks.push(block("table", { table: { headerRows: 1, rows } }))
          break
        }
        case "list":
          for (const item of token.items as Tokens.ListItem[]) {
            const children = item.tokens.filter(t => t.type !== "list")
            blocks.push(block(item.task ? "task" : token.ordered ? "ordered" : "bullet", { ...inline(children), indent: Math.min(2, indent), ...(item.task ? { checked: item.checked } : {}) }))
            visit(
              item.tokens.filter(t => t.type === "list"),
              indent + 1
            )
          }
          break
        case "paragraph":
        case "text": {
          const pieces: Token[] = ("tokens" in token && token.tokens) || [token]
          let pending: Token[] = []
          for (const t of pieces) {
            if (t.type === "image" && /^(https?:\/\/|notes-image:|attachments\/)/.test(t.href)) {
              if (pending.length) blocks.push(block("paragraph", inline(pending)))
              pending = []
              const local = /^(?:notes-image:|attachments\/)([^?]+)/.exec(t.href)
              const image = local ? { id: local[1], fileName: t.text } : { id: "", url: t.href, fileName: t.text }
              blocks.push(block("image", { image }))
            } else pending.push(t)
          }
          if (pending.length) blocks.push(block("paragraph", inline(pending)))
          break
        }
        default:
          blocks.push(block("paragraph", { text: token.raw }))
      }
    }
  }
  visit(marked.lexer(source))
  return { version: 1, blocks: blocks.length ? blocks : [block("paragraph")] }
}

export function plain(doc: Document): string {
  return doc.blocks.map(b => b.table?.rows.map(row => row.map(c => c.text || "").join("\t")).join("\n") ?? b.image?.fileName ?? b.text ?? "").join("\n")
}
export const title = (doc: Document) =>
  plain(doc)
    .split("\n")
    .map(l => l.trim())
    .find(Boolean) || ""
export const empty = (doc: Document) => !doc.blocks.some(b => b.image || b.table || b.type === "divider" || b.text?.trim())

export function exportText(doc: Document): string {
  let ordered = 1
  const lines: string[] = []
  for (const block of doc.blocks) {
    let prefix = ""
    const text = block.text || ""
    switch (block.type) {
      case "bullet":
      case "ordered":
      case "task": {
        const marker = block.type === "bullet" ? "• " : block.type === "ordered" ? ordered++ + ". " : block.checked ? "☑ " : "☐ "
        prefix = "    ".repeat(Math.max(0, Math.min(2, block.indent || 0))) + marker
        break
      }
      case "quote":
        prefix = "> "
        break
      case "divider":
        lines.push("────────")
        continue
      case "image":
        if (block.image) lines.push(block.image.fileName || block.image.id)
        continue
      case "table":
        if (block.table) lines.push(block.table.rows.map(row => row.map(cell => cell.text || "").join("\t")).join("\n"))
        continue
      default:
        ordered = 1
    }
    if (prefix || text.trim()) lines.push(prefix + text)
  }
  return lines.join("\n")
}

const escapeHTML = (text: string) => text.replace(/[&<>"']/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!)
const listBlock = (type: string) => ["bullet", "ordered", "task"].includes(type)

// Encode structured runs directly; plain text containing Markdown or HTML is still literal in HTML export.
function rich(cell: Cell, asHTML = false): string {
  const chars = Array.from(cell.text || ""),
    spans = cell.spans || []
  const boundaries = [...new Set([0, chars.length, ...spans.flatMap(s => [s.start, s.end])])].sort((a, b) => a - b)
  return boundaries
    .slice(1)
    .map((end, i) => {
      const start = boundaries[i]
      const styles = Object.assign({}, ...spans.filter(s => s.start <= start && s.end >= end)) as Partial<Span>
      let value = chars.slice(start, end).join("")
      if (asHTML) {
        value = escapeHTML(value)
        for (const [active, tag] of [
          [styles.code, "code"],
          [styles.bold, "strong"],
          [styles.italic, "em"],
          [styles.underline, "u"],
          [styles.strike, "s"]
        ] as const) {
          if (active) value = "<" + tag + ">" + value + "</" + tag + ">"
        }
        return styles.link && /^(https?:\/\/|mailto:)/i.test(styles.link) ? '<a href="' + escapeHTML(styles.link) + '">' + value + "</a>" : value
      }
      value = value.replace(/\\/g, "\\\\")
      if (styles.code) value = "`" + value + "`"
      if (styles.bold) value = "**" + value + "**"
      if (styles.italic) value = "*" + value + "*"
      if (styles.strike) value = "~~" + value + "~~"
      if (styles.underline) value = "<u>" + value + "</u>"
      return styles.link ? "[" + value + "](" + styles.link + ")" : value
    })
    .join("")
}
export function markdown(doc: Document, attachment?: (id: string) => string): string {
  const counters = [1, 1, 1]
  const lines: string[] = []
  let previous = ""
  for (let i = 0; i < doc.blocks.length; i++) {
    const b = doc.blocks[i]
    if (lines.length && lines[lines.length - 1] && !(listBlock(previous) && listBlock(b.type))) lines.push("")
    if (!listBlock(b.type)) counters.fill(1)
    previous = b.type
    if (b.type === "code") {
      const code = [b.text || ""]
      while (doc.blocks[i + 1]?.type === "code") code.push(doc.blocks[++i].text || "")
      const body = code.join("\n")
      const fence = "`".repeat(Array.from(body.matchAll(/`+/g)).reduce((n, m) => Math.max(n, m[0].length + 1), 3))
      lines.push(fence + "\n" + body + "\n" + fence)
      continue
    }
    lines.push(markdownBlock(b, counters, attachment))
  }
  return lines.join("\n")
}

function markdownBlock(b: Block, counters: number[], attachment?: (id: string) => string): string {
  const txt = rich(b),
    indent = Math.max(0, Math.min(2, b.indent || 0)),
    pad = "    ".repeat(indent)
  switch (b.type) {
    case "heading1":
    case "heading2":
    case "heading3":
      return "#".repeat(Number(b.type.slice(-1))) + " " + txt
    case "bullet":
      return pad + "- " + txt
    case "ordered":
      counters.fill(1, indent + 1)
      return pad + counters[indent]++ + ". " + txt
    case "task":
      return pad + (b.checked ? "- [x] " : "- [ ] ") + txt
    case "divider":
      return "---"
    case "quote":
      return txt
        .split("\n")
        .map(s => "> " + s)
        .join("\n")
    case "image": {
      const image = b.image
      if (!image) return ""
      const url = imageURL(image, attachment)
      if (!url) return ""
      const params = new URLSearchParams()
      if (image.scale && image.scale < 100) params.set("scale", String(image.scale))
      if (image.width && image.height) {
        params.set("width", String(image.width))
        params.set("height", String(image.height))
      }
      const [base, fragment] = url.split(/#(.*)/s)
      const src = base + (params.size ? (base.includes("?") ? "&" : "?") + params : "") + (fragment === undefined ? "" : "#" + fragment)
      return "![" + (image.fileName || image.id || "").replace(/]/g, "") + "](" + src.replace(/\)/g, "%29") + ")"
    }
    case "table": {
      const rows = b.table?.rows || []
      const lines = rows.map(r => "| " + r.map(c => rich(c).replace(/\|/g, "\\|")).join(" | ") + " |")
      if (rows.length) lines.splice(1, 0, "| " + rows[0].map(() => "---").join(" | ") + " |")
      return lines.join("\n")
    }
    default:
      return txt
  }
}

function imageURL(image: Picture, attachment?: (id: string) => string): string {
  if (image.url) return /^https?:\/\//i.test(image.url) ? image.url : ""
  const id = image.id
  if (!id || id === "." || id === ".." || basename(id) !== id || /[\\/:]/.test(id)) return ""
  return attachment ? attachment(id) : "notes-image:" + id
}

export function html(doc: Document, attachment?: (id: string) => string): string {
  const lines = ['<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src &apos;none&apos;; img-src file: https: http:"><article>']
  let list = ""
  for (const b of doc.blocks) {
    const next = b.type === "ordered" ? "ol" : listBlock(b.type) ? "ul" : ""
    if (list !== next) {
      if (list) lines.push("</" + list + ">")
      if (next) lines.push("<" + next + ">")
      list = next
    }
    const content = rich(b, true)
    if (list) {
      const task = b.type === "task"
      lines.push(
        "<li" + (task ? ' data-task="true" data-checked="' + !!b.checked + '"' : "") + ">" + (task ? '<input type="checkbox" disabled' + (b.checked ? " checked" : "") + "> " : "") + content + "</li>"
      )
    } else if (b.type === "divider") lines.push("<hr>")
    else if (b.type === "code") lines.push("<pre><code>" + escapeHTML(b.text || "") + "</code></pre>")
    else if (b.type === "table" && b.table) {
      lines.push("<table>")
      for (const [index, row] of b.table.rows.entries()) {
        const tag = index < (b.table.headerRows || 0) ? "th" : "td"
        lines.push("<tr>" + row.map(c => "<" + tag + ">" + rich(c, true) + "</" + tag + ">").join("") + "</tr>")
      }
      lines.push("</table>")
    } else if (b.type === "image" && b.image) {
      const image = b.image,
        src = imageURL(image, attachment)
      if (!src) continue
      const attrs = [`alt="${escapeHTML(image.fileName || image.id || "")}"`, `src="${escapeHTML(src)}"`]
      if (image.id && !image.url) attrs.push(`data-notes-image="${escapeHTML(image.id)}"`)
      for (const key of ["width", "height", "scale"] as const) if (Number.isFinite(image[key]) && image[key]! > 0) attrs.push(`data-notes-image-${key}="${image[key]}"`)
      lines.push("<img " + attrs.join(" ") + ">")
    } else {
      const tag = ({ heading1: "h1", heading2: "h2", heading3: "h3", quote: "blockquote" } as Record<string, string>)[b.type] || "p"
      lines.push("<" + tag + ">" + content + "</" + tag + ">")
    }
  }
  if (list) lines.push("</" + list + ">")
  return lines.join("\n") + "\n</article>\n"
}

export async function fromInput(name: string, text: string, path: string, directory: string): Promise<Document> {
  const header = name.trim() ? [block("heading1", { text: name.trim() })] : []
  if (!path) return { version: 1, blocks: [...header, ...fromMarkdown(text).blocks] }
  const info = await stat(path),
    filename = basename(path),
    ext = extname(path).toLowerCase()
  if (info.isFile() && /^\.(png|jpe?g|gif|bmp|webp|tiff?|heic|heif)$/.test(ext)) {
    const id = randomUUID() + ext
    await mkdir(directory, { recursive: true })
    await copyFile(path, join(directory, id), constants.COPYFILE_EXCL)
    return { version: 1, blocks: [...(name !== filename ? header : []), block("paragraph"), block("image", { image: { id, fileName: filename } }), block("paragraph")] }
  }
  const blocks = [...(header.length ? header : [block("heading1", { text: filename })]), block("paragraph", { text: path, spans: [{ start: 0, end: Array.from(path).length, link: path }] })]
  if (info.isFile() && info.size > 0 && info.size <= 256 * 1024) {
    const bytes = await readFile(path)
    if (!bytes.includes(0)) {
      let body = ""
      try {
        body = new TextDecoder("utf-8", { fatal: true }).decode(bytes)
      } catch {
        /* Keep a link to binary files. */
      }
      if (body.trim()) blocks.push(...fromMarkdown(body).blocks)
    }
  }
  if (text.trim()) blocks.push(...fromMarkdown(text).blocks)
  return { version: 1, blocks }
}
