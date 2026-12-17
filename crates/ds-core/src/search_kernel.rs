//! Struct-of-Arrays (SoA) note search corpus and SIMD `memchr` / `aho-corasick`
//! fast substring/keyword scan kernels.

use crate::html_plain::{BRIEF_MAX_CHARS, html_to_plain_text_into_limit};
use crate::md5::md5_bytes;
use aho_corasick::{AhoCorasick, AhoCorasickBuilder};
use ds_types::{Note, ObjectId};
use memchr::memmem;

/// Boolean flags for a record indexed inside [`NoteSearchCorpus`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CorpusFlags {
    /// Whether the note body is encrypted.
    pub encrypted: bool,
    /// Whether the note is in the Recycle Bin.
    pub recycled: bool,
}

/// Contiguous Struct-of-Arrays (SoA) in-memory corpus for fast linear and
/// multi-term scanning across thousands of notes.
#[derive(Debug, Clone, Default)]
pub struct NoteSearchCorpus {
    /// Note identifiers.
    pub ids: Vec<ObjectId>,
    /// Original note titles.
    pub titles: Vec<String>,
    /// Lowercased titles for zero-alloc case-insensitive SIMD scans.
    pub titles_lower: Vec<String>,
    /// Extracted 120-char briefs.
    pub briefs: Vec<String>,
    /// Lowercased briefs for zero-alloc case-insensitive SIMD scans.
    pub briefs_lower: Vec<String>,
    /// MD5 digests of note bodies.
    pub hashes: Vec<[u8; 16]>,
    /// Last-modified Unix epoch seconds.
    pub mtimes: Vec<i64>,
    /// Encrypted flags.
    pub encrypted: Vec<bool>,
    /// Recycled flags.
    pub recycled: Vec<bool>,
}

