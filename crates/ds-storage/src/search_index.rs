//! Compact in-memory inverted + columnar index mirroring SQLite `note`, `notes_fts`, and `files_fts`.

use crate::fts5::is_cjk_char;
use crate::migrations::db_err;
use ds_types::{Note, NoteSummary, Notebook, ObjectId, StorageError};
use rusqlite::Connection;
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) struct LatinTermEntry {
    pub(crate) term: Box<str>,
    pub(crate) postings: Vec<u32>,
}

#[derive(Debug)]
pub(crate) struct TokenIndex {
    pub(crate) cjk_postings: HashMap<u64, Vec<u32>>,
    pub(crate) latin_terms: Vec<LatinTermEntry>,
    pub(crate) latin_map: HashMap<Box<str>, u32>,
    pub(crate) sorted_lexicon: Vec<u32>,
    pub(crate) prefix1_bits: [Vec<u64>; 36],
    pub(crate) exotic_docs: Vec<u32>,
}

impl Default for TokenIndex {
    fn default() -> Self {
        Self {
            cjk_postings: HashMap::new(),
            latin_terms: Vec::new(),
            latin_map: HashMap::new(),
            sorted_lexicon: Vec::new(),
            prefix1_bits: std::array::from_fn(|_| Vec::new()),
            exotic_docs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct IndexedDoc {
    pub(crate) row_id: i64,
    pub(crate) summary: Arc<NoteSummary>,
    pub(crate) parent_nb_idx: Option<u32>,
    pub(crate) owner_uid: i64,
    pub(crate) owner_name_idx: u32,
    pub(crate) title_ascii_lower: Box<str>,
    pub(crate) brief_ascii_lower: Box<str>,
    pub(crate) location_opt: Option<Box<str>>,
    pub(crate) tag_ids: SmallVec<[u32; 4]>,
    pub(crate) cjk_terms: Box<[u64]>,
    pub(crate) latin_terms: Box<[u32]>,
    pub(crate) has_exotic_chars: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct IndexedFileEntry {
    pub(crate) row_id: i64,
    pub(crate) file_id: ObjectId,
    pub(crate) parent_note_id: ObjectId,
    pub(crate) cjk_terms: Box<[u64]>,
    pub(crate) latin_terms: Box<[u32]>,
    pub(crate) has_exotic_chars: bool,
}

/// In-memory inverted + columnar search index synced with SQLite `PRAGMA data_version`.
#[derive(Debug, Default)]
pub(crate) struct NoteSearchIndex {
    pub(crate) synced_data_version: i64,
    pub(crate) docs: Vec<Option<IndexedDoc>>,
    pub(crate) free_slots: Vec<u32>,
    pub(crate) row_id_to_doc: HashMap<i64, u32>,
    pub(crate) obj_id_to_doc: HashMap<ObjectId, u32>,
    pub(crate) active_order: Vec<u32>,
    pub(crate) trash_order: Vec<u32>,

    pub(crate) nb_map: HashMap<ObjectId, u32>,
    pub(crate) nb_stacks: Vec<Option<Box<str>>>,
    pub(crate) stack_to_nbs: HashMap<Box<str>, SmallVec<[u32; 8]>>,
    pub(crate) nb_postings: Vec<Vec<u32>>,

    pub(crate) owner_map: HashMap<Box<str>, u32>,
    pub(crate) owner_names: Vec<Box<str>>,

    pub(crate) tag_map: HashMap<Box<str>, u32>,
    pub(crate) tag_titles: Vec<Box<str>>,
    pub(crate) tag_postings: Vec<Vec<u32>>,

    pub(crate) notes_idx: TokenIndex,

    pub(crate) files_entries: Vec<Option<IndexedFileEntry>>,
    pub(crate) file_id_to_slot: HashMap<ObjectId, u32>,
    pub(crate) file_free_slots: Vec<u32>,
    pub(crate) files_idx: TokenIndex,
}

#[inline]
pub(crate) fn encode_cjk_unigram(ch: char) -> u64 {
    u64::from(ch as u32)
}

#[inline]
pub(crate) fn encode_cjk_bigram(c1: char, c2: char) -> u64 {
    (u64::from(c1 as u32) << 32) | u64::from(c2 as u32)
}

#[inline]
pub(crate) fn ascii_prefix_bucket(b: u8) -> Option<usize> {
    match b {
        b'a'..=b'z' => Some((b - b'a') as usize),
        b'0'..=b'9' => Some(26 + (b - b'0') as usize),
        _ => None,
    }
}

#[inline]
pub(crate) fn to_ascii_lower_box(s: &str) -> Box<str> {
    if s.bytes().all(|b| !b.is_ascii_uppercase()) {
        s.into()
    } else {
        s.to_ascii_lowercase().into_boxed_str()
    }
}

fn sorted_insert_unique(vec: &mut Vec<u32>, val: u32) {
    if vec.last().is_none_or(|&last| last < val) {
        vec.push(val);
        return;
    }
    if let Err(pos) = vec.binary_search(&val) {
        vec.insert(pos, val);
    }
}

fn sorted_remove(vec: &mut Vec<u32>, val: u32) {
    if let Ok(pos) = vec.binary_search(&val) {
        vec.remove(pos);
    }
}

fn set_bit(words: &mut Vec<u64>, doc_id: u32) {
    let idx = (doc_id >> 6) as usize;
    if idx >= words.len() {
        words.resize(idx + 1, 0);
    }
    words[idx] |= 1u64 << (doc_id & 63);
}

#[inline]
fn clear_bit(words: &mut [u64], doc_id: u32) {
    let idx = (doc_id >> 6) as usize;
    if let Some(w) = words.get_mut(idx) {
        *w &= !(1u64 << (doc_id & 63));
    }
}

struct TokenScratch {
    cjk: Vec<u64>,
    latin: Vec<u32>,
    word_buf: String,
    cjk_run: Vec<char>,
    has_exotic: bool,
}

impl TokenScratch {
    fn new() -> Self {
        Self {
            cjk: Vec::with_capacity(64),
            latin: Vec::with_capacity(64),
            word_buf: String::with_capacity(32),
            cjk_run: Vec::with_capacity(8),
            has_exotic: false,
        }
    }

    fn reset(&mut self) {
        self.cjk.clear();
        self.latin.clear();
        self.word_buf.clear();
        self.cjk_run.clear();
        self.has_exotic = false;
    }
}

impl TokenIndex {
    #[inline]
    fn intern_latin_id(&mut self, tok: &str, insert_lexicon: bool) -> u32 {
        if let Some(&id) = self.latin_map.get(tok) {
            return id;
        }
        let id = u32::try_from(self.latin_terms.len()).expect("latin term overflow");
        let boxed: Box<str> = tok.into();
        self.latin_terms.push(LatinTermEntry {
            term: boxed.clone(),
            postings: Vec::new(),
        });
        self.latin_map.insert(boxed, id);
        if insert_lexicon {
            let pos = self
                .sorted_lexicon
                .partition_point(|&tid| self.latin_terms[tid as usize].term.as_ref() < tok);
            self.sorted_lexicon.insert(pos, id);
        }
        id
    }

    fn collect_tokens(&mut self, fields: [&str; 4], scratch: &mut TokenScratch, incremental: bool) {
        scratch.reset();
        for field in fields {
            if field.is_empty() {
                continue;
            }
            for ws_tok in field.split_ascii_whitespace() {
                let bytes = ws_tok.as_bytes();
                if bytes.is_empty() {
                    continue;
                }
                // Fast-path 1: pure lowercase ASCII alphanumeric token (no '_' or upper or punct)
                if bytes
                    .iter()
                    .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit())
                {
                    let tid = self.intern_latin_id(ws_tok, incremental);
                    scratch.latin.push(tid);
                    continue;
                }
                // Fast-path 2: single non-ASCII CJK character or 2-char CJK bigram
                if !ws_tok.is_ascii() {
                    let mut chars = ws_tok.chars();
                    if let Some(c1) = chars.next()
                        && is_cjk_char(c1)
                    {
                        match chars.next() {
                            None => {
                                scratch.cjk.push(encode_cjk_unigram(c1));
                                continue;
                            }
                            Some(c2) if is_cjk_char(c2) && chars.next().is_none() => {
                                scratch.cjk.push(encode_cjk_bigram(c1, c2));
                                continue;
                            }
                            _ => {}
                        }
                    }
                }
                // General fallback: mirrors SQLite unicode61 boundaries (splits on '_' and punct)
                scratch.word_buf.clear();
                scratch.cjk_run.clear();
                for ch in ws_tok.chars() {
                    if ch.is_ascii() {
                        if !scratch.cjk_run.is_empty() {
                            Self::flush_cjk_run(&mut scratch.cjk_run, &mut scratch.cjk);
                        }
                        if ch.is_ascii_alphanumeric() {
                            scratch.word_buf.push(ch.to_ascii_lowercase());
                        } else if !scratch.word_buf.is_empty() {
                            let tid = self.intern_latin_id(&scratch.word_buf, incremental);
                            scratch.latin.push(tid);
                            scratch.word_buf.clear();
                        }
                    } else if is_cjk_char(ch) {
                        if !scratch.word_buf.is_empty() {
                            let tid = self.intern_latin_id(&scratch.word_buf, incremental);
                            scratch.latin.push(tid);
                            scratch.word_buf.clear();
                        }
                        scratch.cjk_run.push(ch);
                    } else if ch.is_alphanumeric() {
                        scratch.has_exotic = true;
                        if !scratch.cjk_run.is_empty() {
                            Self::flush_cjk_run(&mut scratch.cjk_run, &mut scratch.cjk);
                        }
                        if !scratch.word_buf.is_empty() {
                            let tid = self.intern_latin_id(&scratch.word_buf, incremental);
                            scratch.latin.push(tid);
                            scratch.word_buf.clear();
                        }
                    } else {
                        if !scratch.cjk_run.is_empty() {
                            Self::flush_cjk_run(&mut scratch.cjk_run, &mut scratch.cjk);
                        }
                        if !scratch.word_buf.is_empty() {
                            let tid = self.intern_latin_id(&scratch.word_buf, incremental);
                            scratch.latin.push(tid);
                            scratch.word_buf.clear();
                        }
                    }
                }
                if !scratch.cjk_run.is_empty() {
                    Self::flush_cjk_run(&mut scratch.cjk_run, &mut scratch.cjk);
                }
                if !scratch.word_buf.is_empty() {
                    let tid = self.intern_latin_id(&scratch.word_buf, incremental);
                    scratch.latin.push(tid);
                    scratch.word_buf.clear();
                }
            }
        }
        scratch.cjk.sort_unstable();
        scratch.cjk.dedup();
        scratch.latin.sort_unstable();
        scratch.latin.dedup();
    }

    fn flush_cjk_run(run: &mut Vec<char>, out: &mut Vec<u64>) {
        if run.len() == 1 {
            out.push(encode_cjk_unigram(run[0]));
        } else if run.len() == 2 {
            out.push(encode_cjk_bigram(run[0], run[1]));
        } else {
            for &c in run.iter() {
                out.push(encode_cjk_unigram(c));
            }
            for pair in run.windows(2) {
                out.push(encode_cjk_bigram(pair[0], pair[1]));
            }
        }
        run.clear();
    }

    fn attach_doc_bulk(
        &mut self,
        doc_id: u32,
        cjk_terms: &[u64],
        latin_terms: &[u32],
        has_exotic: bool,
    ) {
        for &key in cjk_terms {
            self.cjk_postings.entry(key).or_default().push(doc_id);
        }
        for &tid in latin_terms {
            self.latin_terms[tid as usize].postings.push(doc_id);
        }
        if has_exotic {
            self.exotic_docs.push(doc_id);
        }
    }

    fn finalize_bulk(&mut self, max_docs: usize) {
        for postings in self.cjk_postings.values_mut() {
            postings.sort_unstable();
        }
        let num_words = max_docs.div_ceil(64);
        for bits in &mut self.prefix1_bits {
            bits.clear();
            bits.resize(num_words, 0);
        }
        self.sorted_lexicon = (0..u32::try_from(self.latin_terms.len()).unwrap_or(0)).collect();
        let terms_ref = &mut self.latin_terms;
        for entry in terms_ref.iter_mut() {
            entry.postings.sort_unstable();
            if let Some(&first_byte) = entry.term.as_bytes().first()
                && let Some(bucket) = ascii_prefix_bucket(first_byte)
            {
                let words = &mut self.prefix1_bits[bucket];
                for &doc_id in &entry.postings {
                    set_bit(words, doc_id);
                }
            }
        }
        self.sorted_lexicon.sort_unstable_by(|&a, &b| {
            self.latin_terms[a as usize]
                .term
                .cmp(&self.latin_terms[b as usize].term)
        });
        self.exotic_docs.sort_unstable();
    }

    fn attach_doc_incremental(
        &mut self,
        doc_id: u32,
        cjk_terms: &[u64],
        latin_terms: &[u32],
        has_exotic: bool,
    ) {
        for &key in cjk_terms {
            let list = self.cjk_postings.entry(key).or_default();
            sorted_insert_unique(list, doc_id);
        }
        for &tid in latin_terms {
            let entry = &mut self.latin_terms[tid as usize];
            sorted_insert_unique(&mut entry.postings, doc_id);
            if let Some(&first_byte) = entry.term.as_bytes().first()
                && let Some(bucket) = ascii_prefix_bucket(first_byte)
            {
                set_bit(&mut self.prefix1_bits[bucket], doc_id);
            }
        }
        if has_exotic {
            sorted_insert_unique(&mut self.exotic_docs, doc_id);
        }
    }

    fn detach_doc_incremental(
        &mut self,
        doc_id: u32,
        cjk_terms: &[u64],
        latin_terms: &[u32],
        has_exotic: bool,
    ) {
        for &key in cjk_terms {
            if let Some(list) = self.cjk_postings.get_mut(&key) {
                sorted_remove(list, doc_id);
            }
        }
        for &tid in latin_terms {
            if let Some(entry) = self.latin_terms.get_mut(tid as usize) {
                sorted_remove(&mut entry.postings, doc_id);
            }
        }
        if !latin_terms.is_empty() {
            for bits in &mut self.prefix1_bits {
                clear_bit(bits, doc_id);
            }
        }
        if has_exotic {
            sorted_remove(&mut self.exotic_docs, doc_id);
        }
    }
}

impl NoteSearchIndex {
    /// Builds the complete in-memory inverted + columnar index from SQLite in one pass.
    pub(crate) fn build_from_conn(
        conn: &Connection,
        data_version: i64,
    ) -> Result<Self, StorageError> {
        let mut idx = Self {
            synced_data_version: data_version,
            ..Self::default()
        };

        // 1. Load notebooks -> nb_map, nb_stacks, stack_to_nbs
        {
            let mut stmt = conn
                .prepare_cached("SELECT object_id, stack FROM notebook")
                .map_err(db_err)?;
            let mut rows = stmt.query([]).map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let nb_id: String = row.get(0).map_err(db_err)?;
                let stack: Option<String> = row.get(1).map_err(db_err)?;
                idx.intern_notebook(ObjectId::from(nb_id), stack);
            }
        }

        // 2. Load attachment counts grouped by parent_id
        let mut att_counts: HashMap<String, usize> = HashMap::new();
        {
            let mut stmt = conn
                .prepare_cached("SELECT parent_id, COUNT(*) FROM file GROUP BY parent_id")
                .map_err(db_err)?;
            let mut rows = stmt.query([]).map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let pid: String = row.get(0).map_err(db_err)?;
                let cnt: i64 = row.get(1).map_err(db_err)?;
                att_counts.insert(pid, usize::try_from(cnt.max(0)).unwrap_or(0));
            }
        }

        // 3. Load note tags grouped by note_object_id ordered by t.title ASC
        let mut note_tags: HashMap<String, Vec<String>> = HashMap::new();
        {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT m.note_object_id, t.title
                     FROM mapper_tag_note m
                     INNER JOIN tag t ON t.tag_id = m.tag_id
                     ORDER BY t.title ASC",
                )
                .map_err(db_err)?;
            let mut rows = stmt.query([]).map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let nid: String = row.get(0).map_err(db_err)?;
                let title: String = row.get(1).map_err(db_err)?;
                note_tags.entry(nid).or_default().push(title);
            }
        }

