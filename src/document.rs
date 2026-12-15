use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use wox_plugin::{Context, CopyFileToDataOption, ReadFileOption, StatPathOption, WoxApi};

use crate::util::new_uuid;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Span {
    pub start: usize,
    pub end: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strike: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cell {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spans: Option<Vec<Span>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Picture {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Table {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header_rows: Option<usize>,
    pub rows: Vec<Vec<Cell>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentFile {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

const MAX_IMPORTED_FILE_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Block {
    pub id: String,
    #[serde(rename = "type")]
    pub block_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spans: Option<Vec<Span>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indent: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<Picture>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<AttachmentFile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<Table>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub version: u32,
    pub blocks: Vec<Block>,
}

pub fn make_block(block_type: &str) -> Block {
    Block {
        id: new_uuid(),
        block_type: block_type.to_string(),
        ..Default::default()
    }
}

pub fn make_text_block(block_type: &str, text: impl Into<String>) -> Block {
    Block {
        id: new_uuid(),
        block_type: block_type.to_string(),
        text: Some(text.into()),
        ..Default::default()
    }
}

fn unescape_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

#[derive(Debug, Clone, Default)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    link: Option<String>,
}

impl InlineStyle {
    fn is_empty(&self) -> bool {
        !self.bold
            && !self.italic
            && !self.underline
            && !self.strike
            && !self.code
            && self.link.is_none()
    }
}

fn push_styled(
    text: &mut String,
    offset: &mut usize,
    spans: &mut Vec<Span>,
    value: &str,
    style: &InlineStyle,
) {
    if value.is_empty() {
        return;
    }
    let start = *offset;
    text.push_str(value);
    *offset += value.chars().count();
    if *offset > start && !style.is_empty() {
        spans.push(Span {
            start,
            end: *offset,
            bold: style.bold.then_some(true),
            italic: style.italic.then_some(true),
            underline: style.underline.then_some(true),
            strike: style.strike.then_some(true),
            code: style.code.then_some(true),
            link: style.link.clone(),
        });
    }
}

fn parse_inline_into(
    input: &str,
    style: &InlineStyle,
    text: &mut String,
    offset: &mut usize,
    spans: &mut Vec<Span>,
) {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut plain_start = 0;

    let flush_plain = |end: usize, plain_start: &mut usize, text: &mut String, offset: &mut usize, spans: &mut Vec<Span>| {
        if end > *plain_start {
            let chunk = unescape_html_entities(&input[*plain_start..end]);
            push_styled(text, offset, spans, &chunk, style);
        }
        *plain_start = end;
    };

    while i < bytes.len() {
        // Inline code: `...`
        if bytes[i] == b'`' {
            if let Some(rel_end) = input[i + 1..].find('`') {
                flush_plain(i, &mut plain_start, text, offset, spans);
                let mut code_style = style.clone();
                code_style.code = true;
                let code_text = unescape_html_entities(&input[i + 1..i + 1 + rel_end]);
                push_styled(text, offset, spans, &code_text, &code_style);
                i += 1 + rel_end + 1;
                plain_start = i;
                continue;
            }
        }

        // Bold: **...**
        if input[i..].starts_with("**") {
            if let Some(rel_end) = input[i + 2..].find("**") {
                if rel_end > 0 {
                    flush_plain(i, &mut plain_start, text, offset, spans);
                    let mut next = style.clone();
                    next.bold = true;
                    parse_inline_into(&input[i + 2..i + 2 + rel_end], &next, text, offset, spans);
                    i += 2 + rel_end + 2;
                    plain_start = i;
                    continue;
                }
            }
        }

        // Strikethrough: ~~...~~
        if input[i..].starts_with("~~") {
            if let Some(rel_end) = input[i + 2..].find("~~") {
                if rel_end > 0 {
                    flush_plain(i, &mut plain_start, text, offset, spans);
                    let mut next = style.clone();
                    next.strike = true;
                    parse_inline_into(&input[i + 2..i + 2 + rel_end], &next, text, offset, spans);
                    i += 2 + rel_end + 2;
                    plain_start = i;
                    continue;
                }
            }
        }

        // Underline: <u>...</u>
        if input[i..].starts_with("<u>") {
            if let Some(rel_end) = input[i + 3..].find("</u>") {
                flush_plain(i, &mut plain_start, text, offset, spans);
                let mut next = style.clone();
                next.underline = true;
                parse_inline_into(&input[i + 3..i + 3 + rel_end], &next, text, offset, spans);
                i += 3 + rel_end + 4;
                plain_start = i;
                continue;
            }
        }

        // Italic: *...*
        if bytes[i] == b'*' && !input[i..].starts_with("**") {
            if let Some(rel_end) = input[i + 1..].find('*') {
                if rel_end > 0 {
                    flush_plain(i, &mut plain_start, text, offset, spans);
                    let mut next = style.clone();
                    next.italic = true;
                    parse_inline_into(&input[i + 1..i + 1 + rel_end], &next, text, offset, spans);
                    i += 1 + rel_end + 1;
                    plain_start = i;
                    continue;
                }
            }
        }

        // Link: [label](href)
        if bytes[i] == b'[' {
            if let Some(close_bracket) = input[i + 1..].find("](") {
                let href_start = i + 1 + close_bracket + 2;
                if let Some(close_paren) = input[href_start..].find(')') {
                    flush_plain(i, &mut plain_start, text, offset, spans);
                    let label = &input[i + 1..i + 1 + close_bracket];
                    let href = &input[href_start..href_start + close_paren];
                    let mut next = style.clone();
                    next.link = Some(href.to_string());
                    parse_inline_into(label, &next, text, offset, spans);
                    i = href_start + close_paren + 1;
                    plain_start = i;
                    continue;
                }
            }
        }

        // Advance by one UTF-8 char
        let ch_len = input[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        i += ch_len;
    }

    flush_plain(bytes.len(), &mut plain_start, text, offset, spans);
}

fn parse_inline(input: &str) -> Cell {
    let mut text = String::new();
    let mut offset = 0;
    let mut spans = Vec::new();
    parse_inline_into(input, &InlineStyle::default(), &mut text, &mut offset, &mut spans);
    Cell {
        text: Some(text),
        spans: if spans.is_empty() { None } else { Some(spans) },
    }
}

fn is_hr_line(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    let ch = trimmed.chars().next().unwrap();
    (ch == '-' || ch == '*' || ch == '_')
        && trimmed.chars().all(|c| c == ch || c == ' ')
        && trimmed.chars().filter(|&c| c == ch).count() >= 3
}

fn parse_image_token(trimmed: &str) -> Option<(String, String)> {
    if !trimmed.starts_with("![") {
        return None;
    }
    let sep = trimmed.find("](")?;
    if !trimmed.ends_with(')') {
        return None;
    }
    let alt = trimmed[2..sep].to_string();
    let href = trimmed[sep + 2..trimmed.len() - 1].to_string();
    if href.starts_with("http://")
        || href.starts_with("https://")
        || href.starts_with("notes-image:")
        || href.starts_with("attachments/")
    {
        Some((alt, href))
    } else {
        None
    }
}

fn parse_file_token(trimmed: &str) -> Option<(String, String, Option<u64>)> {
    if !trimmed.starts_with('[') || trimmed.starts_with("![") || !trimmed.ends_with(')') {
        return None;
    }
    let sep = trimmed.find("](")?;
    let label = trimmed[1..sep].to_string();
    let href = &trimmed[sep + 2..trimmed.len() - 1];
    let rest = href.strip_prefix("notes-file:")?;
    let (id_raw, query) = match rest.split_once('?') {
        Some((id_part, q)) => (id_part, Some(q)),
        None => (rest, None),
    };
    let id = id_raw.trim();
    if id.is_empty() || id == "." || id == ".." || id.contains(['\\', '/', ':']) {
        return None;
    }
    let size = query.and_then(|q| {
        q.split('&')
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, _)| *k == "size")
            .and_then(|(_, v)| v.parse::<u64>().ok())
            .filter(|&n| n > 0)
    });
    Some((label, id.to_string(), size))
}

fn parse_table_row(line: &str) -> Vec<String> {
    let mut s = line.trim();
    if s.starts_with('|') {
        s = &s[1..];
    }
    if s.ends_with('|') {
        s = &s[..s.len() - 1];
    }
    s.split('|').map(|c| c.trim().to_string()).collect()
}

fn is_table_separator(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.contains('-') {
        return false;
    }
    let cols = parse_table_row(trimmed);
    !cols.is_empty()
        && cols.iter().all(|c| {
            let t = c.trim();
            !t.is_empty() && t.chars().all(|ch| ch == '-' || ch == ':')
        })
}

pub fn from_markdown(source: &str) -> Document {
    let normalized = source.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut blocks: Vec<Block> = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Fenced code block
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let fence = if trimmed.starts_with("```") { "```" } else { "~~~" };
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with(fence) {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            blocks.push(make_text_block("code", code_lines.join("\n")));
            continue;
        }

        // Headings (#, ##, ###)
        if trimmed.starts_with('#') {
            let hashes = trimmed.chars().take_while(|&c| c == '#').count();
            if hashes > 0 && hashes <= 6 && trimmed.chars().nth(hashes) == Some(' ') {
                let depth = hashes.min(3);
                let content = trimmed[hashes + 1..].trim();
                let cell = parse_inline(content);
                let mut b = make_block(&format!("heading{}", depth));
                b.text = cell.text;
                b.spans = cell.spans;
                blocks.push(b);
                i += 1;
                continue;
            }
        }

        // Divider
        if is_hr_line(trimmed) {
            blocks.push(make_block("divider"));
            i += 1;
            continue;
        }

        // Blockquote
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < lines.len() && lines[i].trim().starts_with('>') {
                let q = lines[i].trim();
                let body = q.strip_prefix("> ").or_else(|| q.strip_prefix('>')).unwrap_or("");
                quote_lines.push(body);
                i += 1;
            }
            let cell = parse_inline(&quote_lines.join("\n"));
            let mut b = make_block("quote");
            b.text = cell.text;
            b.spans = cell.spans;
            blocks.push(b);
            continue;
        }

        // Table
        if trimmed.starts_with('|') && i + 1 < lines.len() && is_table_separator(lines[i + 1]) {
            let header = parse_table_row(trimmed);
            let mut rows = vec![header.into_iter().map(|c| parse_inline(&c)).collect()];
            i += 2;
            while i < lines.len() && lines[i].trim().starts_with('|') {
                let row = parse_table_row(lines[i]);
                rows.push(row.into_iter().map(|c| parse_inline(&c)).collect());
                i += 1;
            }
            let mut b = make_block("table");
            b.table = Some(Table {
                header_rows: Some(1),
                rows,
            });
            blocks.push(b);
            continue;
        }

        // List items (bullet / ordered / task)
        let leading_spaces = line.chars().take_while(|&c| c == ' ').count();
        let indent = (leading_spaces / 2).min(2);
        let rest = &line[leading_spaces..];
        if let Some(after) = rest
            .strip_prefix("- ")
            .or_else(|| rest.strip_prefix("* "))
            .or_else(|| rest.strip_prefix("+ "))
        {
            let (block_type, checked, body) = if let Some(task_body) = after.strip_prefix("[ ] ") {
                ("task", Some(false), task_body)
            } else if let Some(task_body) = after
                .strip_prefix("[x] ")
                .or_else(|| after.strip_prefix("[X] "))
            {
                ("task", Some(true), task_body)
            } else {
                ("bullet", None, after)
            };
            let cell = parse_inline(body);
            let mut b = make_block(block_type);
            b.text = cell.text;
            b.spans = cell.spans;
            b.indent = Some(indent);
            b.checked = checked;
            blocks.push(b);
            i += 1;
            continue;
        }

        if let Some(dot_pos) = rest.find(". ") {
            let num_part = &rest[..dot_pos];
            if !num_part.is_empty() && num_part.chars().all(|c| c.is_ascii_digit()) {
                let cell = parse_inline(&rest[dot_pos + 2..]);
                let mut b = make_block("ordered");
                b.text = cell.text;
                b.spans = cell.spans;
                b.indent = Some(indent);
                blocks.push(b);
                i += 1;
                continue;
            }
        }

        // Image line
        if let Some((alt, href)) = parse_image_token(trimmed) {
            let image = if let Some(local) = href
                .strip_prefix("notes-image:")
                .or_else(|| href.strip_prefix("attachments/"))
            {
                let id = local.split('?').next().unwrap_or(local).to_string();
                Picture {
                    id,
                    file_name: Some(alt),
                    ..Default::default()
                }
            } else {
                Picture {
                    id: String::new(),
                    url: Some(href),
                    file_name: Some(alt),
                    ..Default::default()
                }
            };
            let mut b = make_block("image");
            b.image = Some(image);
            blocks.push(b);
            i += 1;
            continue;
        }

        // File attachment line
        if let Some((name, id, size)) = parse_file_token(trimmed) {
            let mut b = make_block("file");
            b.file = Some(AttachmentFile {
                id,
                file_name: if name.is_empty() { None } else { Some(name) },
                size,
            });
            blocks.push(b);
            i += 1;
            continue;
        }

        // Paragraph
        let cell = parse_inline(trimmed);
        let mut b = make_block("paragraph");
        b.text = cell.text;
        b.spans = cell.spans;
        blocks.push(b);
        i += 1;
    }

    if blocks.is_empty() {
        blocks.push(make_block("paragraph"));
    }
    Document {
        version: 1,
        blocks,
    }
}

pub fn plain(doc: &Document) -> String {
    doc.blocks
        .iter()
        .map(|b| {
            if let Some(table) = &b.table {
                table
                    .rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|c| c.text.as_deref().unwrap_or(""))
                            .collect::<Vec<_>>()
                            .join("\t")
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            } else if let Some(img) = &b.image {
                img.file_name.clone().unwrap_or_default()
            } else if let Some(file) = &b.file {
                file.file_name.clone().unwrap_or_else(|| file.id.clone())
            } else {
                b.text.clone().unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn title(doc: &Document) -> String {
    plain(doc)
        .lines()
        .map(|l| l.trim())
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

pub fn empty(doc: &Document) -> bool {
    !doc.blocks.iter().any(|b| {
        b.image.is_some()
            || b.file.is_some()
            || b.table.is_some()
            || b.block_type == "divider"
            || b.text.as_deref().is_some_and(|t| !t.trim().is_empty())
    })
}

pub fn export_text(doc: &Document) -> String {
    let mut ordered = 1usize;
    let mut lines = Vec::new();
    for b in &doc.blocks {
        let mut prefix = String::new();
        let text = b.text.as_deref().unwrap_or("");
        match b.block_type.as_str() {
            "bullet" | "ordered" | "task" => {
                let marker = match b.block_type.as_str() {
                    "bullet" => "• ".to_string(),
                    "ordered" => {
                        let m = format!("{}. ", ordered);
                        ordered += 1;
                        m
                    }
                    _ => {
                        if b.checked.unwrap_or(false) {
                            "☑ ".to_string()
                        } else {
                            "☐ ".to_string()
                        }
                    }
                };
                let indent = b.indent.unwrap_or(0).min(2);
                prefix = format!("{}{}", "    ".repeat(indent), marker);
            }
            "quote" => prefix = "> ".to_string(),
            "divider" => {
                lines.push("────────".to_string());
                continue;
            }
            "image" => {
                if let Some(img) = &b.image {
                    lines.push(img.file_name.clone().unwrap_or_else(|| img.id.clone()));
                }
                continue;
            }
            "file" => {
                if let Some(file) = &b.file {
                    lines.push(file.file_name.clone().unwrap_or_else(|| file.id.clone()));
                }
                continue;
            }
            "table" => {
                if let Some(table) = &b.table {
                    let t = table
                        .rows
                        .iter()
                        .map(|row| {
                            row.iter()
                                .map(|c| c.text.as_deref().unwrap_or(""))
                                .collect::<Vec<_>>()
                                .join("\t")
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    lines.push(t);
                }
                continue;
            }
            _ => ordered = 1,
        }
        if !prefix.is_empty() || !text.trim().is_empty() {
            lines.push(format!("{}{}", prefix, text));
        }
    }
    lines.join("\n")
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn is_list_block(block_type: &str) -> bool {
    matches!(block_type, "bullet" | "ordered" | "task")
}

fn rich_cell(text: Option<&str>, spans: Option<&[Span]>, as_html: bool) -> String {
    let chars: Vec<char> = text.unwrap_or("").chars().collect();
    let spans = spans.unwrap_or(&[]);
    let mut boundaries = BTreeSet::new();
    boundaries.insert(0usize);
    boundaries.insert(chars.len());
    for s in spans {
        boundaries.insert(s.start.min(chars.len()));
        boundaries.insert(s.end.min(chars.len()));
    }
    let bounds: Vec<usize> = boundaries.into_iter().collect();
    let mut out = String::new();
    for pair in bounds.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        let mut bold = false;
        let mut italic = false;
        let mut underline = false;
        let mut strike = false;
        let mut code = false;
        let mut link: Option<&str> = None;
        for s in spans {
            if s.start <= start && s.end >= end {
                if s.bold.unwrap_or(false) {
                    bold = true;
                }
                if s.italic.unwrap_or(false) {
                    italic = true;
                }
                if s.underline.unwrap_or(false) {
                    underline = true;
                }
                if s.strike.unwrap_or(false) {
                    strike = true;
                }
                if s.code.unwrap_or(false) {
                    code = true;
                }
                if let Some(l) = &s.link {
                    link = Some(l.as_str());
                }
            }
        }
        let mut val: String = chars[start..end].iter().collect();
        if as_html {
            val = escape_html(&val);
            if code {
                val = format!("<code>{}</code>", val);
            }
            if bold {
                val = format!("<strong>{}</strong>", val);
            }
            if italic {
                val = format!("<em>{}</em>", val);
            }
            if underline {
                val = format!("<u>{}</u>", val);
            }
            if strike {
                val = format!("<s>{}</s>", val);
            }
            if let Some(href) = link {
                let lower = href.to_ascii_lowercase();
                if lower.starts_with("http://")
                    || lower.starts_with("https://")
                    || lower.starts_with("mailto:")
                {
                    val = format!("<a href=\"{}\">{}</a>", escape_html(href), val);
                }
            }
        } else {
            val = val.replace('\\', "\\\\");
            if code {
                val = format!("`{}`", val);
            }
            if bold {
                val = format!("**{}**", val);
            }
            if italic {
                val = format!("*{}*", val);
            }
            if strike {
                val = format!("~~{}~~", val);
            }
            if underline {
                val = format!("<u>{}</u>", val);
            }
            if let Some(href) = link {
                val = format!("[{}]({})", val, href);
            }
        }
        out.push_str(&val);
    }
    out
}

fn image_url(image: &Picture, attachment: Option<&dyn Fn(&str) -> String>) -> String {
    if let Some(url) = &image.url {
        let lower = url.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            return url.clone();
        }
        return String::new();
    }
    let id = &image.id;
    if id.is_empty() || id == "." || id == ".." || id.contains(['\\', '/', ':']) {
        return String::new();
    }
    match attachment {
        Some(f) => f(id),
        None => format!("notes-image:{}", id),
    }
}

fn file_url(file: &AttachmentFile, attachment: Option<&dyn Fn(&str) -> String>) -> String {
    let id = &file.id;
    if id.is_empty() || id == "." || id == ".." || id.contains(['\\', '/', ':']) {
        return String::new();
    }
    match attachment {
        Some(f) => f(id),
        None => format!("notes-file:{}", id),
    }
}

pub fn markdown(doc: &Document, attachment: Option<&dyn Fn(&str) -> String>) -> String {
    let mut counters = [1usize; 3];
    let mut lines: Vec<String> = Vec::new();
    let mut previous = String::new();
    let mut i = 0;

    while i < doc.blocks.len() {
        let b = &doc.blocks[i];
        if !lines.is_empty()
            && !lines.last().unwrap().is_empty()
            && !(is_list_block(&previous) && is_list_block(&b.block_type))
        {
            lines.push(String::new());
        }
        if !is_list_block(&b.block_type) {
            counters = [1, 1, 1];
        }
        previous = b.block_type.clone();
        if b.block_type == "code" {
            let mut code = vec![b.text.clone().unwrap_or_default()];
            while i + 1 < doc.blocks.len() && doc.blocks[i + 1].block_type == "code" {
                i += 1;
                code.push(doc.blocks[i].text.clone().unwrap_or_default());
            }
            let body = code.join("\n");
            let mut max_ticks = 0usize;
            let mut cur = 0usize;
            for ch in body.chars() {
                if ch == '`' {
                    cur += 1;
                    max_ticks = max_ticks.max(cur);
                } else {
                    cur = 0;
                }
            }
            let fence = "`".repeat((max_ticks + 1).max(3));
            lines.push(format!("{}\n{}\n{}", fence, body, fence));
            i += 1;
            continue;
        }
        lines.push(markdown_block(b, &mut counters, attachment));
        i += 1;
    }
    lines.join("\n")
}

fn markdown_block(
    b: &Block,
    counters: &mut [usize; 3],
    attachment: Option<&dyn Fn(&str) -> String>,
) -> String {
    let txt = rich_cell(b.text.as_deref(), b.spans.as_deref(), false);
    let indent = b.indent.unwrap_or(0).min(2);
    let pad = "    ".repeat(indent);

    match b.block_type.as_str() {
        "heading1" => format!("# {}", txt),
        "heading2" => format!("## {}", txt),
        "heading3" => format!("### {}", txt),
        "bullet" => format!("{}- {}", pad, txt),
        "ordered" => {
            for c in &mut counters[indent + 1..] {
                *c = 1;
            }
            let n = counters[indent];
            counters[indent] += 1;
            format!("{}{}. {}", pad, n, txt)
        }
        "task" => {
            let box_str = if b.checked.unwrap_or(false) {
                "- [x] "
            } else {
                "- [ ] "
            };
            format!("{}{}{}", pad, box_str, txt)
        }
        "divider" => "---".to_string(),
        "quote" => txt
            .split('\n')
            .map(|s| format!("> {}", s))
            .collect::<Vec<_>>()
            .join("\n"),
        "image" => {
            let Some(img) = &b.image else {
                return String::new();
            };
            let url = image_url(img, attachment);
            if url.is_empty() {
                return String::new();
            }
            let mut params = Vec::new();
            if let Some(scale) = img.scale {
                if scale < 100.0 {
                    params.push(format!("scale={}", scale));
                }
            }
            if let (Some(w), Some(h)) = (img.width, img.height) {
                params.push(format!("width={}", w));
                params.push(format!("height={}", h));
            }
            let (base, fragment) = match url.split_once('#') {
                Some((b_part, f_part)) => (b_part, Some(f_part)),
                None => (url.as_str(), None),
            };
            let query_str = if params.is_empty() {
                String::new()
            } else if base.contains('?') {
                format!("&{}", params.join("&"))
            } else {
                format!("?{}", params.join("&"))
            };
            let frag_str = fragment.map(|f| format!("#{}", f)).unwrap_or_default();
            let src = format!("{}{}{}", base, query_str, frag_str).replace(')', "%29");
            let alt = img
                .file_name
                .as_deref()
                .unwrap_or(&img.id)
                .replace(']', "");
            format!("![{}]({})", alt, src)
        }
        "file" => {
            let Some(file) = &b.file else {
                return String::new();
            };
            let mut url = file_url(file, attachment);
            if url.is_empty() {
                return String::new();
            }
            if attachment.is_none() {
                if let Some(size) = file.size.filter(|&s| s > 0) {
                    url.push_str(&format!("?size={}", size));
                }
            }
            let src = url.replace(')', "%29");
            let label = file
                .file_name
                .as_deref()
                .unwrap_or(&file.id)
                .replace(']', "");
            format!("[{}]({})", label, src)
        }
        "table" => {
            let rows = b.table.as_ref().map(|t| t.rows.as_slice()).unwrap_or(&[]);
            let mut lines: Vec<String> = rows
                .iter()
                .map(|r| {
                    let cells = r
                        .iter()
                        .map(|c| {
                            rich_cell(c.text.as_deref(), c.spans.as_deref(), false)
                                .replace('|', "\\|")
                        })
                        .collect::<Vec<_>>()
                        .join(" | ");
                    format!("| {} |", cells)
                })
                .collect();
            if let Some(first) = rows.first() {
                let sep = vec!["---"; first.len()].join(" | ");
                lines.insert(1, format!("| {} |", sep));
            }
            lines.join("\n")
        }
        _ => txt,
    }
}

pub fn html(doc: &Document, attachment: Option<&dyn Fn(&str) -> String>) -> String {
    let mut lines = vec![
        "<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src file: https: http:\"><article>".to_string(),
    ];
    let mut list = "";
    for b in &doc.blocks {
        let next = if b.block_type == "ordered" {
            "ol"
        } else if is_list_block(&b.block_type) {
            "ul"
        } else {
            ""
        };
        if list != next {
            if !list.is_empty() {
                lines.push(format!("</{}>", list));
            }
            if !next.is_empty() {
                lines.push(format!("<{}>", next));
            }
            list = next;
        }
        let content = rich_cell(b.text.as_deref(), b.spans.as_deref(), true);
        if !list.is_empty() {
            let task = b.block_type == "task";
            let checked = b.checked.unwrap_or(false);
            let task_attr = if task {
                format!(" data-task=\"true\" data-checked=\"{}\"", checked)
            } else {
                String::new()
            };
            let checkbox = if task {
                format!(
                    "<input type=\"checkbox\" disabled{}> ",
                    if checked { " checked" } else { "" }
                )
            } else {
                String::new()
            };
            lines.push(format!("<li{}>{}{}</li>", task_attr, checkbox, content));
        } else if b.block_type == "divider" {
            lines.push("<hr>".to_string());
        } else if b.block_type == "code" {
            lines.push(format!(
                "<pre><code>{}</code></pre>",
                escape_html(b.text.as_deref().unwrap_or(""))
            ));
        } else if b.block_type == "table" {
            if let Some(table) = &b.table {
                lines.push("<table>".to_string());
                let header_rows = table.header_rows.unwrap_or(0);
                for (index, row) in table.rows.iter().enumerate() {
                    let tag = if index < header_rows { "th" } else { "td" };
                    let cells = row
                        .iter()
                        .map(|c| {
                            format!(
                                "<{}>{}</{}>",
                                tag,
                                rich_cell(c.text.as_deref(), c.spans.as_deref(), true),
                                tag
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("");
                    lines.push(format!("<tr>{}</tr>", cells));
                }
                lines.push("</table>".to_string());
            }
        } else if b.block_type == "image" {
            if let Some(img) = &b.image {
                let src = image_url(img, attachment);
                if !src.is_empty() {
                    let alt = img.file_name.as_deref().unwrap_or(&img.id);
                    let mut attrs = vec![
                        format!("alt=\"{}\"", escape_html(alt)),
                        format!("src=\"{}\"", escape_html(&src)),
                    ];
                    if !img.id.is_empty() && img.url.is_none() {
                        attrs.push(format!("data-notes-image=\"{}\"", escape_html(&img.id)));
                    }
                    if let Some(w) = img.width.filter(|v| v.is_finite() && *v > 0.0) {
                        attrs.push(format!("data-notes-image-width=\"{}\"", w));
                    }
                    if let Some(h) = img.height.filter(|v| v.is_finite() && *v > 0.0) {
                        attrs.push(format!("data-notes-image-height=\"{}\"", h));
                    }
                    if let Some(s) = img.scale.filter(|v| v.is_finite() && *v > 0.0) {
                        attrs.push(format!("data-notes-image-scale=\"{}\"", s));
                    }
                    lines.push(format!("<img {}>", attrs.join(" ")));
                }
            }
        } else if b.block_type == "file" {
            if let Some(file) = &b.file {
                let src = file_url(file, attachment);
                if !src.is_empty() {
                    let label = file.file_name.as_deref().unwrap_or(&file.id);
                    let mut attrs = vec![
                        "class=\"notes-file\"".to_string(),
                        format!("data-notes-file=\"{}\"", escape_html(&file.id)),
                    ];
                    if let Some(size) = file.size.filter(|&s| s > 0) {
                        attrs.push(format!("data-notes-file-size=\"{}\"", size));
                    }
                    attrs.push(format!("href=\"{}\"", escape_html(&src)));
                    lines.push(format!(
                        "<p><a {}>{}</a></p>",
                        attrs.join(" "),
                        escape_html(label)
                    ));
                }
            }
        } else {
            let tag = match b.block_type.as_str() {
                "heading1" => "h1",
                "heading2" => "h2",
                "heading3" => "h3",
                "quote" => "blockquote",
                _ => "p",
            };
            lines.push(format!("<{}>{}</{}>", tag, content, tag));
        }
    }
    if !list.is_empty() {
        lines.push(format!("</{}>", list));
    }
    format!("{}\n</article>\n", lines.join("\n"))
}

fn file_basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn file_ext(filename: &str) -> &str {
    match filename.rsplit_once('.') {
        Some((_, ext)) => ext,
        None => "",
    }
}

fn is_image_ext(ext_lower: &str) -> bool {
    matches!(
        ext_lower,
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "heic" | "heif"
    )
}

pub fn from_input(
    ctx: &Context,
    api: &WoxApi,
    name: &str,
    text: &str,
    path: &str,
) -> Result<Document, String> {
    let mut header = Vec::new();
    if !name.trim().is_empty() {
        header.push(make_text_block("heading1", name.trim()));
    }
    if path.is_empty() {
        let mut blocks = header;
        blocks.extend(from_markdown(text).blocks);
        return Ok(Document { version: 1, blocks });
    }

    let info = api.stat_path(ctx, StatPathOption::new(path));
    if !info.success || !info.exists {
        return Err(if info.err_msg.is_empty() {
            format!("File not found: {}", path)
        } else {
            info.err_msg
        });
    }

    let filename = file_basename(path);
    let ext = file_ext(filename);
    let ext_lower = ext.to_ascii_lowercase();
    if !info.is_dir && is_image_ext(&ext_lower) {
        let id = format!("{}.{}", new_uuid(), ext_lower);
        let dest = format!("attachments/{}", id);
        let copied = api.copy_file_to_data(
            ctx,
            CopyFileToDataOption::new(path, dest).with_sync(true),
        );
        if !copied.success {
            return Err(copied.err_msg);
        }
        let mut blocks = Vec::new();
        if name != filename {
            blocks.extend(header);
        }
        blocks.push(make_block("paragraph"));
        let mut img_block = make_block("image");
        img_block.image = Some(Picture {
            id,
            file_name: Some(filename.to_string()),
            ..Default::default()
        });
        blocks.push(img_block);
        blocks.push(make_block("paragraph"));
        return Ok(Document { version: 1, blocks });
    }
    if !info.is_dir && info.size > 0 && (info.size as u64) <= MAX_IMPORTED_FILE_BYTES {
        let clean_ext = if !ext_lower.is_empty()
            && ext_lower.len() <= 12
            && ext_lower.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            ext_lower.as_str()
        } else {
            ""
        };
        let id = if clean_ext.is_empty() {
            new_uuid()
        } else {
            format!("{}.{}", new_uuid(), clean_ext)
        };
        let dest = format!("attachments/{}", id);
        let copied = api.copy_file_to_data(
            ctx,
            CopyFileToDataOption::new(path, dest).with_sync(true),
        );
        if !copied.success {
            return Err(copied.err_msg);
        }
        let mut blocks = Vec::new();
        if name != filename {
            blocks.extend(header);
        }
        blocks.push(make_block("paragraph"));
        let mut file_block = make_block("file");
        file_block.file = Some(AttachmentFile {
            id,
            file_name: Some(filename.to_string()),
            size: Some(copied.size.max(0) as u64),
        });
        blocks.push(file_block);
        blocks.push(make_block("paragraph"));
        return Ok(Document { version: 1, blocks });
    }

    let mut blocks = if !header.is_empty() {
        header
    } else {
        vec![make_text_block("heading1", filename)]
    };
    let mut link_block = make_text_block("paragraph", path);
    link_block.spans = Some(vec![Span {
        start: 0,
        end: path.chars().count(),
        link: Some(path.to_string()),
        ..Default::default()
    }]);
    blocks.push(link_block);

    if !info.is_dir && info.size > 0 && info.size <= 256 * 1024 {
        let read = api.read_file(ctx, ReadFileOption::new(path).with_max_bytes(256 * 1024));
        if read.success && !read.data.contains('\0') && !read.data.trim().is_empty() {
            blocks.extend(from_markdown(&read.data).blocks);
        }
    }
    if !text.trim().is_empty() {
        blocks.extend(from_markdown(text).blocks);
    }
    Ok(Document { version: 1, blocks })
}
