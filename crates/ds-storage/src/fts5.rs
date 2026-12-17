//! CJK bigram/codepoint pre-tokenizer and FTS5 query builder.
//!
//! SQLite's built-in `unicode61` tokenizer treats contiguous CJK runs as single
//! unsplit tokens, breaking substring search in Chinese, Japanese, and Korean
//! notes. This module splits CJK runs into unigrams and overlapping bigrams,
//! inserts boundaries between letters and digits, strips HTML tags prior to
//! indexing, and builds safe FTS5 `MATCH` expressions.

pub use crate::fts5_text::{extract_snippet, strip_html_for_index};

/// Returns `true` if `ch` belongs to a CJK ideograph, Kana, Bopomofo, or Hangul block.
///
/// # Examples
///
/// ```
/// use ds_storage::fts5::is_cjk_char;
///
/// assert!(is_cjk_char('笔'));
/// assert!(is_cjk_char('記'));
/// assert!(!is_cjk_char('A'));
/// assert!(!is_cjk_char('。'));
/// ```
#[must_use]
pub fn is_cjk_char(ch: char) -> bool {
    let code = ch as u32;
    matches!(
        code,
        0x1100..=0x11FF
            | 0x3041..=0x3096
            | 0x30A1..=0x30FA
            | 0x3105..=0x312F
            | 0x3131..=0x318E
            | 0x31A0..=0x31BF
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA000..=0xA48F
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2FA1F
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Cjk,
    Alpha,
    Digit,
    Separator,
}

fn classify(ch: char) -> CharClass {
    if is_cjk_char(ch) {
        CharClass::Cjk
    } else if ch.is_ascii_digit() {
        CharClass::Digit
    } else if ch.is_alphanumeric() || ch == '_' {
        CharClass::Alpha
    } else {
        CharClass::Separator
    }
}

/// Pre-tokenizes mixed Chinese/Japanese/Korean and Latin/numeric text for FTS5 indexing.
///
/// Emits unigrams and overlapping bigrams for CJK runs, and segments Latin/numeric
/// transitions while preserving the combined alphanumeric token so both exact and
/// partial matches succeed.
///
/// # Examples
///
/// ```
/// use ds_storage::fts5::pre_tokenize;
///
/// let tokens = pre_tokenize("群晖笔记2026");
/// assert!(tokens.contains("群晖"));
/// assert!(tokens.contains("晖笔"));
/// assert!(tokens.contains("笔记"));
/// assert!(tokens.contains("2026"));
/// ```
#[must_use]
pub fn pre_tokenize(input: &str) -> String {
    let mut out = String::with_capacity(input.len().saturating_mul(3));
    let mut cjk_run: Vec<char> = Vec::new();
    let mut latin_run = String::new();
    let mut sub_start = 0_usize;
    let mut last_sub_class: Option<CharClass> = None;

    let flush_cjk = |run: &mut Vec<char>, out: &mut String| {
        if run.is_empty() {
            return;
        }
        for &ch in run.iter() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push(ch);
        }
        for pair in run.windows(2) {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push(pair[0]);
            out.push(pair[1]);
        }
        run.clear();
    };

    let flush_latin =
        |full: &mut String, sub_start: &mut usize, last_cls: &mut Option<CharClass>, out: &mut String| {
            if full.is_empty() {
                return;
            }
            if *sub_start < full.len() && *sub_start > 0 {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(&full[*sub_start..]);
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(full);
            full.clear();
            *sub_start = 0;
            *last_cls = None;
        };

    for ch in input.chars() {
        let cls = if ch.is_ascii() {
            if ch.is_ascii_digit() {
                CharClass::Digit
            } else if ch.is_ascii_alphabetic() || ch == '_' {
                CharClass::Alpha
            } else {
                CharClass::Separator
            }
        } else {
            classify(ch)
        };
        match cls {
            CharClass::Cjk => {
                flush_latin(&mut latin_run, &mut sub_start, &mut last_sub_class, &mut out);
                cjk_run.push(ch);
            }
            CharClass::Alpha | CharClass::Digit => {
                flush_cjk(&mut cjk_run, &mut out);
                if ch.is_ascii() {
                    let lower = ch.to_ascii_lowercase();
                    if let Some(prev) = last_sub_class
                        && prev != cls
                        && sub_start < latin_run.len()
                    {
                        if !out.is_empty() {
                            out.push(' ');
                        }
                        out.push_str(&latin_run[sub_start..]);
                        sub_start = latin_run.len();
                    }
                    latin_run.push(lower);
                    last_sub_class = Some(cls);
                } else {
                    for lower in ch.to_lowercase() {
                        if let Some(prev) = last_sub_class
                            && prev != cls
                            && sub_start < latin_run.len()
                        {
                            if !out.is_empty() {
                                out.push(' ');
                            }
                            out.push_str(&latin_run[sub_start..]);
                            sub_start = latin_run.len();
                        }
                        latin_run.push(lower);
                        last_sub_class = Some(cls);
                    }
                }
            }
            CharClass::Separator => {
                flush_cjk(&mut cjk_run, &mut out);
                flush_latin(&mut latin_run, &mut sub_start, &mut last_sub_class, &mut out);
            }
        }
    }

    flush_cjk(&mut cjk_run, &mut out);
    flush_latin(&mut latin_run, &mut sub_start, &mut last_sub_class, &mut out);

    out
}

/// Structured term parsed from a raw search query for both FTS5 and in-memory search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParsedTerm {
    /// Single CJK character.
    CjkUnigram(char),
    /// Two-character CJK bigram.
    CjkBigram(char, char),
    /// Quoted CJK run of 3 or more characters requiring contiguous phrase verification.
    CjkPhrase(Vec<char>),
    /// Unquoted lowercased word prefix (`"word"*`).
    WordPrefix(String),
    /// Quoted single lowercased word (`"word"`).
    WordExact(String),
    /// Quoted multi-word phrase (`"w1 w2 ..."`).
    WordPhrase(Vec<String>),
}

