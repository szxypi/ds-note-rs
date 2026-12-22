//! Instant WYSIWYG Markdown input triggers, Slash commands, `#tag` autocomplete,
//! rich inline-run splitting, and document outline/statistics helpers.

use crate::rich_markdown_parse::{parse_checklist_line, parse_ordered_line, split_table_row};
use crate::rich_model::{InlineRun, RichBlock, RichDocument};
use crate::rich_ops::merge_adjacent_runs;
use crate::rich_table::{DEFAULT_TABLE_COLS, DEFAULT_TABLE_ROWS, MAX_TABLE_COLS};
use crate::text_input_utf16::clamp_char_boundary;

/// Target block type for instant Markdown input rules, Slash commands, and the Block Menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockConvertKind {
    Paragraph,
    Heading(u8),
    Bullet,
    Ordered(usize),
    Checklist(bool),
    Blockquote,
    Callout(&'static str),
    CodeBlock(String),
    Table { rows: usize, cols: usize },
    TableWithHeaders(Vec<String>),
    HorizontalRule,
    Timestamp,
}

/// Detected instant WYSIWYG Markdown block rule and remaining trailing text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockInputTrigger {
    pub kind: BlockConvertKind,
    pub remainder: String,
}

/// Static descriptor for an item in the `/` Slash Command Palette.
#[derive(Debug, Clone)]
pub struct SlashCommandItem {
    pub id: &'static str,
    pub icon: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
    pub hint: &'static str,
    pub keywords: &'static str,
    pub kind: BlockConvertKind,
}

/// Ordered catalog of Slash commands shown when typing `/` on a RichText block.
pub const SLASH_COMMANDS: &[SlashCommandItem] = &[
    SlashCommandItem {
        id: "h1",
        icon: "icons/note.svg",
        zh: "一级标题",
        en: "Heading 1",
        hint: "#",
        keywords: "h1 heading1 title bt1 biaoti yiji",
        kind: BlockConvertKind::Heading(1),
    },
    SlashCommandItem {
        id: "h2",
        icon: "icons/note.svg",
        zh: "二级标题",
        en: "Heading 2",
        hint: "##",
        keywords: "h2 heading2 subtitle bt2 erji",
        kind: BlockConvertKind::Heading(2),
    },
    SlashCommandItem {
        id: "h3",
        icon: "icons/note.svg",
        zh: "三级标题",
        en: "Heading 3",
        hint: "###",
        keywords: "h3 heading3 bt3 sanji",
        kind: BlockConvertKind::Heading(3),
    },
    SlashCommandItem {
        id: "paragraph",
        icon: "icons/note.svg",
        zh: "正文段落",
        en: "Paragraph",
        hint: "Ctrl+0",
        keywords: "p text body paragraph zhengwen duanluo",
        kind: BlockConvertKind::Paragraph,
    },
    SlashCommandItem {
        id: "bullet",
        icon: "icons/list.svg",
        zh: "无序列表",
        en: "Bulleted List",
        hint: "- ",
        keywords: "ul bullet list wuxu liebiao",
        kind: BlockConvertKind::Bullet,
    },
    SlashCommandItem {
        id: "ordered",
        icon: "icons/ordered.svg",
        zh: "有序列表",
        en: "Numbered List",
        hint: "1. ",
        keywords: "ol ordered number list youxu bianhao",
        kind: BlockConvertKind::Ordered(1),
    },
    SlashCommandItem {
        id: "checklist",
        icon: "icons/todo.svg",
        zh: "任务清单",
        en: "Checklist",
        hint: "[] ",
        keywords: "todo task check checklist renwu daiban",
        kind: BlockConvertKind::Checklist(false),
    },
    SlashCommandItem {
        id: "quote",
        icon: "icons/quote.svg",
        zh: "引用块",
        en: "Blockquote",
        hint: "> ",
        keywords: "quote blockquote yinyong",
        kind: BlockConvertKind::Blockquote,
    },
    SlashCommandItem {
        id: "callout-note",
        icon: "icons/info.svg",
        zh: "提示标注 (Note)",
        en: "Note Callout",
        hint: "[!NOTE]",
        keywords: "callout note info tishi bianzhu",
        kind: BlockConvertKind::Callout("NOTE"),
    },
    SlashCommandItem {
        id: "callout-tip",
        icon: "icons/check.svg",
        zh: "技巧标注 (Tip)",
        en: "Tip Callout",
        hint: "[!TIP]",
        keywords: "callout tip jiqiao",
        kind: BlockConvertKind::Callout("TIP"),
    },
    SlashCommandItem {
        id: "callout-warn",
        icon: "icons/info.svg",
        zh: "警告标注 (Warning)",
        en: "Warning Callout",
        hint: "[!WARNING]",
        keywords: "callout warn warning jinggao",
        kind: BlockConvertKind::Callout("WARNING"),
    },
    SlashCommandItem {
        id: "code",
        icon: "icons/code.svg",
        zh: "代码块",
        en: "Code Block",
        hint: "```",
        keywords: "code pre fence daima",
        kind: BlockConvertKind::CodeBlock(String::new()),
    },
    SlashCommandItem {
        id: "table",
        icon: "icons/table.svg",
        zh: "表格",
        en: "Table",
        hint: "3×3 / 4x3",
        keywords: "table tbl grid biaoge bg 表格",
        kind: BlockConvertKind::Table {
            rows: DEFAULT_TABLE_ROWS,
            cols: DEFAULT_TABLE_COLS,
        },
    },
    SlashCommandItem {
        id: "hr",
        icon: "icons/rule.svg",
        zh: "水平分隔线",
        en: "Divider",
        hint: "---",
        keywords: "hr rule divider line fengexian",
        kind: BlockConvertKind::HorizontalRule,
    },
    SlashCommandItem {
        id: "timestamp",
        icon: "icons/clock.svg",
        zh: "当前日期时间",
        en: "Date & Time",
        hint: "now",
        keywords: "time date now riqi shijian",
        kind: BlockConvertKind::Timestamp,
    },
];

