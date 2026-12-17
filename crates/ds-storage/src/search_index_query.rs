//! Query execution over [`NoteSearchIndex`] with full SQLite FTS5 + metadata parity.

use crate::fts5::{self, ParsedKeywordQuery, ParsedTerm};
use crate::migrations::db_err;
use crate::search_index::{IndexedDoc, NoteSearchIndex, TokenIndex, ascii_prefix_bucket};
use ds_types::{DateField, NoteSummary, SearchQuery, StorageError};
use memchr::memmem;
use rusqlite::{Connection, params};
use std::collections::HashSet;
use std::sync::Arc;

enum CandidateSet<'a> {
    Empty,
    Slice(&'a [u32]),
    Sorted(Vec<u32>),
    BitsetSlice(&'a [u64]),
    Bitset(Vec<u64>),
}

impl<'a> CandidateSet<'a> {
    #[inline]
    fn is_empty(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Slice(s) => s.is_empty(),
            Self::Sorted(v) => v.is_empty(),
            Self::BitsetSlice(w) => w.iter().all(|&x| x == 0),
            Self::Bitset(w) => w.iter().all(|&x| x == 0),
        }
    }

    #[inline]
    fn approx_len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Slice(s) => s.len(),
            Self::Sorted(v) => v.len(),
            Self::BitsetSlice(w) => w.len() * 32,
            Self::Bitset(w) => w.len() * 32,
        }
    }

    #[inline]
    fn contains(&self, id: u32) -> bool {
        match self {
            Self::Empty => false,
            Self::Slice(s) => s.binary_search(&id).is_ok(),
            Self::Sorted(v) => v.binary_search(&id).is_ok(),
            Self::BitsetSlice(w) => {
                let idx = (id >> 6) as usize;
                w.get(idx).is_some_and(|&word| (word & (1u64 << (id & 63))) != 0)
            }
            Self::Bitset(w) => {
                let idx = (id >> 6) as usize;
                w.get(idx).is_some_and(|&word| (word & (1u64 << (id & 63))) != 0)
            }
        }
    }
}