impl NoteSearchCorpus {
    /// Pre-allocates column vectors for `capacity` notes.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            ids: Vec::with_capacity(capacity),
            titles: Vec::with_capacity(capacity),
            titles_lower: Vec::with_capacity(capacity),
            briefs: Vec::with_capacity(capacity),
            briefs_lower: Vec::with_capacity(capacity),
            hashes: Vec::with_capacity(capacity),
            mtimes: Vec::with_capacity(capacity),
            encrypted: Vec::with_capacity(capacity),
            recycled: Vec::with_capacity(capacity),
        }
    }

    /// Returns the number of indexed notes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Returns `true` when the corpus contains zero notes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Appends a pre-parsed record into contiguous SoA columns using `scratch`
    /// to avoid per-note plain-text allocations.
    pub fn push_html_record(
        &mut self,
        id: ObjectId,
        title: String,
        html_body: &str,
        mtime: i64,
        flags: CorpusFlags,
        scratch: &mut String,
    ) {
        let hash = md5_bytes(html_body.as_bytes());
        let (brief, brief_lower) = if flags.encrypted {
            (String::new(), String::new())
        } else {
            html_to_plain_text_into_limit(html_body, scratch, Some(BRIEF_MAX_CHARS));
            (scratch.clone(), fast_lowercase(scratch))
        };
        let title_lower = fast_lowercase(&title);

        self.ids.push(id);
        self.titles.push(title);
        self.titles_lower.push(title_lower);
        self.briefs.push(brief);
        self.briefs_lower.push(brief_lower);
        self.hashes.push(hash);
        self.mtimes.push(mtime);
        self.encrypted.push(flags.encrypted);
        self.recycled.push(flags.recycled);
    }

    /// Builds an SoA corpus from a slice of domain [`Note`] values.
    #[must_use]
    pub fn from_notes(notes: &[Note]) -> Self {
        let mut corpus = Self::with_capacity(notes.len());
        let mut scratch = String::with_capacity(512);
        for note in notes {
            corpus.push_html_record(
                note.object_id.clone(),
                note.title.clone(),
                &note.content,
                note.mtime,
                CorpusFlags {
                    encrypted: note.encrypt,
                    recycled: note.recycle,
                },
                &mut scratch,
            );
        }
        corpus
    }

    /// Searches titles and briefs case-insensitively using SIMD `memchr::memmem::Finder`,
    /// returning matching indices ordered by descending `mtime`.
    ///
    /// # Examples
    ///
    /// ```
    /// use ds_core::search_kernel::{CorpusFlags, NoteSearchCorpus};
    /// use ds_types::ObjectId;
    ///
    /// let mut corpus = NoteSearchCorpus::with_capacity(2);
    /// let mut scratch = String::new();
    /// corpus.push_html_record(ObjectId::from("n1"), "Synology NAS".into(), "<div>Backup guide</div>", 100, CorpusFlags::default(), &mut scratch);
    /// corpus.push_html_record(ObjectId::from("n2"), "Groceries".into(), "<div>Milk</div>", 200, CorpusFlags::default(), &mut scratch);
    /// let hits = corpus.search_substring("backup");
    /// assert_eq!(hits, vec![0]);
    /// ```
    #[must_use]
    pub fn search_substring(&self, query: &str) -> Vec<usize> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let needle_str = fast_lowercase(trimmed);
        let finder = memmem::Finder::new(needle_str.as_bytes());
        let mut hits = Vec::new();
        for idx in 0..self.ids.len() {
            if self.recycled[idx] {
                continue;
            }
            if finder.find(self.titles_lower[idx].as_bytes()).is_some()
                || finder.find(self.briefs_lower[idx].as_bytes()).is_some()
            {
                hits.push(idx);
            }
        }
        if hits.len() > 1 {
            hits.sort_unstable_by(|&a, &b| self.mtimes[b].cmp(&self.mtimes[a]));
        }
        hits
    }

    /// Searches for notes containing **all** `terms` (AND semantics across title + brief)
    /// using an `aho-corasick` DFA/NFA automaton.
    #[must_use]
    pub fn search_all_terms(&self, terms: &[&str]) -> Vec<usize> {
        let mut lowered: Vec<String> = Vec::with_capacity(terms.len());
        for t in terms {
            let trimmed = t.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lc = fast_lowercase(trimmed);
            if !lowered.contains(&lc) {
                lowered.push(lc);
            }
        }
        if lowered.is_empty() {
            return Vec::new();
        }
        if lowered.len() == 1 {
            let finder = memmem::Finder::new(lowered[0].as_bytes());
            let mut hits = Vec::new();
            for idx in 0..self.ids.len() {
                if self.recycled[idx] {
                    continue;
                }
                if finder.find(self.titles_lower[idx].as_bytes()).is_some()
                    || finder.find(self.briefs_lower[idx].as_bytes()).is_some()
                {
                    hits.push(idx);
                }
            }
            if hits.len() > 1 {
                hits.sort_unstable_by(|&a, &b| self.mtimes[b].cmp(&self.mtimes[a]));
            }
            return hits;
        }
        let Ok(ac) = AhoCorasickBuilder::new().build(&lowered) else {
            return Vec::new();
        };
        let mut hits = Vec::new();
        if lowered.len() <= 64 {
            let full_mask: u64 = if lowered.len() == 64 {
                u64::MAX
            } else {
                (1u64 << lowered.len()) - 1
            };
            for idx in 0..self.ids.len() {
                if self.recycled[idx] {
                    continue;
                }
                let mut mask = 0u64;
                for mat in ac.find_overlapping_iter(&self.titles_lower[idx]) {
                    mask |= 1u64 << mat.pattern().as_usize();
                    if mask == full_mask {
                        break;
                    }
                }
                if mask != full_mask {
                    for mat in ac.find_overlapping_iter(&self.briefs_lower[idx]) {
                        mask |= 1u64 << mat.pattern().as_usize();
                        if mask == full_mask {
                            break;
                        }
                    }
                }
                if mask == full_mask {
                    hits.push(idx);
                }
            }
        } else {
            let mut seen = vec![false; lowered.len()];
            for idx in 0..self.ids.len() {
                if self.recycled[idx] {
                    continue;
                }
                seen.fill(false);
                mark_matches(&ac, &self.titles_lower[idx], &mut seen);
                if !seen.iter().all(|&found| found) {
                    mark_matches(&ac, &self.briefs_lower[idx], &mut seen);
                }
                if seen.iter().all(|&found| found) {
                    hits.push(idx);
                }
            }
        }
        if hits.len() > 1 {
            hits.sort_unstable_by(|&a, &b| self.mtimes[b].cmp(&self.mtimes[a]));
        }
        hits
    }

    /// Computes a deterministic 32-bit digest prefix over all MD5 body hashes in the corpus.
    #[must_use]
    pub fn digest_prefix_u32(&self) -> u32 {
        let mut acc: u32 = 0;
        for h in &self.hashes {
            let word = u32::from_be_bytes([h[0], h[1], h[2], h[3]]);
            acc = acc.wrapping_add(word);
        }
        acc
    }
}