/// Heading entry in a RichText document outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichOutlineItem {
    pub block_idx: usize,
    pub level: u8,
    pub title: String,
}

/// Summary statistics for the RichText bottom status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RichDocStats {
    pub blocks: usize,
    pub words: usize,
    pub chars: usize,
    pub reading_mins: usize,
}

/// Detects SiYuan/Memos-style instant WYSIWYG block conversion rules typed in a `Paragraph`.
#[must_use]
pub fn detect_block_input_rule(text: &str) -> Option<BlockInputTrigger> {
    if text == "---" || text == "***" {
        return Some(BlockInputTrigger {
            kind: BlockConvertKind::HorizontalRule,
            remainder: String::new(),
        });
    }
    for (prefix, level) in [("### ", 3u8), ("## ", 2), ("# ", 1)] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return Some(BlockInputTrigger {
                kind: BlockConvertKind::Heading(level),
                remainder: rest.to_owned(),
            });
        }
    }
    if let Some((checked, rest)) = parse_checklist_line(text) {
        return Some(BlockInputTrigger {
            kind: BlockConvertKind::Checklist(checked),
            remainder: rest.to_owned(),
        });
    }
    for (prefix, checked) in [
        ("[ ] ", false),
        ("[] ", false),
        ("[x] ", true),
        ("[X] ", true),
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return Some(BlockInputTrigger {
                kind: BlockConvertKind::Checklist(checked),
                remainder: rest.to_owned(),
            });
        }
    }
    if let Some(rest) = text
        .strip_prefix("- ")
        .or_else(|| text.strip_prefix("* "))
        .or_else(|| text.strip_prefix("+ "))
    {
        return Some(BlockInputTrigger {
            kind: BlockConvertKind::Bullet,
            remainder: rest.to_owned(),
        });
    }
    if let Some((num, rest)) = parse_ordered_line(text)
        && num <= 9999
    {
        return Some(BlockInputTrigger {
            kind: BlockConvertKind::Ordered(num),
            remainder: rest.to_owned(),
        });
    }
    if let Some(rest) = text.strip_prefix("> ") {
        return Some(BlockInputTrigger {
            kind: BlockConvertKind::Blockquote,
            remainder: rest.to_owned(),
        });
    }
    if let Some(after) = text.strip_prefix("```")
        && let Some((lang, rest)) = after.split_once(' ')
        && lang.len() <= 24
        && lang
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '#'))
    {
        return Some(BlockInputTrigger {
            kind: BlockConvertKind::CodeBlock(lang.to_owned()),
            remainder: rest.to_owned(),
        });
    }
    if text.starts_with('|') && text.ends_with("| ") {
        let cells = split_table_row(text.trim_end());
        if (2..=MAX_TABLE_COLS).contains(&cells.len()) && cells.iter().any(|c| !c.is_empty()) {
            return Some(BlockInputTrigger {
                kind: BlockConvertKind::TableWithHeaders(cells),
                remainder: String::new(),
            });
        }
    }
    None
}