fn intersect_sorted_slices(a: &[u32], b: &[u32]) -> Vec<u32> {
    let (small, big) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if small.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(small.len().min(64));
    if big.len() > small.len().saturating_mul(8) {
        let mut lo = 0usize;
        for &target in small {
            let slice = &big[lo..];
            match slice.binary_search(&target) {
                Ok(rel) => {
                    out.push(target);
                    lo += rel + 1;
                }
                Err(rel) => {
                    lo += rel;
                }
            }
            if lo >= big.len() {
                break;
            }
        }
    } else {
        let mut i = 0usize;
        let mut j = 0usize;
        while i < small.len() && j < big.len() {
            let x = small[i];
            let y = big[j];
            if x == y {
                out.push(x);
                i += 1;
                j += 1;
            } else if x < y {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    out
}

fn intersect_two<'a>(a: CandidateSet<'a>, b: CandidateSet<'a>) -> CandidateSet<'a> {
    if a.is_empty() || b.is_empty() {
        return CandidateSet::Empty;
    }
    match (a, b) {
        (CandidateSet::Empty, _) | (_, CandidateSet::Empty) => CandidateSet::Empty,
        (CandidateSet::Slice(sa), CandidateSet::Slice(sb)) => {
            CandidateSet::Sorted(intersect_sorted_slices(sa, sb))
        }
        (CandidateSet::Slice(sa), CandidateSet::Sorted(sb))
        | (CandidateSet::Sorted(sb), CandidateSet::Slice(sa)) => {
            CandidateSet::Sorted(intersect_sorted_slices(sa, &sb))
        }
        (CandidateSet::Sorted(sa), CandidateSet::Sorted(sb)) => {
            CandidateSet::Sorted(intersect_sorted_slices(&sa, &sb))
        }
        (CandidateSet::BitsetSlice(wa), CandidateSet::BitsetSlice(wb)) => {
            let len = wa.len().min(wb.len());
            let mut out = Vec::with_capacity(len);
            for i in 0..len {
                out.push(wa[i] & wb[i]);
            }
            CandidateSet::Bitset(out)
        }
        (CandidateSet::Bitset(mut wa), CandidateSet::BitsetSlice(wb))
        | (CandidateSet::BitsetSlice(wb), CandidateSet::Bitset(mut wa)) => {
            let len = wa.len().min(wb.len());
            wa.truncate(len);
            for i in 0..len {
                wa[i] &= wb[i];
            }
            CandidateSet::Bitset(wa)
        }
        (CandidateSet::Bitset(mut wa), CandidateSet::Bitset(wb)) => {
            let len = wa.len().min(wb.len());
            wa.truncate(len);
            for i in 0..len {
                wa[i] &= wb[i];
            }
            CandidateSet::Bitset(wa)
        }
        (CandidateSet::Slice(s), CandidateSet::BitsetSlice(w))
        | (CandidateSet::BitsetSlice(w), CandidateSet::Slice(s)) => {
            CandidateSet::Sorted(filter_slice_by_bitset(s, w))
        }
        (CandidateSet::Sorted(v), CandidateSet::BitsetSlice(w))
        | (CandidateSet::BitsetSlice(w), CandidateSet::Sorted(v)) => {
            CandidateSet::Sorted(filter_slice_by_bitset(&v, w))
        }
        (CandidateSet::Slice(s), CandidateSet::Bitset(w))
        | (CandidateSet::Bitset(w), CandidateSet::Slice(s)) => {
            CandidateSet::Sorted(filter_slice_by_bitset(s, &w))
        }
        (CandidateSet::Sorted(v), CandidateSet::Bitset(w))
        | (CandidateSet::Bitset(w), CandidateSet::Sorted(v)) => {
            CandidateSet::Sorted(filter_slice_by_bitset(&v, &w))
        }
    }
}

fn filter_slice_by_bitset(ids: &[u32], bits: &[u64]) -> Vec<u32> {
    let mut out = Vec::with_capacity(ids.len().min(64));
    for &id in ids {
        let idx = (id >> 6) as usize;
        if let Some(&w) = bits.get(idx)
            && (w & (1u64 << (id & 63))) != 0
        {
            out.push(id);
        }
    }
    out
}

impl TokenIndex {
    fn eval_word_exact(&self, word: &str) -> CandidateSet<'_> {
        match self.latin_map.get(word) {
            Some(&tid) => CandidateSet::Slice(&self.latin_terms[tid as usize].postings),
            None => CandidateSet::Empty,
        }
    }

    fn eval_word_prefix(&self, prefix: &str, max_docs: usize) -> CandidateSet<'_> {
        if prefix.is_empty() {
            return CandidateSet::Empty;
        }
        if prefix.len() == 1
            && let Some(bucket) = ascii_prefix_bucket(prefix.as_bytes()[0])
        {
            return CandidateSet::BitsetSlice(&self.prefix1_bits[bucket]);
        }
        let start = self
            .sorted_lexicon
            .partition_point(|&tid| self.latin_terms[tid as usize].term.as_ref() < prefix);
        let mut matched: Vec<&[u32]> = Vec::new();
        let mut total_postings = 0usize;
        for &tid in &self.sorted_lexicon[start..] {
            let entry = &self.latin_terms[tid as usize];
            if !entry.term.starts_with(prefix) {
                break;
            }
            if !entry.postings.is_empty() {
                total_postings += entry.postings.len();
                matched.push(&entry.postings);
            }
        }
        match matched.len() {
            0 => CandidateSet::Empty,
            1 => CandidateSet::Slice(matched[0]),
            _ => {
                if matched.len() <= 8 && total_postings <= 512 {
                    let mut merged: Vec<u32> = Vec::with_capacity(total_postings);
                    for s in matched {
                        merged.extend_from_slice(s);
                    }
                    merged.sort_unstable();
                    merged.dedup();
                    CandidateSet::Sorted(merged)
                } else {
                    let num_words = max_docs.div_ceil(64);
                    let mut bits = vec![0u64; num_words];
                    for s in matched {
                        for &id in s {
                            let idx = (id >> 6) as usize;
                            if idx < bits.len() {
                                bits[idx] |= 1u64 << (id & 63);
                            }
                        }
                    }
                    CandidateSet::Bitset(bits)
                }
            }
        }
    }

    fn eval_terms<'a>(&'a self, terms: &[ParsedTerm], max_docs: usize) -> CandidateSet<'a> {
        let mut sets: Vec<CandidateSet<'a>> = Vec::with_capacity(terms.len() * 2);
        for term in terms {
            match term {
                ParsedTerm::CjkUnigram(ch) => {
                    let key = crate::search_index::encode_cjk_unigram(*ch);
                    match self.cjk_postings.get(&key) {
                        Some(p) => sets.push(CandidateSet::Slice(p)),
                        None => return CandidateSet::Empty,
                    }
                }
                ParsedTerm::CjkBigram(c1, c2) => {
                    let key = crate::search_index::encode_cjk_bigram(*c1, *c2);
                    match self.cjk_postings.get(&key) {
                        Some(p) => sets.push(CandidateSet::Slice(p)),
                        None => return CandidateSet::Empty,
                    }
                }
                ParsedTerm::CjkPhrase(chars) => {
                    for pair in chars.windows(2) {
                        let key = crate::search_index::encode_cjk_bigram(pair[0], pair[1]);
                        match self.cjk_postings.get(&key) {
                            Some(p) => sets.push(CandidateSet::Slice(p)),
                            None => return CandidateSet::Empty,
                        }
                    }
                }
                ParsedTerm::WordExact(w) => {
                    if !w.contains('_') {
                        let s = self.eval_word_exact(w);
                        if s.is_empty() {
                            return CandidateSet::Empty;
                        }
                        sets.push(s);
                    } else {
                        let parts: Vec<&str> = w.split('_').filter(|p| !p.is_empty()).collect();
                        if parts.is_empty() {
                            return CandidateSet::Empty;
                        }
                        for part in parts {
                            let s = self.eval_word_exact(part);
                            if s.is_empty() {
                                return CandidateSet::Empty;
                            }
                            sets.push(s);
                        }
                    }
                }
                ParsedTerm::WordPrefix(w) => {
                    if !w.contains('_') {
                        let s = self.eval_word_prefix(w, max_docs);
                        if s.is_empty() {
                            return CandidateSet::Empty;
                        }
                        sets.push(s);
                    } else {
                        let parts: Vec<&str> = w.split('_').filter(|p| !p.is_empty()).collect();
                        if parts.is_empty() {
                            return CandidateSet::Empty;
                        }
                        let ends_with_underscore = w.ends_with('_');
                        for (idx, part) in parts.iter().enumerate() {
                            let s = if idx + 1 == parts.len() && !ends_with_underscore {
                                self.eval_word_prefix(part, max_docs)
                            } else {
                                self.eval_word_exact(part)
                            };
                            if s.is_empty() {
                                return CandidateSet::Empty;
                            }
                            sets.push(s);
                        }
                    }
                }
                ParsedTerm::WordPhrase(words) => {
                    for w in words {
                        for part in w.split('_').filter(|p| !p.is_empty()) {
                            let s = self.eval_word_exact(part);
                            if s.is_empty() {
                                return CandidateSet::Empty;
                            }
                            sets.push(s);
                        }
                    }
                }
            }
        }
        if sets.is_empty() {
            return CandidateSet::Empty;
        }
        sets.sort_by_key(CandidateSet::approx_len);
        let mut iter = sets.into_iter();
        let mut acc = iter.next().expect("non-empty sets");
        for next in iter {
            acc = intersect_two(acc, next);
            if acc.is_empty() {
                return CandidateSet::Empty;
            }
        }
        acc
    }
}

