//! Streaming CommonMark.
//!
//! [`MarkdownDocument`] keeps the blocks before a stable boundary and reparses
//! only the tail when text is appended. The boundary is a line scan, not a
//! second markdown implementation: a group of lines is stable once a later
//! group has started (so the earlier group can no longer change shape), with
//! two exceptions that stay in the tail until that happens:
//!
//! * lists and block quotes, which can continue across a single blank line
//! * an unclosed fence, which would swallow whatever follows
//!
//! A closed fence, and any other block that already ends in a blank line, is
//! stable immediately. Link reference definitions that appear after the
//! boundary are not applied to earlier blocks.

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// A markdown document that can grow as tokens arrive.
#[derive(Clone, Debug, Default)]
pub struct MarkdownDocument {
    source: String,
    cached: Vec<CachedBlock>,
    tail: Vec<Block>,
    stable_end: usize,
    stable_parses: u64,
    tail_parses: u64,
}

#[derive(Clone, Debug)]
struct CachedBlock {
    block: Block,
    generation: u64,
}

/// One block. Inlines keep their nesting so the renderer can style them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        inlines: Vec<Inline>,
    },
    Paragraph {
        inlines: Vec<Inline>,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    Quote {
        blocks: Vec<Block>,
    },
    Code {
        language: Option<String>,
        text: String,
    },
    Table {
        alignments: Vec<ColumnAlign>,
        headers: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
    },
    Rule,
}

/// A list item. `checked` is `Some` for a task-list marker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListItem {
    pub checked: Option<bool>,
    pub blocks: Vec<Block>,
}

/// Inline content inside a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Emphasis(Vec<Inline>),
    Strong(Vec<Inline>),
    Strike(Vec<Inline>),
    Code(String),
    Link {
        destination: String,
        children: Vec<Inline>,
    },
    SoftBreak,
    HardBreak,
}

/// A table column's alignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnAlign {
    None,
    Left,
    Center,
    Right,
}