/// Parses dynamic slash table dimensions such as `4x3`, `table 4x3`, `table5*2`, or `表格 3×4`.
#[must_use]
pub fn parse_slash_table_dims(query: &str) -> Option<(usize, usize)> {
    let mut q = query.trim();
    for prefix in ["table", "tbl", "biaoge", "表格", "bg"] {
        if q.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        {
            q = q[prefix.len()..].trim();
            break;
        }
    }
    let sep_pos = q.find(['x', 'X', '*', '×'])?;
    let sep_len = q[sep_pos..].chars().next()?.len_utf8();
    let r_str = q[..sep_pos].trim();
    let c_str = q[sep_pos + sep_len..].trim();
    if r_str.is_empty() || c_str.is_empty() {
        return None;
    }
    let rows = r_str.parse::<usize>().ok()?.clamp(1, 20);
    let cols = c_str.parse::<usize>().ok()?.clamp(1, 12);
    Some((rows, cols))
}

/// Resolves a [`SlashCommandItem`] into its concrete [`BlockConvertKind`], applying any dimension suffix on `/table`.
#[must_use]
pub fn resolve_slash_command_kind(item: &SlashCommandItem, query: &str) -> BlockConvertKind {
    if matches!(item.kind, BlockConvertKind::Table { .. })
        && let Some((rows, cols)) = parse_slash_table_dims(query)
    {
        return BlockConvertKind::Table { rows, cols };
    }
    item.kind.clone()
}

/// Detects an active `/` (or `／`) Slash command query when typing at the start of a `Paragraph`.
#[must_use]
pub fn detect_slash_query(text: &str) -> Option<&str> {
    let query = text.strip_prefix('/').or_else(|| text.strip_prefix('／'))?;
    if query.len() <= 24 && (!query.chars().any(char::is_whitespace) || parse_slash_table_dims(query).is_some()) {
        Some(query)
    } else {
        None
    }
}

/// Filters [`SLASH_COMMANDS`] case-insensitively across bilingual labels, hints, and keywords.
#[must_use]
pub fn filter_slash_commands(query: &str) -> Vec<&'static SlashCommandItem> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return SLASH_COMMANDS.iter().collect();
    }
    let mut out: Vec<&'static SlashCommandItem> = Vec::new();
    if parse_slash_table_dims(&q).is_some()
        && let Some(tbl) = SLASH_COMMANDS.iter().find(|item| item.id == "table")
    {
        out.push(tbl);
    }
    for item in SLASH_COMMANDS {
        if out.iter().any(|existing| existing.id == item.id) {
            continue;
        }
        if item.zh.to_ascii_lowercase().contains(&q)
            || item.en.to_ascii_lowercase().contains(&q)
            || item.hint.to_ascii_lowercase().contains(&q)
            || item.keywords.contains(&q)
        {
            out.push(item);
        }
    }
    out
}