#[derive(Clone, Copy)]
enum ArchiveRule {
    Any,
    Only(bool),
}

enum OwnerFilter<'a> {
    UidOrName(i64, &'a str),
    Name(&'a str),
}

struct MetadataFilter<'a> {
    recycle: bool,
    archive_rule: ArchiveRule,
    notebook_id: Option<&'a ds_types::ObjectId>,
    notebook_ids: &'a [ds_types::ObjectId],
    stack: Option<&'a str>,
    encrypt: Option<bool>,
    owner: Option<OwnerFilter<'a>>,
    title_finder: Option<memmem::Finder<'static>>,
    punct_finder: Option<memmem::Finder<'static>>,
    tags: Vec<&'a str>,
    intersect_tags: bool,
    include_subtags: bool,
    mtime_min: Option<i64>,
    mtime_max: Option<i64>,
    ctime_min: Option<i64>,
    ctime_max: Option<i64>,
}

impl<'a> MetadataFilter<'a> {
    fn from_query(query: &'a SearchQuery, punct_kw: Option<&str>) -> Self {
        let archive_rule = match query.archive_filter {
            Some(flag) => ArchiveRule::Only(flag),
            None if !query.include_archive => ArchiveRule::Only(false),
            None => ArchiveRule::Any,
        };
        let stack = query
            .stack
            .as_deref()
            .filter(|s| !s.trim().is_empty());
        let owner = query
            .owner
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|trimmed| {
                if let Ok(uid) = trimmed.parse::<i64>() {
                    OwnerFilter::UidOrName(uid, trimmed)
                } else {
                    OwnerFilter::Name(trimmed)
                }
            });
        let title_finder = query
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| memmem::Finder::new(s.to_ascii_lowercase().as_bytes()).into_owned());
        let punct_finder = punct_kw
            .map(|s| memmem::Finder::new(s.to_ascii_lowercase().as_bytes()).into_owned());
        let tags: Vec<&'a str> = query
            .tags
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();

        let date_field = query.date_field.unwrap_or(DateField::Mtime);
        let mtime_min = match (date_field, query.date_from, query.mtime_from) {
            (DateField::Mtime, Some(a), Some(b)) => Some(a.max(b)),
            (DateField::Mtime, Some(a), None) => Some(a),
            (_, _, b) => b,
        };
        let mtime_max = match (date_field, query.date_to, query.mtime_to) {
            (DateField::Mtime, Some(a), Some(b)) => Some(a.min(b)),
            (DateField::Mtime, Some(a), None) => Some(a),
            (_, _, b) => b,
        };
        let ctime_min = match (date_field, query.date_from, query.ctime_from) {
            (DateField::Ctime, Some(a), Some(b)) => Some(a.max(b)),
            (DateField::Ctime, Some(a), None) => Some(a),
            (_, _, b) => b,
        };
        let ctime_max = match (date_field, query.date_to, query.ctime_to) {
            (DateField::Ctime, Some(a), Some(b)) => Some(a.min(b)),
            (DateField::Ctime, Some(a), None) => Some(a),
            (_, _, b) => b,
        };

        Self {
            recycle: query.recycle.unwrap_or(false),
            archive_rule,
            notebook_id: query.notebook_id.as_ref(),
            notebook_ids: &query.notebook_ids,
            stack,
            encrypt: query.encrypt,
            owner,
            title_finder,
            punct_finder,
            tags,
            intersect_tags: query.intersect_tags,
            include_subtags: query.include_subtags,
            mtime_min,
            mtime_max,
            ctime_min,
            ctime_max,
        }
    }

    #[inline]
    fn matches(&self, idx: &NoteSearchIndex, doc: &IndexedDoc) -> bool {
        let s = &doc.summary;
        if s.recycle != self.recycle {
            return false;
        }
        match self.archive_rule {
            ArchiveRule::Only(flag) if s.archive != flag => return false,
            _ => {}
        }
        if let Some(nb_id) = self.notebook_id
            && &s.parent_id != nb_id
        {
            return false;
        }
        if !self.notebook_ids.is_empty() && !self.notebook_ids.contains(&s.parent_id) {
            return false;
        }
        if let Some(stack) = self.stack {
            let Some(nb_idx) = doc.parent_nb_idx else {
                return false;
            };
            if idx.nb_stacks[nb_idx as usize].as_deref() != Some(stack) {
                return false;
            }
        }
        if let Some(enc) = self.encrypt
            && s.encrypt != enc
        {
            return false;
        }
        if let Some(min_m) = self.mtime_min
            && s.mtime < min_m
        {
            return false;
        }
        if let Some(max_m) = self.mtime_max
            && s.mtime > max_m
        {
            return false;
        }
        if let Some(min_c) = self.ctime_min
            && s.ctime < min_c
        {
            return false;
        }
        if let Some(max_c) = self.ctime_max
            && s.ctime > max_c
        {
            return false;
        }
        match self.owner {
            Some(OwnerFilter::UidOrName(uid, name))
                if doc.owner_uid != uid
                    && idx.owner_names[doc.owner_name_idx as usize].as_ref() != name =>
            {
                return false;
            }
            Some(OwnerFilter::Name(name))
                if idx.owner_names[doc.owner_name_idx as usize].as_ref() != name =>
            {
                return false;
            }
            Some(OwnerFilter::UidOrName(_, _) | OwnerFilter::Name(_)) | None => {}
        }
        if let Some(ref finder) = self.title_finder
            && finder.find(doc.title_ascii_lower.as_bytes()).is_none()
        {
            return false;
        }
        if let Some(ref finder) = self.punct_finder
            && finder.find(doc.title_ascii_lower.as_bytes()).is_none()
            && finder.find(doc.brief_ascii_lower.as_bytes()).is_none()
        {
            return false;
        }
        if !self.tags.is_empty() {
            if doc.tag_ids.is_empty() {
                return false;
            }
            if self.intersect_tags {
                for &wanted in &self.tags {
                    if !doc_has_tag(idx, doc, wanted, self.include_subtags) {
                        return false;
                    }
                }
            } else {
                let any = self
                    .tags
                    .iter()
                    .any(|&wanted| doc_has_tag(idx, doc, wanted, self.include_subtags));
                if !any {
                    return false;
                }
            }
        }
        true
    }
}