#[inline]
fn fast_lowercase(s: &str) -> String {
    if s.is_ascii() {
        s.to_ascii_lowercase()
    } else {
        s.to_lowercase()
    }
}

fn mark_matches(ac: &AhoCorasick, haystack: &str, seen: &mut [bool]) {
    for mat in ac.find_overlapping_iter(haystack) {
        seen[mat.pattern().as_usize()] = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_term_and_skips_recycled() {
        let mut corpus = NoteSearchCorpus::with_capacity(3);
        let mut scratch = String::new();
        corpus.push_html_record(
            ObjectId::from("n1"),
            "Rust Migration".into(),
            "<div>Safe SIMD search</div>",
            10,
            CorpusFlags::default(),
            &mut scratch,
        );
        corpus.push_html_record(
            ObjectId::from("n2"),
            "Rust Old".into(),
            "<div>SIMD deleted</div>",
            20,
            CorpusFlags {
                encrypted: false,
                recycled: true,
            },
            &mut scratch,
        );
        corpus.push_html_record(
            ObjectId::from("n3"),
            "Rust Sync".into(),
            "<div>QuickConnect</div>",
            30,
            CorpusFlags::default(),
            &mut scratch,
        );
        assert_eq!(corpus.search_all_terms(&["rust", "simd"]), vec![0]);
        assert_eq!(corpus.search_substring("rust"), vec![2, 0]);
        assert_ne!(corpus.digest_prefix_u32(), 0);
    }

    #[test]
    fn search_all_terms_bitmask_short_circuit_and_over_64_fallback() {
        let mut corpus = NoteSearchCorpus::with_capacity(3);
        let mut scratch = String::new();
        let all_70_terms: Vec<String> = (0..70).map(|i| format!("k{i:02}")).collect();
        let title_0 = format!("Alpha Beta {} Gamma", all_70_terms[..50].join(" "));
        let body_0 = format!("<div>{}</div>", all_70_terms[50..].join(" "));
        corpus.push_html_record(
            ObjectId::from("n0"),
            title_0,
            &body_0,
            100,
            CorpusFlags::default(),
            &mut scratch,
        );
        corpus.push_html_record(
            ObjectId::from("n1"),
            "Alpha Beta Gamma".into(),
            "<div>Unicode Übung</div>",
            200,
            CorpusFlags::default(),
            &mut scratch,
        );

        assert_eq!(corpus.search_all_terms(&["ALPHA", "gamma", " "]), vec![1, 0]);
        assert_eq!(corpus.search_all_terms(&["übung", "alpha"]), vec![1]);
        assert!(corpus.search_all_terms(&["   ", ""]).is_empty());

        let term_refs: Vec<&str> = all_70_terms.iter().map(String::as_str).collect();
        assert_eq!(corpus.search_all_terms(&term_refs), vec![0]);
        assert_eq!(corpus.search_all_terms(&term_refs[..64]), vec![0]);
    }
}