/// Detects an active inline `#tag` token at `cursor_byte` for Memos-style tag autocomplete.
#[must_use]
pub fn detect_inline_tag_query(text: &str, cursor_byte: usize) -> Option<(usize, &str)> {
    let cur = clamp_char_boundary(text, cursor_byte);
    let prefix = &text[..cur];
    let hash_pos = prefix.rfind('#')?;
    if hash_pos > 0 {
        let prev = prefix[..hash_pos].chars().next_back()?;
        if !prev.is_whitespace() {
            return None;
        }
    }
    let query = &prefix[hash_pos + 1..];
    if query.len() <= 32 && !query.chars().any(|c| c.is_whitespace() || c == '#') {
        Some((hash_pos, query))
    } else {
        None
    }
}

/// Filters workspace tags matching `query`, prioritizing prefix matches up to `limit`.
#[must_use]
pub fn filter_tag_suggestions<'a>(
    all_tags: &'a [String],
    query: &str,
    limit: usize,
) -> Vec<&'a str> {
    let q = query.trim().to_ascii_lowercase();
    if limit == 0 {
        return Vec::new();
    }
    if q.is_empty() {
        return all_tags.iter().map(String::as_str).take(limit).collect();
    }
    let mut prefix_hits = Vec::new();
    let mut contains_hits = Vec::new();
    for tag in all_tags {
        let lower = tag.to_ascii_lowercase();
        if lower.starts_with(&q) {
            prefix_hits.push(tag.as_str());
        } else if lower.contains(&q) {
            contains_hits.push(tag.as_str());
        }
    }
    prefix_hits.extend(contains_hits);
    prefix_hits.truncate(limit);
    prefix_hits
}

/// Splits multi-run inline spans at UTF-8 `byte_offset`, preserving inline formatting on both halves.
#[must_use]
pub fn split_runs_at_byte(
    runs: &[InlineRun],
    byte_offset: usize,
) -> (Vec<InlineRun>, Vec<InlineRun>) {
    let total_len: usize = runs.iter().map(|r| r.text.len()).sum();
    let clamped = byte_offset.min(total_len);
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut pos = 0usize;

    for run in runs {
        let r_start = pos;
        let r_end = pos + run.text.len();
        pos = r_end;
        if r_end <= clamped {
            if !run.text.is_empty() {
                left.push(run.clone());
            }
        } else if r_start >= clamped {
            if !run.text.is_empty() {
                right.push(run.clone());
            }
        } else {
            let rel = clamp_char_boundary(&run.text, clamped - r_start);
            let head = &run.text[..rel];
            let tail = &run.text[rel..];
            if !head.is_empty() {
                left.push(InlineRun {
                    text: head.to_owned(),
                    style: run.style.clone(),
                });
            }
            if !tail.is_empty() {
                right.push(InlineRun {
                    text: tail.to_owned(),
                    style: run.style.clone(),
                });
            }
        }
    }

    merge_adjacent_runs(&mut left);
    merge_adjacent_runs(&mut right);
    if left.is_empty() {
        left.push(InlineRun::plain(""));
    }
    if right.is_empty() {
        right.push(InlineRun::plain(""));
    }
    (left, right)
}

/// Extracts heading outline entries from a [`RichDocument`].
#[must_use]
pub fn extract_rich_outline(doc: &RichDocument) -> Vec<RichOutlineItem> {
    let mut out = Vec::new();
    for (block_idx, block) in doc.blocks.iter().enumerate() {
        if let RichBlock::Heading { level, runs, .. } = block.as_ref() {
            let title: String = runs.iter().map(|r| r.text.as_str()).collect();
            out.push(RichOutlineItem {
                block_idx,
                level: *level,
                title: title.trim().to_owned(),
            });
        }
    }
    out
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
    )
}