#[inline]
fn tag_matches(tag_title: &str, wanted: &str, include_subtags: bool) -> bool {
    if tag_title == wanted {
        return true;
    }
    if include_subtags && tag_title.len() > wanted.len() {
        let b = tag_title.as_bytes();
        return b[wanted.len()] == b'/' && b[..wanted.len()].eq_ignore_ascii_case(wanted.as_bytes());
    }
    false
}

#[inline]
fn doc_has_tag(idx: &NoteSearchIndex, doc: &IndexedDoc, wanted: &str, include_subtags: bool) -> bool {
    doc.tag_ids.iter().any(|&tid| {
        tag_matches(idx.tag_titles[tid as usize].as_ref(), wanted, include_subtags)
    })
}

fn query_has_word_terms(parsed: &ParsedKeywordQuery) -> bool {
    parsed.terms.iter().any(|t| {
        matches!(
            t,
            ParsedTerm::WordPrefix(_) | ParsedTerm::WordExact(_) | ParsedTerm::WordPhrase(_)
        )
    })
}

fn query_is_pure_cjk_phrases(parsed: &ParsedKeywordQuery) -> bool {
    parsed.terms.iter().all(|t| {
        matches!(
            t,
            ParsedTerm::CjkUnigram(_) | ParsedTerm::CjkBigram(_, _) | ParsedTerm::CjkPhrase(_)
        )
    })
}