impl MarkdownDocument {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses `markdown` once, caching every block that is already stable.
    pub fn from_markdown(markdown: impl Into<String>) -> Self {
        let mut document = Self::new();
        document.set_text(markdown);
        document
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn blocks(&self) -> Vec<&Block> {
        self.cached
            .iter()
            .map(|cached| &cached.block)
            .chain(self.tail.iter())
            .collect()
    }

    /// Blocks that will not be parsed again if more text is appended.
    pub fn cached_block_count(&self) -> usize {
        self.cached.len()
    }

    pub fn tail_block_count(&self) -> usize {
        self.tail.len()
    }

    /// How many times a newly stable slice was parsed.
    pub fn stable_parse_count(&self) -> u64 {
        self.stable_parses
    }

    /// How many times the unstable tail was parsed.
    pub fn tail_parse_count(&self) -> u64 {
        self.tail_parses
    }

    /// Parse generation of each cached block. Appending to the tail leaves
    /// these numbers unchanged.
    pub fn cached_generations(&self) -> Vec<u64> {
        self.cached.iter().map(|cached| cached.generation).collect()
    }

    /// Replaces the source. An extension of the current source is appended,
    /// so the cache survives; any other edit parses from scratch.
    pub fn set_text(&mut self, markdown: impl Into<String>) {
        let markdown = markdown.into();
        if !self.source.is_empty() && markdown.starts_with(&self.source) {
            let extra = markdown[self.source.len()..].to_string();
            self.append(&extra);
            return;
        }
        self.source = markdown;
        self.cached.clear();
        self.tail.clear();
        self.stable_end = 0;
        self.reparse();
    }

    /// Appends `chunk` and reparses only the tail, plus any slice that just
    /// became stable.
    pub fn append(&mut self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.source.push_str(chunk);
        self.reparse();
    }

    fn reparse(&mut self) {
        let new_end = stable_end(&self.source);
        if new_end < self.stable_end {
            self.cached.clear();
            self.stable_end = 0;
        }
        if new_end > self.stable_end {
            let slice = &self.source[self.stable_end..new_end];
            if !slice.trim().is_empty() {
                self.stable_parses = self.stable_parses.saturating_add(1);
                let generation = self.stable_parses;
                for block in parse_markdown(slice) {
                    self.cached.push(CachedBlock { block, generation });
                }
            }
            self.stable_end = new_end;
        }
        self.tail = parse_markdown(&self.source[self.stable_end..]);
        self.tail_parses = self.tail_parses.saturating_add(1);
    }
}

/// Parses a complete markdown string. Prefer [`MarkdownDocument`] when the
/// text will grow.
pub fn parse_markdown(source: &str) -> Vec<Block> {
    if source.trim().is_empty() {
        return Vec::new();
    }
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut stack = vec![Frame::Blocks(Vec::new())];
    let mut skipping = 0u32;
    for event in Parser::new_ext(source, options) {
        if skipping > 0 {
            match event {
                Event::Start(_) => skipping += 1,
                Event::End(_) => skipping -= 1,
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(tag) => start_tag(&mut stack, &mut skipping, tag),
            Event::End(tag) => end_tag(&mut stack, tag),
            Event::Text(text) => push_text(&mut stack, &text),
            Event::Code(text) => push_inline(&mut stack, Inline::Code(text.into_string())),
            Event::Html(text) | Event::InlineHtml(text) => push_text(&mut stack, &text),
            Event::SoftBreak => push_inline(&mut stack, Inline::SoftBreak),
            Event::HardBreak => push_inline(&mut stack, Inline::HardBreak),
            Event::Rule => push_block(&mut stack, Block::Rule),
            Event::TaskListMarker(checked) => {
                // The marker arrives after the item's paragraph has started.
                for frame in stack.iter_mut().rev() {
                    if let Frame::Item { checked: slot, .. } = frame {
                        *slot = Some(checked);
                        break;
                    }
                }
            }
            Event::FootnoteReference(label) => {
                push_text(&mut stack, &format!("[^{label}]"));
            }
            Event::InlineMath(text) | Event::DisplayMath(text) => push_text(&mut stack, &text),
        }
    }
    match stack.pop() {
        Some(Frame::Blocks(blocks)) => blocks,
        _ => Vec::new(),
    }
}

enum Frame {
    Blocks(Vec<Block>),
    Quote(Vec<Block>),
    List {
        ordered: bool,
        start: u64,
        items: Vec<ListItem>,
    },
    Item {
        checked: Option<bool>,
        blocks: Vec<Block>,
    },
    Heading {
        level: u8,
        inlines: Vec<Inline>,
    },
    Inlines(Vec<Inline>),
    Emphasis(Vec<Inline>),
    Strong(Vec<Inline>),
    Strike(Vec<Inline>),
    Link {
        destination: String,
        children: Vec<Inline>,
    },
    Code {
        language: Option<String>,
        text: String,
    },
    Table {
        alignments: Vec<ColumnAlign>,
        headers: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
        in_head: bool,
        row: Vec<Vec<Inline>>,
        cell: Vec<Inline>,
        in_cell: bool,
    },
}

fn start_tag(stack: &mut Vec<Frame>, skipping: &mut u32, tag: Tag<'_>) {
    match tag {
        Tag::Paragraph => stack.push(Frame::Inlines(Vec::new())),
        Tag::Heading { level, .. } => stack.push(Frame::Heading {
            level: heading_level(level),
            inlines: Vec::new(),
        }),
        Tag::BlockQuote(_) => stack.push(Frame::Quote(Vec::new())),
        Tag::CodeBlock(kind) => {
            let language = match kind {
                CodeBlockKind::Fenced(lang) => {
                    let lang = lang.trim();
                    if lang.is_empty() {
                        None
                    } else {
                        Some(lang.to_string())
                    }
                }
                CodeBlockKind::Indented => None,
            };
            stack.push(Frame::Code {
                language,
                text: String::new(),
            });
        }
        Tag::List(start) => stack.push(Frame::List {
            ordered: start.is_some(),
            start: start.unwrap_or(1),
            items: Vec::new(),
        }),
        Tag::Item => stack.push(Frame::Item {
            checked: None,
            blocks: Vec::new(),
        }),
        Tag::Table(alignments) => stack.push(Frame::Table {
            alignments: alignments.into_iter().map(column_align).collect(),
            headers: Vec::new(),
            rows: Vec::new(),
            in_head: false,
            row: Vec::new(),
            cell: Vec::new(),
            in_cell: false,
        }),
        Tag::TableHead => {
            if let Some(Frame::Table { in_head, .. }) = stack.last_mut() {
                *in_head = true;
            }
        }
        Tag::TableRow => {
            if let Some(Frame::Table { row, .. }) = stack.last_mut() {
                row.clear();
            }
        }
        Tag::TableCell => {
            if let Some(Frame::Table { in_cell, cell, .. }) = stack.last_mut() {
                cell.clear();
                *in_cell = true;
            }
        }
        Tag::Emphasis => stack.push(Frame::Emphasis(Vec::new())),
        Tag::Strong => stack.push(Frame::Strong(Vec::new())),
        Tag::Strikethrough => stack.push(Frame::Strike(Vec::new())),
        Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
            stack.push(Frame::Link {
                destination: dest_url.into_string(),
                children: Vec::new(),
            });
        }
        Tag::HtmlBlock
        | Tag::FootnoteDefinition(_)
        | Tag::MetadataBlock(_)
        | Tag::DefinitionList
        | Tag::DefinitionListTitle
        | Tag::DefinitionListDefinition
        | Tag::Superscript
        | Tag::Subscript => {
            *skipping = 1;
        }
    }
}

fn end_tag(stack: &mut Vec<Frame>, tag: TagEnd) {
    match tag {
        TagEnd::Paragraph => {
            if let Some(Frame::Inlines(inlines)) = stack.pop() {
                push_block(stack, Block::Paragraph { inlines });
            }
        }
        TagEnd::Heading(_) => {
            if let Some(Frame::Heading { level, inlines }) = stack.pop() {
                push_block(stack, Block::Heading { level, inlines });
            }
        }
        TagEnd::BlockQuote(_) => {
            if let Some(Frame::Quote(blocks)) = stack.pop() {
                push_block(stack, Block::Quote { blocks });
            }
        }
        TagEnd::CodeBlock => {
            if let Some(Frame::Code { language, text }) = stack.pop() {
                push_block(
                    stack,
                    Block::Code {
                        language,
                        text: text.strip_suffix('\n').unwrap_or(&text).to_string(),
                    },
                );
            }
        }
        TagEnd::List(_) => {
            if let Some(Frame::List {
                ordered,
                start,
                items,
            }) = stack.pop()
            {
                push_block(
                    stack,
                    Block::List {
                        ordered,
                        start,
                        items,
                    },
                );
            }
        }
        TagEnd::Item => {
            if let Some(Frame::Item { checked, blocks }) = stack.pop()
                && let Some(Frame::List { items, .. }) = stack.last_mut()
            {
                items.push(ListItem { checked, blocks });
            }
        }
        TagEnd::Table => {
            if let Some(Frame::Table {
                alignments,
                headers,
                rows,
                ..
            }) = stack.pop()
            {
                push_block(
                    stack,
                    Block::Table {
                        alignments,
                        headers,
                        rows,
                    },
                );
            }
        }
        TagEnd::TableHead => {
            if let Some(Frame::Table {
                in_head,
                headers,
                row,
                ..
            }) = stack.last_mut()
            {
                *headers = std::mem::take(row);
                *in_head = false;
            }
        }
        TagEnd::TableRow => {
            if let Some(Frame::Table {
                in_head, rows, row, ..
            }) = stack.last_mut()
                && !*in_head
            {
                rows.push(std::mem::take(row));
            }
        }
        TagEnd::TableCell => {
            if let Some(Frame::Table {
                row, cell, in_cell, ..
            }) = stack.last_mut()
            {
                row.push(std::mem::take(cell));
                *in_cell = false;
            }
        }
        TagEnd::Emphasis => {
            if let Some(Frame::Emphasis(inlines)) = stack.pop() {
                push_inline(stack, Inline::Emphasis(inlines));
            }
        }
        TagEnd::Strong => {
            if let Some(Frame::Strong(inlines)) = stack.pop() {
                push_inline(stack, Inline::Strong(inlines));
            }
        }
        TagEnd::Strikethrough => {
            if let Some(Frame::Strike(inlines)) = stack.pop() {
                push_inline(stack, Inline::Strike(inlines));
            }
        }
        TagEnd::Link | TagEnd::Image => {
            if let Some(Frame::Link {
                destination,
                children,
            }) = stack.pop()
            {
                push_inline(
                    stack,
                    Inline::Link {
                        destination,
                        children,
                    },
                );
            }
        }
        TagEnd::HtmlBlock
        | TagEnd::FootnoteDefinition
        | TagEnd::MetadataBlock(_)
        | TagEnd::DefinitionList
        | TagEnd::DefinitionListTitle
        | TagEnd::DefinitionListDefinition
        | TagEnd::Superscript
        | TagEnd::Subscript => {}
    }
}

fn push_block(stack: &mut [Frame], block: Block) {
    if let Some(Frame::Blocks(blocks) | Frame::Quote(blocks) | Frame::Item { blocks, .. }) =
        stack.last_mut()
    {
        blocks.push(block);
    }
}

fn push_inline(stack: &mut [Frame], inline: Inline) {
    let Some(frame) = stack.last_mut() else {
        return;
    };
    let inlines = match frame {
        Frame::Inlines(inlines)
        | Frame::Heading { inlines, .. }
        | Frame::Emphasis(inlines)
        | Frame::Strong(inlines)
        | Frame::Strike(inlines)
        | Frame::Link {
            children: inlines, ..
        } => inlines,
        Frame::Table { cell, in_cell, .. } if *in_cell => cell,
        _ => return,
    };
    if let Inline::Text(next) = &inline
        && let Some(Inline::Text(previous)) = inlines.last_mut()
    {
        previous.push_str(next);
        return;
    }
    inlines.push(inline);
}

fn push_text(stack: &mut [Frame], text: &str) {
    if let Some(Frame::Code { text: buffer, .. }) = stack.last_mut() {
        buffer.push_str(text);
        return;
    }
    if text.is_empty() {
        return;
    }
    push_inline(stack, Inline::Text(text.to_string()));
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn column_align(alignment: pulldown_cmark::Alignment) -> ColumnAlign {
    match alignment {
        pulldown_cmark::Alignment::None => ColumnAlign::None,
        pulldown_cmark::Alignment::Left => ColumnAlign::Left,
        pulldown_cmark::Alignment::Center => ColumnAlign::Center,
        pulldown_cmark::Alignment::Right => ColumnAlign::Right,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SegKind {
    Fence,
    List,
    Quote,
    Other,
}

struct Group {
    start: usize,
    end: usize,
    kind: SegKind,
    closed: bool,
    indent: usize,
}

struct RawLine {
    start: usize,
    end: usize,
    text: String,
}

fn stable_end(source: &str) -> usize {
    if source.is_empty() {
        return 0;
    }
    let lines = scan_lines(source);
    let groups = merge_groups(source, &lines);
    if groups.is_empty() {
        return source.len();
    }
    let mut commit = 0;
    for (index, group) in groups.iter().enumerate() {
        let last = index + 1 == groups.len();
        if !last {
            commit = index + 1;
            continue;
        }
        let finished = (group.kind == SegKind::Other && ends_with_blank(source, group))
            || (group.kind == SegKind::Fence && group.closed);
        if finished {
            commit = index + 1;
        }
    }
    if commit == 0 {
        groups[0].start
    } else if commit == groups.len() {
        source.len()
    } else {
        groups[commit].start
    }
}

fn ends_with_blank(source: &str, group: &Group) -> bool {
    let rest = &source[group.end..];
    !rest.is_empty() && rest.trim().is_empty()
}

fn scan_lines(source: &str) -> Vec<RawLine> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (index, separator) in source.match_indices('\n') {
        let end = index + separator.len();
        let text = source[start..index].trim_end_matches('\r').to_string();
        lines.push(RawLine { start, end, text });
        start = end;
    }
    if start < source.len() || source.is_empty() {
        let text = source[start..].trim_end_matches('\r').to_string();
        if !text.is_empty() || start < source.len() {
            lines.push(RawLine {
                start,
                end: source.len(),
                text,
            });
        }
    }
    lines
}

fn merge_groups(source: &str, lines: &[RawLine]) -> Vec<Group> {
    let mut groups = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if is_blank(&lines[index].text) {
            index += 1;
            continue;
        }
        if let Some((marker, count, indent)) = opening_fence(&lines[index].text) {
            let start = lines[index].start;
            index += 1;
            let mut closed = false;
            while index < lines.len() {
                if closing_fence(&lines[index].text, marker, count) {
                    closed = true;
                    index += 1;
                    break;
                }
                index += 1;
            }
            let end = lines[index.saturating_sub(1)].end;
            groups.push(Group {
                start,
                end,
                kind: SegKind::Fence,
                closed,
                indent,
            });
            continue;
        }
        let start = lines[index].start;
        let indent = indent_of(&lines[index].text);
        let kind = classify(&lines[index].text);
        index += 1;
        while index < lines.len()
            && !is_blank(&lines[index].text)
            && opening_fence(&lines[index].text).is_none()
        {
            index += 1;
        }
        let end = lines[index.saturating_sub(1)].end;
        groups.push(Group {
            start,
            end,
            kind,
            closed: false,
            indent,
        });
    }
    let mut merged: Vec<Group> = Vec::new();
    for group in groups {
        if let Some(previous) = merged.last_mut()
            && continues(source, previous, &group)
        {
            previous.end = group.end;
            previous.closed = group.closed;
            continue;
        }
        merged.push(group);
    }
    merged
}

fn continues(source: &str, previous: &Group, next: &Group) -> bool {
    let gap = &source[previous.end..next.start];
    let single_blank =
        gap.bytes().filter(|byte| *byte == b'\n').count() == 1 && gap.trim().is_empty();
    if !single_blank {
        return false;
    }
    match previous.kind {
        SegKind::List => {
            next.kind == SegKind::List
                || (next.kind == SegKind::Other && next.indent >= 2)
                || (next.kind == SegKind::Fence && next.indent >= 2)
        }
        SegKind::Quote => next.kind == SegKind::Quote,
        SegKind::Fence | SegKind::Other => false,
    }
}

fn classify(text: &str) -> SegKind {
    if is_quote(text) {
        SegKind::Quote
    } else if is_list_item(text) {
        SegKind::List
    } else {
        SegKind::Other
    }
}

fn is_blank(text: &str) -> bool {
    text.trim().is_empty()
}

fn indent_of(text: &str) -> usize {
    text.chars()
        .take_while(|character| *character == ' ')
        .count()
}

fn is_quote(text: &str) -> bool {
    let trimmed = text.trim_start_matches(' ');
    trimmed.starts_with('>')
}

fn is_list_item(text: &str) -> bool {
    let indent = indent_of(text);
    if indent > 3 {
        return false;
    }
    let rest = &text.as_bytes()[indent..];
    if matches!(rest.first(), Some(b'-' | b'*' | b'+')) {
        return rest.get(1).is_some_and(|byte| byte.is_ascii_whitespace());
    }
    let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
    if digits == 0 || digits > 9 {
        return false;
    }
    let after = &rest[digits..];
    let Some((marker, tail)) = after.split_first() else {
        return false;
    };
    (*marker == b'.' || *marker == b')')
        && tail.first().is_some_and(|byte| byte.is_ascii_whitespace())
}

fn opening_fence(text: &str) -> Option<(char, usize, usize)> {
    let indent = indent_of(text);
    if indent > 3 {
        return None;
    }
    let rest = &text[indent..];
    let marker = rest.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }
    let count = rest
        .chars()
        .take_while(|character| *character == marker)
        .count();
    if count < 3 {
        return None;
    }
    let after = &rest[count..];
    if marker == '`' && after.contains('`') {
        return None;
    }
    Some((marker, count, indent))
}

fn closing_fence(text: &str, marker: char, count: usize) -> bool {
    if indent_of(text) > 3 {
        return false;
    }
    let trimmed = text.trim();
    !trimmed.is_empty()
        && trimmed.chars().all(|character| character == marker)
        && trimmed.chars().count() >= count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document_blocks(source: &str) -> Vec<Block> {
        MarkdownDocument::from_markdown(source)
            .blocks()
            .into_iter()
            .cloned()
            .collect()
    }

    #[test]
    fn parses_the_block_kinds_a_chat_pane_needs() {
        let source = "\
# Title

Hello **bold** and *em* and `code` and [docs](https://example.test/a).

- item
  - nested
- [x] done
- [ ] open

> quoted

| h | n |
| --- | ---: |
| a | 1 |

---

```rust
fn main() {}
```
";
        let blocks = document_blocks(source);
        assert!(matches!(blocks[0], Block::Heading { level: 1, .. }));
        let Block::Paragraph { inlines } = &blocks[1] else {
            panic!("paragraph");
        };
        assert!(
            inlines
                .iter()
                .any(|inline| matches!(inline, Inline::Strong(_)))
        );
        assert!(
            inlines
                .iter()
                .any(|inline| matches!(inline, Inline::Emphasis(_)))
        );
        assert!(
            inlines
                .iter()
                .any(|inline| matches!(inline, Inline::Code(_)))
        );
        assert!(inlines.iter().any(|inline| matches!(
            inline,
            Inline::Link { destination, .. } if destination == "https://example.test/a"
        )));
        let Block::List { items, .. } = &blocks[2] else {
            panic!("list");
        };
        assert_eq!(items.len(), 3);
        assert!(
            matches!(items[0].blocks.first(), Some(Block::List { .. }))
                || items[0].blocks.len() >= 2
        );
        assert_eq!(items[1].checked, Some(true));
        assert_eq!(items[2].checked, Some(false));
        assert!(matches!(blocks[3], Block::Quote { .. }));
        let Block::Table { headers, rows, .. } = &blocks[4] else {
            panic!("table");
        };
        assert_eq!(headers.len(), 2);
        assert_eq!(rows.len(), 1);
        assert!(matches!(blocks[5], Block::Rule));
        let Block::Code { language, text } = &blocks[6] else {
            panic!("code");
        };
        assert_eq!(language.as_deref(), Some("rust"));
        assert_eq!(text, "fn main() {}");
    }

    #[test]
    fn appending_reparses_only_the_tail() {
        let mut document = MarkdownDocument::new();
        document.append("# Title\n\nHello");
        let generations = document.cached_generations();
        let stable_parses = document.stable_parse_count();
        assert!(!generations.is_empty(), "the heading is stable");
        assert_eq!(document.tail_block_count(), 1);

        document.append(" world");
        assert_eq!(document.cached_generations(), generations);
        assert_eq!(document.stable_parse_count(), stable_parses);
        assert!(document.tail_parse_count() >= 2);
        let Block::Paragraph { inlines } = document.blocks().last().unwrap() else {
            panic!("tail paragraph");
        };
        let text = inlines
            .iter()
            .map(|inline| match inline {
                Inline::Text(text) => text.as_str(),
                _ => "",
            })
            .collect::<String>();
        assert_eq!(text, "Hello world");
    }

    #[test]
    fn streaming_matches_a_full_parse() {
        let source = "\
# Title

Hello

- one

- two

> quote

```
let x = 1;
```

| a |
| - |
| b |

Still going
";
        let expected = document_blocks(source);
        let mut document = MarkdownDocument::new();
        for chunk in source.chars() {
            document.append(&chunk.to_string());
            let got: Vec<Block> = document.blocks().into_iter().cloned().collect();
            let full = document_blocks(document.source());
            assert_eq!(got, full, "diverged after {:?}", document.source());
        }
        let got: Vec<Block> = document.blocks().into_iter().cloned().collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn a_closed_fence_stays_cached_while_the_tail_grows() {
        let mut document = MarkdownDocument::new();
        document.append("```rust\nfn main() {\n");
        assert_eq!(document.cached_block_count(), 0);
        document.append("}\n```\n\nAfter");
        assert!(document.cached_block_count() >= 1);
        let generations = document.cached_generations();
        let parses = document.stable_parse_count();
        document.append("ward");
        assert_eq!(document.cached_generations(), generations);
        assert_eq!(document.stable_parse_count(), parses);
        assert!(document.blocks().iter().any(|block| matches!(
            block,
            Block::Code { language: Some(lang), text } if lang == "rust" && text.contains("fn main")
        )));
    }

    #[test]
    fn replacing_text_drops_the_cache() {
        let mut document = MarkdownDocument::from_markdown("# One\n\n");
        assert!(document.cached_block_count() >= 1);
        document.set_text("# Two\n\n");
        let Block::Heading { inlines, .. } = document.blocks()[0] else {
            panic!("heading");
        };
        assert!(matches!(inlines.first(), Some(Inline::Text(text)) if text == "Two"));
    }
}