        // 4. Load notes ordered by (mtime DESC, id DESC) so active_order & trash_order are pre-sorted
        {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT id, object_id, parent_id, title, brief, thumb_path,
                            mtime, ctime, recycle, encrypt, archive, owner, owner_name, location
                     FROM note
                     ORDER BY mtime DESC, id DESC",
                )
                .map_err(db_err)?;
            let mut rows = stmt.query([]).map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let row_id: i64 = row.get(0).map_err(db_err)?;
                let oid_str: String = row.get(1).map_err(db_err)?;
                let parent_str: String = row.get(2).map_err(db_err)?;
                let title: String = row.get(3).map_err(db_err)?;
                let brief: String = row.get(4).map_err(db_err)?;
                let thumb_path: Option<String> = row.get(5).map_err(db_err)?;
                let mtime: i64 = row.get(6).map_err(db_err)?;
                let ctime: i64 = row.get(7).map_err(db_err)?;
                let recycle: bool = row.get::<_, i64>(8).map_err(db_err)? != 0;
                let encrypt: bool = row.get::<_, i64>(9).map_err(db_err)? != 0;
                let archive: bool = row.get::<_, i64>(10).map_err(db_err)? != 0;
                let owner_uid: i64 = row.get(11).map_err(db_err)?;
                let owner_name: String = row.get(12).map_err(db_err)?;
                let location: Option<String> = row.get(13).map_err(db_err)?;