fn doc_confirms_cjk_phrases_in_summary(doc: &IndexedDoc, terms: &[ParsedTerm]) -> bool {
    let mut has_phrase = false;
    for term in terms {
        if let ParsedTerm::CjkPhrase(chars) = term {
            has_phrase = true;
            let phrase: String = chars.iter().collect();
            let finder = memmem::Finder::new(phrase.as_bytes());
            let in_title = finder.find(doc.summary.title.as_bytes()).is_some();
            let in_loc = doc
                .location_opt
                .as_deref()
                .is_some_and(|l| finder.find(l.as_bytes()).is_some());
            let in_tags = doc
                .summary
                .tags
                .iter()
                .any(|t| finder.find(t.as_bytes()).is_some());
            if !in_title && !in_loc && !in_tags {
                return false;
            }
        }
    }
    has_phrase
}

fn verify_fts_candidates(
    conn: &Connection,
    sql: &str,
    fts_expr: &str,
    candidates: &[(u32, i64)],
) -> Result<Vec<u32>, StorageError> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare_cached(sql).map_err(db_err)?;
    let mut rows = stmt.query(params![fts_expr]).map_err(db_err)?;
    let mut verified = Vec::with_capacity(candidates.len().min(64));
    if candidates.len() <= 16 {
        while let Some(r) = rows.next().map_err(db_err)? {
            let row_id: i64 = r.get(0).map_err(db_err)?;
            for &(doc_id, cand_row_id) in candidates {
                if cand_row_id == row_id {
                    verified.push(doc_id);
                }
            }
        }
    } else {
        let mut matched_rowids = HashSet::new();
        while let Some(r) = rows.next().map_err(db_err)? {
            matched_rowids.insert(r.get::<_, i64>(0).map_err(db_err)?);
        }
        for &(doc_id, cand_row_id) in candidates {
            if matched_rowids.contains(&cand_row_id) {
                verified.push(doc_id);
            }
        }
    }
    Ok(verified)
}

impl NoteSearchIndex {
    pub(crate) fn search_summaries_shared(
        &self,
        conn: &Connection,
        query: &SearchQuery,
        search_att: bool,
    ) -> Result<Vec<Arc<NoteSummary>>, StorageError> {
        let doc_ids = self.search_doc_ids(conn, query, search_att)?;
        Ok(doc_ids
            .into_iter()
            .filter_map(|id| self.docs[id as usize].as_ref().map(|d| Arc::clone(&d.summary)))
            .collect())
    }

    pub(crate) fn search_summaries(
        &self,
        conn: &Connection,
        query: &SearchQuery,
        search_att: bool,
    ) -> Result<Vec<NoteSummary>, StorageError> {
        let doc_ids = self.search_doc_ids(conn, query, search_att)?;
        Ok(doc_ids
            .into_iter()
            .filter_map(|id| self.docs[id as usize].as_ref().map(|d| (*d.summary).clone()))
            .collect())
    }