fn count_words_chars(s: &str, words: &mut usize, chars: &mut usize, in_word: &mut bool) {
    if s.is_ascii() {
        *chars += s.len();
        for &b in s.as_bytes() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C) {
                if *in_word {
                    *words += 1;
                    *in_word = false;
                }
            } else {
                *in_word = true;
            }
        }
        return;
    }
    for c in s.chars() {
        *chars += 1;
        if is_cjk(c) {
            if *in_word {
                *words += 1;
                *in_word = false;
            }
            *words += 1;
        } else if c.is_whitespace() {
            if *in_word {
                *words += 1;
                *in_word = false;
            }
        } else {
            *in_word = true;
        }
    }
}

/// Computes CJK-aware word, character, block, and reading-time totals directly from `doc`.
#[must_use]
pub fn compute_rich_doc_stats(doc: &RichDocument) -> RichDocStats {
    let (mut words, mut chars) = (0usize, 0usize);
    for block in &doc.blocks {
        let mut in_word = false;
        match block.as_ref() {
            RichBlock::Paragraph { runs, .. }
            | RichBlock::Heading { runs, .. }
            | RichBlock::BulletItem { runs, .. }
            | RichBlock::OrderedItem { runs, .. } => {
                for r in runs {
                    count_words_chars(&r.text, &mut words, &mut chars, &mut in_word);
                }
            }
            RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
                count_words_chars(text, &mut words, &mut chars, &mut in_word);
            }
            RichBlock::CodeBlock { code, .. } => {
                count_words_chars(code, &mut words, &mut chars, &mut in_word);
            }
            RichBlock::Table { rows, .. } => {
                for row in rows {
                    for cell in row {
                        count_words_chars(cell, &mut words, &mut chars, &mut in_word);
                        if in_word {
                            words += 1;
                            in_word = false;
                        }
                    }
                }
            }
            RichBlock::HorizontalRule
            | RichBlock::InlineImage { .. }
            | RichBlock::InlinePdf { .. } => {}
        }
        if in_word {
            words += 1;
        }
    }
    RichDocStats {
        blocks: doc.blocks.len(),
        words,
        chars,
        reading_mins: if words == 0 { 0 } else { words.div_ceil(200) },
    }
}