                let att_count = att_counts.remove(&oid_str).unwrap_or(0);
                let tags = note_tags.remove(&oid_str).unwrap_or_default();

                let doc_id = u32::try_from(idx.docs.len()).expect("doc_id overflow");
                let parent_oid = ObjectId::from(parent_str);
                let parent_nb_idx = Some(
                    idx.nb_map
                        .get(&parent_oid)
                        .copied()
                        .unwrap_or_else(|| idx.intern_notebook(parent_oid.clone(), None)),
                );
                if let Some(nb_idx) = parent_nb_idx {
                    idx.nb_postings[nb_idx as usize].push(doc_id);
                }

                let owner_name_idx = idx.intern_owner(&owner_name);
                let mut tag_ids = SmallVec::<[u32; 4]>::new();
                for t in &tags {
                    let tid = idx.intern_tag(t);
                    if !tag_ids.contains(&tid) {
                        tag_ids.push(tid);
                    }
                    idx.tag_postings[tid as usize].push(doc_id);
                }

                let title_ascii_lower = to_ascii_lower_box(&title);
                let brief_ascii_lower = to_ascii_lower_box(&brief);
                let location_opt = location
                    .filter(|l| !l.is_empty())
                    .map(String::into_boxed_str);
                let oid = ObjectId::from(oid_str);

