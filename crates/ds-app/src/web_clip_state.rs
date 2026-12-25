//! UI state, destination options, and progress tracking for Web Clip & Organize.

use crate::i18n_ui::UiLocaleExt;
use crate::text_input::TextInput;
use ds_types::id::ObjectId;
use gpui::{App, AppContext, Entity};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Where clipped & organized web notes should be saved.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WebClipDestination {
    /// Let AI pick the best matching existing notebook (with fallback to default writable notebook).
    #[default]
    AutoAssign,
    /// Save all clipped notes into the specified writable notebook.
    Notebook(ObjectId),
}

/// Execution state of a single URL inside a Web Clip batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebClipItemStatus {
    Pending,
    Fetching,
    Organizing,
    Saving,
    Done {
        note_id: ObjectId,
        note_title: String,
        notebook_id: ObjectId,
        notebook_title: String,
        tags_count: usize,
        ai_used: bool,
        rationale: String,
        truncated: bool,
    },
    Failed(String),
    Cancelled,
}

impl WebClipItemStatus {
    #[must_use]
    pub const fn is_finished(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Failed(_) | Self::Cancelled)
    }

    #[must_use]
    pub fn done_note_id(&self) -> Option<&ObjectId> {
        match self {
            Self::Done { note_id, .. } => Some(note_id),
            _ => None,
        }
    }
}

/// Single row rendered in the Web Clip modal progress list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebClipItem {
    pub url: String,
    pub status: WebClipItemStatus,
}

/// Plain (entity-free) session state for single/batch webpage clipping and organization.
#[derive(Debug, Clone)]
pub struct WebClipSession {
    pub destination: WebClipDestination,
    pub use_ai: bool,
    pub include_summary: bool,
    pub auto_tag: bool,
    pub running: bool,
    pub run_seq: u64,
    pub cancel_flag: Option<Arc<AtomicBool>>,
    pub items: Vec<WebClipItem>,
    pub last_created_note_id: Option<ObjectId>,
}

impl Default for WebClipSession {
    fn default() -> Self {
        Self {
            destination: WebClipDestination::AutoAssign,
            use_ai: true,
            include_summary: true,
            auto_tag: true,
            running: false,
            run_seq: 0,
            cancel_flag: None,
            items: Vec::new(),
            last_created_note_id: None,
        }
    }
}

impl WebClipSession {
    /// Begins a new run, returning `(run_seq, cancel_flag)`.
    pub fn begin_run(&mut self, urls: &[String]) -> (u64, Arc<AtomicBool>) {
        self.request_cancel();
        self.run_seq = self.run_seq.wrapping_add(1);
        let flag = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&flag));
        self.running = true;
        self.last_created_note_id = None;
        self.items = urls
            .iter()
            .cloned()
            .map(|url| WebClipItem {
                url,
                status: WebClipItemStatus::Pending,
            })
            .collect();
        (self.run_seq, flag)
    }

    /// Requests cancellation of any active batch run.
    pub fn request_cancel(&mut self) {
        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Returns `(done, failed, cancelled, total)`.
    #[must_use]
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let mut done = 0usize;
        let mut failed = 0usize;
        let mut cancelled = 0usize;
        for item in &self.items {
            match item.status {
                WebClipItemStatus::Done { .. } => done += 1,
                WebClipItemStatus::Failed(_) => failed += 1,
                WebClipItemStatus::Cancelled => cancelled += 1,
                _ => {}
            }
        }
        (done, failed, cancelled, self.items.len())
    }
}

/// Text inputs plus session state for the Web Clip & Organize modal.
pub struct WebClipUiState {
    pub session: WebClipSession,
    pub urls_input: Entity<TextInput>,
    pub instruction_input: Entity<TextInput>,
}

impl WebClipUiState {
    /// Allocates IME-enabled inputs for single/batch URL pasting and optional organization instructions.
    pub fn new(cx: &mut App) -> Self {
        let urls_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("Paste one URL or multiple URLs (one per line / comma-separated)...")
                .with_multiline(true)
                .with_min_height(96.0)
        });
        let instruction_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("Optional instruction (e.g. summarize key APIs, keep code blocks)...")
                .with_min_height(32.0)
        });
        Self {
            session: WebClipSession::default(),
            urls_input,
            instruction_input,
        }
    }

    /// Updates placeholders to match `locale`.
    pub fn sync_placeholders(&self, locale: crate::i18n_ui::UiLocale, cx: &mut App) {
        let urls_ph = if locale.is_cjk_zh() {
            "输入单个网址或批量粘贴多个链接（每行一个，支持逗号分隔或混合文本）..."
        } else {
            "Paste one URL or multiple URLs (one per line / comma-separated)..."
        };
        let inst_ph = if locale.is_cjk_zh() {
            "可选整理要求（例如：按技术要点整理、保留代码示例、翻译为中文）..."
        } else {
            "Optional instruction (e.g. summarize key APIs, keep code blocks)..."
        };
        self.urls_input
            .update(cx, |inp, cx| inp.set_placeholder(urls_ph, cx));
        self.instruction_input
            .update(cx, |inp, cx| inp.set_placeholder(inst_ph, cx));
    }
}