/// Returns `true` when `s` is a single trimmed `http://` or `https://` URL without whitespace.
#[must_use]
pub fn is_http_url(s: &str) -> bool {
    let t = s.trim();
    t.len() >= 10
        && (t.starts_with("http://") || t.starts_with("https://"))
        && !t.chars().any(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_model::{BlockAlign, InlineStyle};

    #[test]
    fn detects_siyuan_and_memos_block_input_rules() {
        assert_eq!(
            detect_block_input_rule("## Hello"),
            Some(BlockInputTrigger {
                kind: BlockConvertKind::Heading(2),
                remainder: "Hello".to_owned()
            })
        );
        assert_eq!(
            detect_block_input_rule("- item"),
            Some(BlockInputTrigger {
                kind: BlockConvertKind::Bullet,
                remainder: "item".to_owned()
            })
        );
        assert_eq!(
            detect_block_input_rule("12. step"),
            Some(BlockInputTrigger {
                kind: BlockConvertKind::Ordered(12),
                remainder: "step".to_owned()
            })
        );
        assert_eq!(
            detect_block_input_rule("[] task"),
            Some(BlockInputTrigger {
                kind: BlockConvertKind::Checklist(false),
                remainder: "task".to_owned()
            })
        );
        assert_eq!(
            detect_block_input_rule("- [x] done"),
            Some(BlockInputTrigger {
                kind: BlockConvertKind::Checklist(true),
                remainder: "done".to_owned()
            })
        );
        assert_eq!(
            detect_block_input_rule("> quote"),
            Some(BlockInputTrigger {
                kind: BlockConvertKind::Blockquote,
                remainder: "quote".to_owned()
            })
        );
        assert_eq!(
            detect_block_input_rule("```rust "),
            Some(BlockInputTrigger {
                kind: BlockConvertKind::CodeBlock("rust".to_owned()),
                remainder: String::new()
            })
        );
        assert_eq!(
            detect_block_input_rule("---"),
            Some(BlockInputTrigger {
                kind: BlockConvertKind::HorizontalRule,
                remainder: String::new()
            })
        );
        assert_eq!(detect_block_input_rule("normal text"), None);
    }

    #[test]
    fn slash_commands_and_inline_tags_filter_cleanly() {
        assert_eq!(detect_slash_query("/"), Some(""));
        assert_eq!(detect_slash_query("／code"), Some("code"));
        assert_eq!(detect_slash_query("/a b"), None);
        assert_eq!(detect_slash_query("text /code"), None);

        assert!(filter_slash_commands("todo").iter().any(|c| c.id == "checklist"));
        assert!(filter_slash_commands("表格").iter().any(|c| c.id == "table"));
        assert!(filter_slash_commands("note").iter().any(|c| c.id == "callout-note"));

        assert_eq!(detect_inline_tag_query("#work", 5), Some((0, "work")));
        assert_eq!(detect_inline_tag_query("see #proj/api", 13), Some((4, "proj/api")));
        assert_eq!(detect_inline_tag_query("# heading", 9), None);
        assert_eq!(detect_inline_tag_query("foo#bar", 7), None);

        let tags = vec![
            "backend".to_owned(),
            "dev/rust".to_owned(),
            "rust-ui".to_owned(),
        ];
        assert_eq!(
            filter_tag_suggestions(&tags, "rust", 5),
            vec!["rust-ui", "dev/rust"]
        );
    }

    #[test]
    fn splits_runs_at_cjk_byte_and_extracts_outline_and_stats() {
        let bold = InlineStyle {
            bold: true,
            ..Default::default()
        };
        let runs = vec![
            InlineRun::plain("你好"),
            InlineRun {
                text: "世界!".to_owned(),
                style: bold.clone(),
            },
        ];
        let cut = "你好".len() + "世".len();
        let (l, r) = split_runs_at_byte(&runs, cut);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].text, "你好");
        assert_eq!(l[1].text, "世");
        assert!(l[1].style.bold);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].text, "界!");
        assert!(r[0].style.bold);

        let mut doc = RichDocument::default();
        doc.push_block(RichBlock::Heading {
            level: 1,
            runs: vec![InlineRun::plain("标题A")],
            align: BlockAlign::Left,
        });
        doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("Hello 世界")],
            align: BlockAlign::Left,
            indent: 0,
        });
        let outline = extract_rich_outline(&doc);
        assert_eq!(outline.len(), 1);
        assert_eq!(outline[0].title, "标题A");
        let stats = compute_rich_doc_stats(&doc);
        assert_eq!((stats.blocks, stats.words, stats.reading_mins), (2, 6, 1));
        assert!(is_http_url(" https://github.com/siyuan-note/siyuan "));
        assert!(!is_http_url("not a url"));
    }

    #[test]
    fn detects_pipe_table_header_rule_and_dynamic_slash_dims() {
        assert_eq!(
            detect_block_input_rule("| Name | Role | "),
            Some(BlockInputTrigger {
                kind: BlockConvertKind::TableWithHeaders(vec!["Name".into(), "Role".into()]),
                remainder: String::new(),
            })
        );
        assert_eq!(detect_block_input_rule("| onlyone | "), None);

        assert_eq!(parse_slash_table_dims("4x3"), Some((4, 3)));
        assert_eq!(parse_slash_table_dims("table 5*4"), Some((5, 4)));
        assert_eq!(parse_slash_table_dims("表格3×6"), Some((3, 6)));
        assert_eq!(parse_slash_table_dims("99x99"), Some((20, 12)));
        assert_eq!(detect_slash_query("/table 4x3"), Some("table 4x3"));

        let filtered = filter_slash_commands("table 4x3");
        assert_eq!(filtered[0].id, "table");
        assert_eq!(
            resolve_slash_command_kind(filtered[0], "table 4x3"),
            BlockConvertKind::Table { rows: 4, cols: 3 }
        );
    }
}