                let summary = Arc::new(NoteSummary {
                    object_id: oid.clone(),
                    parent_id: parent_oid,
                    title,
                    brief,
                    thumb_path,
                    mtime,
                    ctime,
                    recycle,
                    encrypt,
                    archive,
                    tags,
                    attachment_count: att_count,
                });

                idx.docs.push(Some(IndexedDoc {
                    row_id,
                    summary,
                    parent_nb_idx,
                    owner_uid,
                    owner_name_idx,
                    title_ascii_lower,
                    brief_ascii_lower,
                    location_opt,
                    tag_ids,
                    cjk_terms: Box::default(),
                    latin_terms: Box::default(),
                    has_exotic_chars: false,
                }));
                idx.row_id_to_doc.insert(row_id, doc_id);
                idx.obj_id_to_doc.insert(oid, doc_id);
                if recycle {
                    idx.trash_order.push(doc_id);
                } else {
                    idx.active_order.push(doc_id);
                }
            }
        }

        for postings in &mut idx.nb_postings {
            postings.sort_unstable();
        }
        for postings in &mut idx.tag_postings {
            postings.sort_unstable();
        }

        // 5. Load notes_fts in one full pass
        let mut scratch = TokenScratch::new();
        {
            let mut stmt = conn
                .prepare_cached("SELECT rowid, tag, title, content, location FROM notes_fts")
                .map_err(db_err)?;
            let mut rows = stmt.query([]).map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let row_id: i64 = row.get(0).map_err(db_err)?;
                let Some(&doc_id) = idx.row_id_to_doc.get(&row_id) else {
                    continue;
                };
                let f_tag: String = row.get(1).map_err(db_err)?;
                let f_title: String = row.get(2).map_err(db_err)?;
                let f_content: String = row.get(3).map_err(db_err)?;
                let f_location: String = row.get(4).map_err(db_err)?;

                idx.notes_idx.collect_tokens(
                    [&f_tag, &f_title, &f_content, &f_location],
                    &mut scratch,
                    false,
                );
                idx.notes_idx.attach_doc_bulk(
                    doc_id,
                    &scratch.cjk,
                    &scratch.latin,
                    scratch.has_exotic,
                );
                if let Some(doc) = idx.docs[doc_id as usize].as_mut() {
                    doc.cjk_terms = scratch.cjk.clone().into_boxed_slice();
                    doc.latin_terms = scratch.latin.clone().into_boxed_slice();
                    doc.has_exotic_chars = scratch.has_exotic;
                }
            }
        }
        idx.notes_idx.finalize_bulk(idx.docs.len());

        // 6. Load files_fts in one pass
        {
            let mut stmt = conn
                .prepare_cached("SELECT rowid, file_id, parent_id, text FROM files_fts")
                .map_err(db_err)?;
            let mut rows = stmt.query([]).map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let row_id: i64 = row.get(0).map_err(db_err)?;
                let fid_str: String = row.get(1).map_err(db_err)?;
                let pid_str: String = row.get(2).map_err(db_err)?;
                let text: String = row.get(3).map_err(db_err)?;

                idx.files_idx
                    .collect_tokens([&text, "", "", ""], &mut scratch, false);
                let slot = u32::try_from(idx.files_entries.len()).expect("file slot overflow");
                let fid = ObjectId::from(fid_str);
                idx.files_idx.attach_doc_bulk(
                    slot,
                    &scratch.cjk,
                    &scratch.latin,
                    scratch.has_exotic,
                );
                idx.file_id_to_slot.insert(fid.clone(), slot);
                idx.files_entries.push(Some(IndexedFileEntry {
                    row_id,
                    file_id: fid,
                    parent_note_id: ObjectId::from(pid_str),
                    cjk_terms: scratch.cjk.clone().into_boxed_slice(),
                    latin_terms: scratch.latin.clone().into_boxed_slice(),
                    has_exotic_chars: scratch.has_exotic,
                }));
            }
        }
        idx.files_idx.finalize_bulk(idx.files_entries.len());

        Ok(idx)
    }

    fn intern_notebook(&mut self, nb_id: ObjectId, stack: Option<String>) -> u32 {
        let new_stack = stack.filter(|s| !s.is_empty()).map(String::into_boxed_str);
        if let Some(&existing) = self.nb_map.get(&nb_id) {
            let old_stack = self.nb_stacks[existing as usize].take();
            if old_stack != new_stack {
                if let Some(ref old_s) = old_stack
                    && let Some(list) = self.stack_to_nbs.get_mut(old_s.as_ref())
                {
                    list.retain(|&mut id| id != existing);
                }
                if let Some(ref ns) = new_stack {
                    self.stack_to_nbs
                        .entry(ns.clone())
                        .or_default()
                        .push(existing);
                }
            }
            self.nb_stacks[existing as usize] = new_stack;
            return existing;
        }
        let nb_idx = u32::try_from(self.nb_stacks.len()).expect("nb overflow");
        if let Some(ref ns) = new_stack {
            self.stack_to_nbs
                .entry(ns.clone())
                .or_default()
                .push(nb_idx);
        }
        self.nb_stacks.push(new_stack);
        self.nb_postings.push(Vec::new());
        self.nb_map.insert(nb_id, nb_idx);
        nb_idx
    }

    fn intern_owner(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.owner_map.get(name) {
            return id;
        }
        let id = u32::try_from(self.owner_names.len()).expect("owner overflow");
        let boxed: Box<str> = name.into();
        self.owner_names.push(boxed.clone());
        self.owner_map.insert(boxed, id);
        id
    }

    fn intern_tag(&mut self, title: &str) -> u32 {
        if let Some(&id) = self.tag_map.get(title) {
            return id;
        }
        let id = u32::try_from(self.tag_titles.len()).expect("tag overflow");
        let boxed: Box<str> = title.into();
        self.tag_titles.push(boxed.clone());
        self.tag_map.insert(boxed, id);
        self.tag_postings.push(Vec::new());
        id
    }

    fn order_remove(&mut self, doc_id: u32, recycle: bool, mtime: i64, row_id: i64) {
        let vec = if recycle {
            &mut self.trash_order
        } else {
            &mut self.active_order
        };
        let docs = &self.docs;
        let pos = vec.partition_point(|&id| {
            if id == doc_id {
                return false;
            }
            let d = docs[id as usize].as_ref().expect("live doc in order");
            (d.summary.mtime, d.row_id) > (mtime, row_id)
        });
        for i in pos..vec.len() {
            if vec[i] == doc_id {
                vec.remove(i);
                return;
            }
            let d = docs[vec[i] as usize].as_ref().expect("live doc in order");
            if (d.summary.mtime, d.row_id) < (mtime, row_id) {
                break;
            }
        }
    }

    fn order_insert(&mut self, doc_id: u32, recycle: bool, mtime: i64, row_id: i64) {
        let vec = if recycle {
            &mut self.trash_order
        } else {
            &mut self.active_order
        };
        let docs = &self.docs;
        let pos = vec.partition_point(|&id| {
            let d = docs[id as usize].as_ref().expect("live doc in order");
            (d.summary.mtime, d.row_id) > (mtime, row_id)
        });
        vec.insert(pos, doc_id);
    }

    /// Incrementally upserts a note and its FTS tokens into the in-memory index.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn upsert_note(
        &mut self,
        row_id: i64,
        note: &Note,
        sorted_tags: Vec<String>,
        att_count: usize,
        tok_fields: [&str; 4],
        removed_file_ids: &[ObjectId],
    ) {
        for fid in removed_file_ids {
            self.remove_file_slot(fid);
        }

        let mut scratch = TokenScratch::new();
        self.notes_idx
            .collect_tokens(tok_fields, &mut scratch, true);

        let parent_nb_idx = Some(
            self.nb_map
                .get(&note.parent_id)
                .copied()
                .unwrap_or_else(|| self.intern_notebook(note.parent_id.clone(), None)),
        );
        let owner_name_idx = self.intern_owner(&note.owner.display_name);
        let mut new_tag_ids = SmallVec::<[u32; 4]>::new();
        for t in &sorted_tags {
            let tid = self.intern_tag(t);
            if !new_tag_ids.contains(&tid) {
                new_tag_ids.push(tid);
            }
        }

        let title_ascii_lower = to_ascii_lower_box(&note.title);
        let brief_ascii_lower = to_ascii_lower_box(&note.brief);
        let location_opt = note
            .location
            .as_deref()
            .filter(|l| !l.is_empty())
            .map(|l| l.into());

        let summary = Arc::new(NoteSummary {
            object_id: note.object_id.clone(),
            parent_id: note.parent_id.clone(),
            title: note.title.clone(),
            brief: note.brief.clone(),
            thumb_path: note.thumb_path.clone(),
            mtime: note.mtime,
            ctime: note.ctime,
            recycle: note.recycle,
            encrypt: note.encrypt,
            archive: note.archive,
            tags: sorted_tags,
            attachment_count: att_count,
        });

        let new_doc = IndexedDoc {
            row_id,
            summary,
            parent_nb_idx,
            owner_uid: note.owner.uid,
            owner_name_idx,
            title_ascii_lower,
            brief_ascii_lower,
            location_opt,
            tag_ids: new_tag_ids.clone(),
            cjk_terms: scratch.cjk.into_boxed_slice(),
            latin_terms: scratch.latin.into_boxed_slice(),
            has_exotic_chars: scratch.has_exotic,
        };

        if let Some(&doc_id) = self.obj_id_to_doc.get(&note.object_id) {
            let (old_recycle, old_mtime, old_row_id) = {
                let d = self.docs[doc_id as usize].as_ref().expect("existing doc");
                (d.summary.recycle, d.summary.mtime, d.row_id)
            };
            self.order_remove(doc_id, old_recycle, old_mtime, old_row_id);
            let old = self.docs[doc_id as usize].take().expect("existing doc");
            if old.row_id != row_id {
                self.row_id_to_doc.remove(&old.row_id);
                self.row_id_to_doc.insert(row_id, doc_id);
            }
            if let Some(old_nb) = old.parent_nb_idx {
                sorted_remove(&mut self.nb_postings[old_nb as usize], doc_id);
            }
            for &old_tid in &old.tag_ids {
                sorted_remove(&mut self.tag_postings[old_tid as usize], doc_id);
            }
            self.notes_idx.detach_doc_incremental(
                doc_id,
                &old.cjk_terms,
                &old.latin_terms,
                old.has_exotic_chars,
            );

            if let Some(new_nb) = new_doc.parent_nb_idx {
                sorted_insert_unique(&mut self.nb_postings[new_nb as usize], doc_id);
            }
            for &tid in &new_doc.tag_ids {
                sorted_insert_unique(&mut self.tag_postings[tid as usize], doc_id);
            }
            self.notes_idx.attach_doc_incremental(
                doc_id,
                &new_doc.cjk_terms,
                &new_doc.latin_terms,
                new_doc.has_exotic_chars,
            );

            let recycle = new_doc.summary.recycle;
            let mtime = new_doc.summary.mtime;
            self.docs[doc_id as usize] = Some(new_doc);
            self.order_insert(doc_id, recycle, mtime, row_id);
        } else {
            let doc_id = if let Some(slot) = self.free_slots.pop() {
                slot
            } else {
                let id = u32::try_from(self.docs.len()).expect("doc_id overflow");
                self.docs.push(None);
                id
            };
            if let Some(new_nb) = new_doc.parent_nb_idx {
                sorted_insert_unique(&mut self.nb_postings[new_nb as usize], doc_id);
            }
            for &tid in &new_doc.tag_ids {
                sorted_insert_unique(&mut self.tag_postings[tid as usize], doc_id);
            }
            self.notes_idx.attach_doc_incremental(
                doc_id,
                &new_doc.cjk_terms,
                &new_doc.latin_terms,
                new_doc.has_exotic_chars,
            );

            let recycle = new_doc.summary.recycle;
            let mtime = new_doc.summary.mtime;
            self.row_id_to_doc.insert(row_id, doc_id);
            self.obj_id_to_doc.insert(note.object_id.clone(), doc_id);
            self.docs[doc_id as usize] = Some(new_doc);
            self.order_insert(doc_id, recycle, mtime, row_id);
        }
    }

    pub(crate) fn set_note_recycled(&mut self, note_id: &ObjectId, recycle: bool) {
        let Some(&doc_id) = self.obj_id_to_doc.get(note_id) else {
            return;
        };
        let Some(doc) = self.docs[doc_id as usize].as_ref() else {
            return;
        };
        if doc.summary.recycle == recycle {
            return;
        }
        let old_recycle = doc.summary.recycle;
        let mtime = doc.summary.mtime;
        let row_id = doc.row_id;
        self.order_remove(doc_id, old_recycle, mtime, row_id);
        if let Some(doc_mut) = self.docs[doc_id as usize].as_mut() {
            let mut updated = (*doc_mut.summary).clone();
            updated.recycle = recycle;
            doc_mut.summary = Arc::new(updated);
        }
        self.order_insert(doc_id, recycle, mtime, row_id);
    }

    pub(crate) fn remove_note(&mut self, note_id: &ObjectId) {
        let Some(doc_id) = self.obj_id_to_doc.remove(note_id) else {
            return;
        };
        let Some((old_recycle, old_mtime, old_row_id)) = self.docs[doc_id as usize]
            .as_ref()
            .map(|d| (d.summary.recycle, d.summary.mtime, d.row_id))
        else {
            return;
        };
        self.order_remove(doc_id, old_recycle, old_mtime, old_row_id);
        let Some(old) = self.docs[doc_id as usize].take() else {
            return;
        };
        self.row_id_to_doc.remove(&old.row_id);
        if let Some(nb_idx) = old.parent_nb_idx {
            sorted_remove(&mut self.nb_postings[nb_idx as usize], doc_id);
        }
        for &tid in &old.tag_ids {
            sorted_remove(&mut self.tag_postings[tid as usize], doc_id);
        }
        self.notes_idx.detach_doc_incremental(
            doc_id,
            &old.cjk_terms,
            &old.latin_terms,
            old.has_exotic_chars,
        );
        self.free_slots.push(doc_id);

        // Remove any indexed attachment text belonging to this note
        let file_ids: Vec<ObjectId> = self
            .files_entries
            .iter()
            .filter_map(|opt| opt.as_ref())
            .filter(|e| &e.parent_note_id == note_id)
            .map(|e| e.file_id.clone())
            .collect();
        for fid in file_ids {
            self.remove_file_slot(&fid);
        }
    }

    pub(crate) fn upsert_notebook(&mut self, nb: &Notebook) {
        self.intern_notebook(nb.object_id.clone(), nb.stack.clone());
    }

    pub(crate) fn update_attachment_count(&mut self, note_id: &ObjectId, att_count: usize) {
        if let Some(&doc_id) = self.obj_id_to_doc.get(note_id)
            && let Some(doc) = self.docs[doc_id as usize].as_mut()
            && doc.summary.attachment_count != att_count
        {
            Arc::make_mut(&mut doc.summary).attachment_count = att_count;
        }
    }

    /// Rewrites `local_id -> remote_id` in-place after a committed ID remap without re-tokenizing
    /// FTS fields (remap only rewrites IDs and paths, never indexed text).
    pub(crate) fn remap_ids_in_place(&mut self, local_id: &ObjectId, remote_id: &ObjectId) {
        if local_id == remote_id {
            return;
        }
        let old_doc_id = self.obj_id_to_doc.remove(local_id);
        if let Some(doc_id) = old_doc_id {
            self.obj_id_to_doc.insert(remote_id.clone(), doc_id);
            if let Some(doc) = self.docs[doc_id as usize].as_mut() {
                let summary = Arc::make_mut(&mut doc.summary);
                summary.object_id = remote_id.clone();
                let old_thumb = format!("blobs/thumbs/{}.png", local_id.as_str());
                if summary.thumb_path.as_deref() == Some(old_thumb.as_str()) {
                    summary.thumb_path = Some(format!("blobs/thumbs/{}.png", remote_id.as_str()));
                }
            }
        }
        if let Some(nb_idx) = self.nb_map.remove(local_id) {
            self.nb_map.insert(remote_id.clone(), nb_idx);
        }
        for entry in self.docs.iter_mut().flatten() {
            if &entry.summary.parent_id == local_id {
                Arc::make_mut(&mut entry.summary).parent_id = remote_id.clone();
            }
        }
        for entry in self.files_entries.iter_mut().flatten() {
            if &entry.file_id == local_id {
                if let Some(slot) = self.file_id_to_slot.remove(local_id) {
                    self.file_id_to_slot.insert(remote_id.clone(), slot);
                }
                entry.file_id = remote_id.clone();
            }
            if &entry.parent_note_id == local_id {
                entry.parent_note_id = remote_id.clone();
            }
        }
    }

    pub(crate) fn remove_file_slot(&mut self, file_id: &ObjectId) {
        let Some(slot) = self.file_id_to_slot.remove(file_id) else {
            return;
        };
        if let Some(old) = self.files_entries[slot as usize].take() {
            self.files_idx.detach_doc_incremental(
                slot,
                &old.cjk_terms,
                &old.latin_terms,
                old.has_exotic_chars,
            );
            self.file_free_slots.push(slot);
        }
    }

    pub(crate) fn upsert_file_fts(
        &mut self,
        row_id: i64,
        file_id: &ObjectId,
        parent_id: &ObjectId,
        tokenized: &str,
    ) {
        self.remove_file_slot(file_id);
        if tokenized.is_empty() {
            return;
        }
        let mut scratch = TokenScratch::new();
        self.files_idx
            .collect_tokens([tokenized, "", "", ""], &mut scratch, true);
        let slot = if let Some(s) = self.file_free_slots.pop() {
            s
        } else {
            let s = u32::try_from(self.files_entries.len()).expect("file slot overflow");
            self.files_entries.push(None);
            s
        };
        self.files_idx.attach_doc_incremental(
            slot,
            &scratch.cjk,
            &scratch.latin,
            scratch.has_exotic,
        );
        self.file_id_to_slot.insert(file_id.clone(), slot);
        self.files_entries[slot as usize] = Some(IndexedFileEntry {
            row_id,
            file_id: file_id.clone(),
            parent_note_id: parent_id.clone(),
            cjk_terms: scratch.cjk.into_boxed_slice(),
            latin_terms: scratch.latin.into_boxed_slice(),
            has_exotic_chars: scratch.has_exotic,
        });
    }

    pub(crate) fn clear_to_empty(&mut self, data_version: i64) {
        *self = Self {
            synced_data_version: data_version,
            ..Self::default()
        };
    }

    pub(crate) fn has_files_fts_entries(&self) -> bool {
        !self.file_id_to_slot.is_empty()
    }

    /// Computes canonical deduplicated sorted tags matching `mapper_tag_note` + `ORDER BY t.title ASC`.
    pub(crate) fn canonical_sorted_tags(raw_tags: &[String], owner_uid: i64) -> Vec<String> {
        let mut seen_ids = HashSet::with_capacity(raw_tags.len());
        let mut out = Vec::with_capacity(raw_tags.len());
        for t in raw_tags {
            let trimmed = t.trim();
            if trimmed.is_empty() {
                continue;
            }
            let tag_id = format!("{trimmed}@{owner_uid}");
            if seen_ids.insert(tag_id) {
                out.push(trimmed.to_owned());
            }
        }
        out.sort();
        out
    }
}