    fn search_doc_ids(
        &self,
        conn: &Connection,
        query: &SearchQuery,
        search_att: bool,
    ) -> Result<Vec<u32>, StorageError> {
        let trimmed_kw = query.keyword.trim();
        let parsed_opt = if trimmed_kw.is_empty() {
            None
        } else {
            fts5::parse_search_query(&query.keyword)
        };
        let punct_kw = if !trimmed_kw.is_empty() && parsed_opt.is_none() {
            Some(trimmed_kw)
        } else {
            None
        };

        let meta = MetadataFilter::from_query(query, punct_kw);

        // Quick impossible-filter short circuits
        if let Some(nb_id) = meta.notebook_id
            && !self.nb_postings.is_empty()
            && self.nb_map.contains_key(nb_id)
            && self.nb_postings[self.nb_map[nb_id] as usize].is_empty()
        {
            return Ok(Vec::new());
        }
        if let Some(stack) = meta.stack
            && !self.stack_to_nbs.contains_key(stack)
        {
            return Ok(Vec::new());
        }

        let Some(parsed) = parsed_opt else {
            return Ok(self.search_metadata_only(&meta));
        };

        if parsed.has_non_ascii_word {
            return self.search_via_sqlite_fts_rowids(conn, &parsed.fts5_expr, &meta, search_att);
        }

        // Fast pure-memory inverted index path
        let notes_cand = self.notes_idx.eval_terms(&parsed.terms, self.docs.len());
        let has_word = query_has_word_terms(&parsed);

        let mut unconfirmed_notes: Vec<(u32, i64)> = Vec::new();
        let mut confirmed_docs: Vec<u32> = Vec::new();

        let pure_cjk_phrase = parsed.needs_phrase_verify && query_is_pure_cjk_phrases(&parsed);

        let mut process_note_doc = |doc_id: u32| {
            let Some(doc) = self.docs[doc_id as usize].as_ref() else {
                return;
            };
            if !meta.matches(self, doc) {
                return;
            }
            if parsed.needs_phrase_verify {
                if pure_cjk_phrase && doc_confirms_cjk_phrases_in_summary(doc, &parsed.terms) {
                    confirmed_docs.push(doc_id);
                } else {
                    unconfirmed_notes.push((doc_id, doc.row_id));
                }
            } else {
                confirmed_docs.push(doc_id);
            }
        };

        match &notes_cand {
            CandidateSet::Empty => {}
            CandidateSet::Slice(s) => {
                for &doc_id in *s {
                    process_note_doc(doc_id);
                }
            }
            CandidateSet::Sorted(v) => {
                for &doc_id in v {
                    process_note_doc(doc_id);
                }
            }
            CandidateSet::BitsetSlice(words) => {
                self.for_each_bitset_id(words, &mut process_note_doc);
            }
            CandidateSet::Bitset(words) => {
                self.for_each_bitset_id(words, &mut process_note_doc);
            }
        }

        // Check any exotic-character docs that might match via Unicode diacritic folding
        if has_word && !self.notes_idx.exotic_docs.is_empty() {
            for &doc_id in &self.notes_idx.exotic_docs {
                if notes_cand.contains(doc_id) {
                    continue;
                }
                if let Some(doc) = self.docs[doc_id as usize].as_ref()
                    && meta.matches(self, doc)
                {
                    unconfirmed_notes.push((doc_id, doc.row_id));
                }
            }
        }

        if !unconfirmed_notes.is_empty() {
            let verified = verify_fts_candidates(
                conn,
                "SELECT rowid FROM notes_fts WHERE notes_fts MATCH ?1",
                &parsed.fts5_expr,
                &unconfirmed_notes,
            )?;
            confirmed_docs.extend(verified);
        }

        // Attachment FTS path when enabled and non-empty
        if search_att && self.has_files_fts_entries() {
            let files_cand = self
                .files_idx
                .eval_terms(&parsed.terms, self.files_entries.len());
            let has_exotic_files = has_word && !self.files_idx.exotic_docs.is_empty();
            if !files_cand.is_empty() || has_exotic_files {
                let confirmed_set: Option<HashSet<u32>> = if confirmed_docs.len() > 8 {
                    Some(confirmed_docs.iter().copied().collect())
                } else {
                    None
                };
                let is_confirmed = |doc_id: u32| -> bool {
                    match confirmed_set.as_ref() {
                        Some(set) => set.contains(&doc_id),
                        None => confirmed_docs.contains(&doc_id),
                    }
                };
                let mut unconfirmed_files: Vec<(u32, i64)> = Vec::new();
                let mut extra_file_docs: Vec<u32> = Vec::new();

                let mut process_file_slot = |slot: u32| {
                    let Some(entry) = self.files_entries[slot as usize].as_ref() else {
                        return;
                    };
                    let Some(&doc_id) = self.obj_id_to_doc.get(&entry.parent_note_id) else {
                        return;
                    };
                    if is_confirmed(doc_id) {
                        return;
                    }
                    let Some(doc) = self.docs[doc_id as usize].as_ref() else {
                        return;
                    };
                    if doc.summary.encrypt || !meta.matches(self, doc) {
                        return;
                    }
                    if parsed.needs_phrase_verify {
                        unconfirmed_files.push((doc_id, entry.row_id));
                    } else {
                        extra_file_docs.push(doc_id);
                    }
                };

                match &files_cand {
                    CandidateSet::Empty => {}
                    CandidateSet::Slice(s) => {
                        for &slot in *s {
                            process_file_slot(slot);
                        }
                    }
                    CandidateSet::Sorted(v) => {
                        for &slot in v {
                            process_file_slot(slot);
                        }
                    }
                    CandidateSet::BitsetSlice(words) => {
                        for_each_set_bit(words, &mut process_file_slot);
                    }
                    CandidateSet::Bitset(words) => {
                        for_each_set_bit(words, &mut process_file_slot);
                    }
                }

                if has_exotic_files {
                    for &slot in &self.files_idx.exotic_docs {
                        if files_cand.contains(slot) {
                            continue;
                        }
                        if let Some(entry) = self.files_entries[slot as usize].as_ref()
                            && let Some(&doc_id) = self.obj_id_to_doc.get(&entry.parent_note_id)
                            && !is_confirmed(doc_id)
                            && let Some(doc) = self.docs[doc_id as usize].as_ref()
                            && !doc.summary.encrypt
                            && meta.matches(self, doc)
                        {
                            unconfirmed_files.push((doc_id, entry.row_id));
                        }
                    }
                }

                if !unconfirmed_files.is_empty() {
                    let verified = verify_fts_candidates(
                        conn,
                        "SELECT rowid FROM files_fts WHERE files_fts MATCH ?1",
                        &parsed.fts5_expr,
                        &unconfirmed_files,
                    )?;
                    extra_file_docs.extend(verified);
                }
                confirmed_docs.extend(extra_file_docs);
            }
        }

        if confirmed_docs.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self.sort_dedup_doc_ids(confirmed_docs))
    }

    fn for_each_bitset_id(&self, words: &[u64], mut f: impl FnMut(u32)) {
        let max_len = self.docs.len();
        for (word_idx, &word) in words.iter().enumerate() {
            let mut w = word;
            let base = word_idx << 6;
            while w != 0 {
                let tz = w.trailing_zeros() as usize;
                let doc_id = base + tz;
                if doc_id < max_len {
                    f(doc_id as u32);
                }
                w &= w - 1;
            }
        }
    }

    fn sort_dedup_doc_ids(&self, doc_ids: Vec<u32>) -> Vec<u32> {
        if doc_ids.len() > 1 {
            let mut keyed: Vec<(std::cmp::Reverse<i64>, std::cmp::Reverse<i64>, u32)> = doc_ids
                .into_iter()
                .filter_map(|id| {
                    self.docs[id as usize].as_ref().map(|d| {
                        (
                            std::cmp::Reverse(d.summary.mtime),
                            std::cmp::Reverse(d.row_id),
                            id,
                        )
                    })
                })
                .collect();
            keyed.sort_unstable();
            keyed.dedup_by_key(|entry| entry.2);
            return keyed.into_iter().map(|entry| entry.2).collect();
        }
        doc_ids
    }

    fn search_metadata_only(&self, meta: &MetadataFilter<'_>) -> Vec<u32> {
        let order = if meta.recycle {
            &self.trash_order
        } else {
            &self.active_order
        };

        // Pick a smaller posting list if notebook_id or exact single tag narrows the scan significantly
        if let Some(nb_id) = meta.notebook_id {
            let Some(&nb_idx) = self.nb_map.get(nb_id) else {
                return Vec::new();
            };
            let nb_list = &self.nb_postings[nb_idx as usize];
            if nb_list.len() * 2 < order.len() {
                let mut matched = Vec::with_capacity(nb_list.len().min(64));
                for &doc_id in nb_list {
                    if let Some(doc) = self.docs[doc_id as usize].as_ref()
                        && meta.matches(self, doc)
                    {
                        matched.push(doc_id);
                    }
                }
                return self.sort_dedup_doc_ids(matched);
            }
        }

        if !meta.tags.is_empty() && !meta.include_subtags {
            if meta.intersect_tags {
                let mut smallest: Option<&[u32]> = None;
                for &tag_title in &meta.tags {
                    let Some(&tid) = self.tag_map.get(tag_title) else {
                        return Vec::new();
                    };
                    let list = &self.tag_postings[tid as usize];
                    if list.is_empty() {
                        return Vec::new();
                    }
                    if smallest.is_none_or(|s| list.len() < s.len()) {
                        smallest = Some(list.as_slice());
                    }
                }
                if let Some(tag_list) = smallest
                    && tag_list.len() * 2 < order.len()
                {
                    let mut matched = Vec::with_capacity(tag_list.len().min(64));
                    for &doc_id in tag_list {
                        if let Some(doc) = self.docs[doc_id as usize].as_ref()
                            && meta.matches(self, doc)
                        {
                            matched.push(doc_id);
                        }
                    }
                    return self.sort_dedup_doc_ids(matched);
                }
            } else if meta.tags.len() == 1 {
                let Some(&tid) = self.tag_map.get(meta.tags[0]) else {
                    return Vec::new();
                };
                let tag_list = &self.tag_postings[tid as usize];
                if tag_list.len() * 2 < order.len() {
                    let mut matched = Vec::with_capacity(tag_list.len().min(64));
                    for &doc_id in tag_list {
                        if let Some(doc) = self.docs[doc_id as usize].as_ref()
                            && meta.matches(self, doc)
                        {
                            matched.push(doc_id);
                        }
                    }
                    return self.sort_dedup_doc_ids(matched);
                }
            }
        }

        // Order list is already sorted by (mtime DESC, row_id DESC)
        let mut out = Vec::new();
        for &doc_id in order {
            if let Some(doc) = self.docs[doc_id as usize].as_ref()
                && meta.matches(self, doc)
            {
                out.push(doc_id);
            }
        }
        out
    }

    fn search_via_sqlite_fts_rowids(
        &self,
        conn: &Connection,
        fts_expr: &str,
        meta: &MetadataFilter<'_>,
        search_att: bool,
    ) -> Result<Vec<u32>, StorageError> {
        let mut doc_ids = Vec::new();
        {
            let mut stmt = conn
                .prepare_cached("SELECT rowid FROM notes_fts WHERE notes_fts MATCH ?1")
                .map_err(db_err)?;
            let mut rows = stmt.query(params![fts_expr]).map_err(db_err)?;
            while let Some(r) = rows.next().map_err(db_err)? {
                let row_id: i64 = r.get(0).map_err(db_err)?;
                if let Some(&doc_id) = self.row_id_to_doc.get(&row_id)
                    && let Some(doc) = self.docs[doc_id as usize].as_ref()
                    && meta.matches(self, doc)
                {
                    doc_ids.push(doc_id);
                }
            }
        }
        if search_att && self.has_files_fts_entries() {
            let mut stmt = conn
                .prepare_cached("SELECT parent_id FROM files_fts WHERE files_fts MATCH ?1")
                .map_err(db_err)?;
            let mut rows = stmt.query(params![fts_expr]).map_err(db_err)?;
            while let Some(r) = rows.next().map_err(db_err)? {
                let pid: String = r.get(0).map_err(db_err)?;
                let pid_oid = ds_types::ObjectId::from(pid);
                if let Some(&doc_id) = self.obj_id_to_doc.get(&pid_oid)
                    && let Some(doc) = self.docs[doc_id as usize].as_ref()
                    && !doc.summary.encrypt
                    && meta.matches(self, doc)
                {
                    doc_ids.push(doc_id);
                }
            }
        }
        Ok(self.sort_dedup_doc_ids(doc_ids))
    }
}

fn for_each_set_bit(words: &[u64], mut f: impl FnMut(u32)) {
    for (word_idx, &word) in words.iter().enumerate() {
        let mut w = word;
        let base = word_idx << 6;
        while w != 0 {
            let tz = w.trailing_zeros() as usize;
            f((base + tz) as u32);
            w &= w - 1;
        }
    }
}