/// Parsed search query carrying structured terms, FTS5 `MATCH` expression, and fallback flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedKeywordQuery {
    pub(crate) terms: Vec<ParsedTerm>,
    pub(crate) fts5_expr: String,
    pub(crate) needs_phrase_verify: bool,
    pub(crate) has_non_ascii_word: bool,
}

fn quote_fts_literal(token: &str) -> String {
    let escaped = token.replace('"', "\"\"");
    format!("\"{escaped}\"")
}

fn append_unquoted_segment(segment: &str, parts: &mut Vec<String>, terms: &mut Vec<ParsedTerm>) {
    let mut cjk_run: Vec<char> = Vec::new();
    let mut word_run = String::new();

    let flush_cjk = |run: &mut Vec<char>, parts: &mut Vec<String>, terms: &mut Vec<ParsedTerm>| {
        if run.is_empty() {
            return;
        }
        if run.len() == 1 {
            parts.push(quote_fts_literal(&run[0].to_string()));
            terms.push(ParsedTerm::CjkUnigram(run[0]));
        } else {
            for pair in run.windows(2) {
                let mut bigram = String::with_capacity(8);
                bigram.push(pair[0]);
                bigram.push(pair[1]);
                parts.push(quote_fts_literal(&bigram));
                terms.push(ParsedTerm::CjkBigram(pair[0], pair[1]));
            }
        }
        run.clear();
    };

    let flush_word = |word: &mut String, parts: &mut Vec<String>, terms: &mut Vec<ParsedTerm>| {
        if word.is_empty() {
            return;
        }
        let quoted = quote_fts_literal(word);
        parts.push(format!("{quoted}*"));
        terms.push(ParsedTerm::WordPrefix(std::mem::take(word)));
    };

    for ch in segment.chars() {
        match classify(ch) {
            CharClass::Cjk => {
                flush_word(&mut word_run, parts, terms);
                cjk_run.push(ch);
            }
            CharClass::Alpha | CharClass::Digit => {
                flush_cjk(&mut cjk_run, parts, terms);
                for lower in ch.to_lowercase() {
                    word_run.push(lower);
                }
            }
            CharClass::Separator => {
                flush_cjk(&mut cjk_run, parts, terms);
                flush_word(&mut word_run, parts, terms);
            }
        }
    }
    flush_cjk(&mut cjk_run, parts, terms);
    flush_word(&mut word_run, parts, terms);
}

fn append_quoted_segment(phrase: &str, parts: &mut Vec<String>, terms: &mut Vec<ParsedTerm>) {
    if !phrase.chars().any(is_cjk_char) {
        let mut words: Vec<String> = Vec::new();
        let mut current = String::new();
        for ch in phrase.chars() {
            match classify(ch) {
                CharClass::Alpha | CharClass::Digit => {
                    for lower in ch.to_lowercase() {
                        current.push(lower);
                    }
                }
                CharClass::Separator | CharClass::Cjk => {
                    if !current.is_empty() {
                        words.push(std::mem::take(&mut current));
                    }
                }
            }
        }
        if !current.is_empty() {
            words.push(current);
        }
        if !words.is_empty() {
            parts.push(quote_fts_literal(&words.join(" ")));
            if words.len() == 1 {
                terms.push(ParsedTerm::WordExact(words.into_iter().next().expect("single word")));
            } else {
                terms.push(ParsedTerm::WordPhrase(words));
            }
        }
        return;
    }

    let mut cjk_run: Vec<char> = Vec::new();
    let mut word_run = String::new();

    let flush_cjk = |run: &mut Vec<char>, parts: &mut Vec<String>, terms: &mut Vec<ParsedTerm>| {
        if run.is_empty() {
            return;
        }
        if run.len() == 1 {
            parts.push(quote_fts_literal(&run[0].to_string()));
            terms.push(ParsedTerm::CjkUnigram(run[0]));
        } else {
            let mut bigrams = Vec::with_capacity(run.len() - 1);
            for pair in run.windows(2) {
                let mut bigram = String::with_capacity(8);
                bigram.push(pair[0]);
                bigram.push(pair[1]);
                bigrams.push(bigram);
            }
            parts.push(quote_fts_literal(&bigrams.join(" ")));
            if run.len() == 2 {
                terms.push(ParsedTerm::CjkBigram(run[0], run[1]));
            } else {
                terms.push(ParsedTerm::CjkPhrase(run.clone()));
            }
        }
        run.clear();
    };

    let flush_word = |word: &mut String, parts: &mut Vec<String>, terms: &mut Vec<ParsedTerm>| {
        if word.is_empty() {
            return;
        }
        parts.push(quote_fts_literal(word));
        terms.push(ParsedTerm::WordExact(std::mem::take(word)));
    };

    for ch in phrase.chars() {
        match classify(ch) {
            CharClass::Cjk => {
                flush_word(&mut word_run, parts, terms);
                cjk_run.push(ch);
            }
            CharClass::Alpha | CharClass::Digit => {
                flush_cjk(&mut cjk_run, parts, terms);
                for lower in ch.to_lowercase() {
                    word_run.push(lower);
                }
            }
            CharClass::Separator => {
                flush_cjk(&mut cjk_run, parts, terms);
                flush_word(&mut word_run, parts, terms);
            }
        }
    }
    flush_cjk(&mut cjk_run, parts, terms);
    flush_word(&mut word_run, parts, terms);
}

/// Parses `raw_query` into structured search terms and an FTS5 `MATCH` expression.
#[must_use]
pub(crate) fn parse_search_query(raw_query: &str) -> Option<ParsedKeywordQuery> {
    let mut parts: Vec<String> = Vec::new();
    let mut terms: Vec<ParsedTerm> = Vec::new();
    let mut chars = raw_query.chars().peekable();
    let mut unquoted = String::new();

    while let Some(ch) = chars.next() {
        if ch == '"' {
            if !unquoted.is_empty() {
                append_unquoted_segment(&unquoted, &mut parts, &mut terms);
                unquoted.clear();
            }
            let mut phrase = String::new();
            for inner in chars.by_ref() {
                if inner == '"' {
                    break;
                }
                phrase.push(inner);
            }
            append_quoted_segment(&phrase, &mut parts, &mut terms);
        } else {
            unquoted.push(ch);
        }
    }

    if !unquoted.is_empty() {
        append_unquoted_segment(&unquoted, &mut parts, &mut terms);
    }

    parts.truncate(64);
    terms.truncate(64);
    if parts.is_empty() {
        return None;
    }

    let mut needs_phrase_verify = false;
    let mut has_non_ascii_word = false;
    for term in &terms {
        match term {
            ParsedTerm::CjkUnigram(_) | ParsedTerm::CjkBigram(_, _) => {}
            ParsedTerm::CjkPhrase(_) => {
                needs_phrase_verify = true;
            }
            ParsedTerm::WordPrefix(w) | ParsedTerm::WordExact(w) => {
                if w.contains('_') {
                    needs_phrase_verify = true;
                }
                if !w.is_ascii() {
                    has_non_ascii_word = true;
                }
            }
            ParsedTerm::WordPhrase(words) => {
                needs_phrase_verify = true;
                if words.iter().any(|w| !w.is_ascii()) {
                    has_non_ascii_word = true;
                }
            }
        }
    }

    Some(ParsedKeywordQuery {
        terms,
        fts5_expr: parts.join(" "),
        needs_phrase_verify,
        has_non_ascii_word,
    })
}

/// Converts a user search string into a safe SQLite FTS5 `MATCH` query expression.
///
/// Returns `None` when the input contains no indexable characters (for example,
/// empty strings or punctuation only), preventing FTS5 syntax errors.
///
/// # Examples
///
/// ```
/// use ds_storage::fts5::build_fts5_query;
///
/// assert_eq!(
///     build_fts5_query("笔记本 rust"),
///     Some("\"笔记\" \"记本\" \"rust\"*".to_owned())
/// );
/// assert_eq!(build_fts5_query("   ...  "), None);
/// ```
#[must_use]
pub fn build_fts5_query(raw_query: &str) -> Option<String> {
    parse_search_query(raw_query).map(|q| q.fts5_expr)
}
