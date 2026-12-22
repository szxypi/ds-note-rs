//! Safe cross-platform PDF page rasterizer (Windows WinRT `Data.Pdf`, macOS `PDFKit` JXA,
//! Linux/Unix `poppler` `pdfinfo` + `pdftoppm`).
//!
//! All decrypted PDF bytes stay strictly in memory or in anonymous `stdin`/`stdout` pipes so
//! plaintext content from encrypted notes is never written to temporary disk files.

use base64::Engine as _;
use std::fmt;

/// Minimum and maximum horizontal render widths in pixels.
pub const PDF_MIN_WIDTH_PX: u32 = 240;
pub const PDF_MAX_WIDTH_PX: u32 = 2400;
/// Maximum vertical render height in pixels to cap decoded bitmap memory.
pub const PDF_MAX_HEIGHT_PX: u32 = 3600;
/// Discrete cache width buckets matching common inline and zoomed reader sizes.
pub const PDF_WIDTH_BUCKETS: &[u32] = &[640, 960, 1280, 1600, 2000, 2400];
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const MAX_RENDERED_PNG_BYTES: usize = 64 * 1024 * 1024;
/// Maximum accepted input PDF size (128 MiB) to prevent memory exhaustion during rendering.
pub const MAX_INPUT_PDF_BYTES: usize = 128 * 1024 * 1024;
const MAX_CONCURRENT_PDF_RENDERS: usize = 3;

struct RenderPermit;

impl Drop for RenderPermit {
    fn drop(&mut self) {
        let (lock, cvar) = pdf_render_semaphore();
        if let Ok(mut active) = lock.lock() {
            *active = active.saturating_sub(1);
            cvar.notify_one();
        }
    }
}

fn pdf_render_semaphore() -> &'static (std::sync::Mutex<usize>, std::sync::Condvar) {
    static SEM: std::sync::OnceLock<(std::sync::Mutex<usize>, std::sync::Condvar)> =
        std::sync::OnceLock::new();
    SEM.get_or_init(|| (std::sync::Mutex::new(0), std::sync::Condvar::new()))
}

fn acquire_pdf_render_permit() -> RenderPermit {
    let (lock, cvar) = pdf_render_semaphore();
    let mut active = match lock.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    while *active >= MAX_CONCURRENT_PDF_RENDERS {
        active = match cvar.wait(active) {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
    }
    *active += 1;
    RenderPermit
}

/// Rasterized single page of a PDF document returned as encoded PNG bytes.
#[derive(Debug, Clone)]
pub struct PdfRenderedPage {
    pub page_index: u32,
    pub page_count: u32,
    pub page_pts: (f32, f32),
    pub pixel_size: (u32, u32),
    pub png_bytes: Vec<u8>,
}

/// Errors produced while inspecting or rasterizing a PDF attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PdfRenderError {
    InvalidPdf(String),
    PasswordRequired,
    InvalidPassword,
    PageOutOfRange { page_index: u32, page_count: u32 },
    RendererUnavailable(String),
    RenderFailed(String),
}

impl fmt::Display for PdfRenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPdf(msg) => write!(f, "invalid PDF: {msg}"),
            Self::PasswordRequired => f.write_str("PDF requires a password"),
            Self::InvalidPassword => f.write_str("incorrect PDF password"),
            Self::PageOutOfRange {
                page_index,
                page_count,
            } => write!(f, "page {} out of range (total {page_count})", page_index + 1),
            Self::RendererUnavailable(msg) => write!(f, "PDF renderer unavailable: {msg}"),
            Self::RenderFailed(msg) => write!(f, "PDF render failed: {msg}"),
        }
    }
}

impl std::error::Error for PdfRenderError {}

/// Returns `true` if the attachment metadata identifies a PDF file.
#[must_use]
pub fn is_pdf_attachment(mime_type: &str, filename: &str) -> bool {
    let mime = mime_type.trim();
    if mime.eq_ignore_ascii_case("application/pdf") || mime.eq_ignore_ascii_case("pdf") {
        return true;
    }
    filename
        .trim()
        .rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        && filename.trim().contains('.')
}

/// Returns `true` if `%PDF-` appears within the first 1024 bytes of `bytes`.
#[must_use]
pub fn is_pdf_magic(bytes: &[u8]) -> bool {
    let head_len = bytes.len().min(1024);
    bytes[..head_len]
        .windows(5)
        .any(|win| win == b"%PDF-")
}

/// Computes bounded pixel dimensions preserving aspect ratio from PDF point dimensions.
#[must_use]
pub fn compute_target_pixel_size(pt_w: f32, pt_h: f32, target_width_px: u32) -> (u32, u32) {
    let (safe_w, safe_h) = if pt_w.is_finite() && pt_w > 0.0 && pt_h.is_finite() && pt_h > 0.0 {
        (pt_w, pt_h)
    } else {
        (612.0, 792.0)
    };
    let clamped_w = target_width_px.clamp(PDF_MIN_WIDTH_PX, PDF_MAX_WIDTH_PX) as f32;
    let aspect = safe_h / safe_w;
    let mut out_w = clamped_w;
    let mut out_h = clamped_w * aspect;
    if out_h > PDF_MAX_HEIGHT_PX as f32 {
        let scale = PDF_MAX_HEIGHT_PX as f32 / out_h;
        out_w *= scale;
        out_h = PDF_MAX_HEIGHT_PX as f32;
    }
    (out_w.round().max(1.0) as u32, out_h.round().max(1.0) as u32)
}

/// Snaps `desired_px` up to a discrete cache bucket to maximize reuse across resizes and zooms.
#[must_use]
pub fn quantize_pdf_width(desired_px: u32) -> u32 {
    PDF_WIDTH_BUCKETS
        .iter()
        .copied()
        .find(|&bucket| desired_px <= bucket)
        .unwrap_or(PDF_MAX_WIDTH_PX)
}

/// Formats byte sizes as compact human-readable strings (`B`, `KB`, `MB`, `GB`).
#[must_use]
pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

/// Builds the single ASCII header line prepended to the PDF bytes on `osascript` stdin.
///
/// The password travels through an anonymous pipe instead of the process environment so other
/// local processes cannot read it from `/proc`/`KERN_PROCARGS2`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn pdf_stdin_header(password: Option<&str>) -> String {
    match password.filter(|pw| !pw.is_empty()) {
        Some(pw) => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(pw.as_bytes());
            format!("{{\"pw_b64\":\"{b64}\"}}\n")
        }
        None => "{}\n".to_owned(),
    }
}

/// Rasterizes a single 0-based page from `pdf_bytes` into PNG bytes using the native platform backend.
///
/// # Password handling
///
/// - macOS: the password is sent through `osascript` stdin (base64 JSON header line), never via
///   argv or the child environment.
/// - Windows: the password is only held in memory by WinRT `LoadFromStreamWithPasswordAsync`.
/// - Linux/Unix: `poppler`'s `pdfinfo`/`pdftoppm` only accept `-upw <password>` on the command
///   line, so password-protected PDFs necessarily expose the password in `/proc/<pid>/cmdline`
///   for the lifetime of those short-lived helper processes. Avoid previewing password-protected
///   PDFs on multi-user Linux hosts until a pipe-based decryptor is available.
pub fn render_pdf_page(
    pdf_bytes: &[u8],
    page_index: u32,
    target_width_px: u32,
    password: Option<&str>,
) -> Result<PdfRenderedPage, PdfRenderError> {
    if pdf_bytes.is_empty() || !is_pdf_magic(pdf_bytes) {
        return Err(PdfRenderError::InvalidPdf(
            "missing %PDF- signature".to_owned(),
        ));
    }
    if pdf_bytes.len() > MAX_INPUT_PDF_BYTES {
        return Err(PdfRenderError::InvalidPdf(format!(
            "PDF exceeds maximum supported size ({} bytes)",
            MAX_INPUT_PDF_BYTES
        )));
    }
    let _permit = acquire_pdf_render_permit();
    let pw = password.filter(|s| !s.is_empty());
    let clamped_w = target_width_px.clamp(PDF_MIN_WIDTH_PX, PDF_MAX_WIDTH_PX);

    #[cfg(target_os = "windows")]
    {
        render_windows(pdf_bytes, page_index, clamped_w, pw)
    }
    #[cfg(target_os = "macos")]
    {
        render_macos(pdf_bytes, page_index, clamped_w, pw)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        render_unix_poppler(pdf_bytes, page_index, clamped_w, pw)
    }
}

fn has_png_signature(bytes: &[u8]) -> bool {
    bytes.len() >= PNG_SIGNATURE.len() && &bytes[..PNG_SIGNATURE.len()] == PNG_SIGNATURE
}

/// Returns `true` when an attachment represents a PDF by MIME type, filename extension, or `pdf_ref`.
#[must_use]
pub fn is_pdf_attachment_meta(mime_type: &str, filename: &str, pdf_ref: Option<&str>) -> bool {
    is_pdf_attachment(mime_type, filename)
        || pdf_ref.is_some_and(|r| !r.trim().is_empty())
}

#[cfg(not(target_os = "macos"))]
fn png_ihdr_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || !has_png_signature(bytes) || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (w > 0 && h > 0).then_some((w, h))
}

#[cfg(target_os = "windows")]
fn render_windows(
    pdf_bytes: &[u8],
    page_index: u32,
    target_width_px: u32,
    password: Option<&str>,
) -> Result<PdfRenderedPage, PdfRenderError> {
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};
    use windows::UI::Color;
    use windows_core::HSTRING;

    const ERROR_INVALID_PASSWORD_HRESULT: i32 = 0x8007_0056_u32 as i32;

    let in_stream = InMemoryRandomAccessStream::new()
        .map_err(|e| PdfRenderError::RenderFailed(format!("create input stream: {e}")))?;
    let out_part = in_stream
        .GetOutputStreamAt(0)
        .map_err(|e| PdfRenderError::RenderFailed(format!("input output-stream: {e}")))?;
    let writer = DataWriter::CreateDataWriter(&out_part)
        .map_err(|e| PdfRenderError::RenderFailed(format!("create DataWriter: {e}")))?;
    writer
        .WriteBytes(pdf_bytes)
        .map_err(|e| PdfRenderError::RenderFailed(format!("write PDF bytes: {e}")))?;
    writer
        .StoreAsync()
        .map_err(|e| PdfRenderError::RenderFailed(format!("store PDF bytes: {e}")))?
        .join()
        .map_err(|e| PdfRenderError::RenderFailed(format!("await store PDF bytes: {e}")))?;
    writer
        .FlushAsync()
        .map_err(|e| PdfRenderError::RenderFailed(format!("flush PDF bytes: {e}")))?
        .join()
        .map_err(|e| PdfRenderError::RenderFailed(format!("await flush PDF bytes: {e}")))?;
    let _ = writer.DetachStream();
    in_stream
        .Seek(0)
        .map_err(|e| PdfRenderError::RenderFailed(format!("seek PDF stream: {e}")))?;

    let load_res = if let Some(pw) = password {
        let hpw = HSTRING::from(pw);
        PdfDocument::LoadFromStreamWithPasswordAsync(&in_stream, &hpw)
            .and_then(|op| op.join())
    } else {
        PdfDocument::LoadFromStreamAsync(&in_stream).and_then(|op| op.join())
    };
    let doc = match load_res {
        Ok(d) => d,
        Err(e) => {
            if e.code().0 == ERROR_INVALID_PASSWORD_HRESULT {
                return Err(if password.is_some() {
                    PdfRenderError::InvalidPassword
                } else {
                    PdfRenderError::PasswordRequired
                });
            }
            return Err(PdfRenderError::InvalidPdf(e.to_string()));
        }
    };

    let page_count = doc
        .PageCount()
        .map_err(|e| PdfRenderError::RenderFailed(format!("PageCount: {e}")))?;
    if page_count == 0 {
        return Err(PdfRenderError::InvalidPdf("document has 0 pages".to_owned()));
    }
    if page_index >= page_count {
        return Err(PdfRenderError::PageOutOfRange {
            page_index,
            page_count,
        });
    }

    let page = doc
        .GetPage(page_index)
        .map_err(|e| PdfRenderError::RenderFailed(format!("GetPage: {e}")))?;
    let dip_size = page
        .Size()
        .map_err(|e| PdfRenderError::RenderFailed(format!("page Size: {e}")))?;
    let pt_w = (dip_size.Width * 0.75).max(1.0);
    let pt_h = (dip_size.Height * 0.75).max(1.0);
    let (dest_w, dest_h) = compute_target_pixel_size(pt_w, pt_h, target_width_px);

    let opts = PdfPageRenderOptions::new()
        .map_err(|e| PdfRenderError::RenderFailed(format!("PdfPageRenderOptions: {e}")))?;
    opts.SetDestinationWidth(dest_w)
        .map_err(|e| PdfRenderError::RenderFailed(format!("SetDestinationWidth: {e}")))?;
    opts.SetDestinationHeight(dest_h)
        .map_err(|e| PdfRenderError::RenderFailed(format!("SetDestinationHeight: {e}")))?;
    opts.SetIsIgnoringHighContrast(true)
        .map_err(|e| PdfRenderError::RenderFailed(format!("SetIsIgnoringHighContrast: {e}")))?;
    opts.SetBackgroundColor(Color {
        A: 255,
        R: 255,
        G: 255,
        B: 255,
    })
    .map_err(|e| PdfRenderError::RenderFailed(format!("SetBackgroundColor: {e}")))?;

    let out_stream = InMemoryRandomAccessStream::new()
        .map_err(|e| PdfRenderError::RenderFailed(format!("create output stream: {e}")))?;
    let render_res = page
        .RenderWithOptionsToStreamAsync(&out_stream, &opts)
        .and_then(|act| act.join());
    let _ = page.Close();
    render_res.map_err(|e| PdfRenderError::RenderFailed(format!("render page: {e}")))?;

    let out_size = out_stream
        .Size()
        .map_err(|e| PdfRenderError::RenderFailed(format!("output size: {e}")))?;
    if out_size == 0 || out_size > MAX_RENDERED_PNG_BYTES as u64 {
        return Err(PdfRenderError::RenderFailed(format!(
            "unexpected PNG size: {out_size}"
        )));
    }
    let out_len = out_size as usize;
    let in_part = out_stream
        .GetInputStreamAt(0)
        .map_err(|e| PdfRenderError::RenderFailed(format!("output input-stream: {e}")))?;
    let reader = DataReader::CreateDataReader(&in_part)
        .map_err(|e| PdfRenderError::RenderFailed(format!("create DataReader: {e}")))?;
    reader
        .LoadAsync(out_len as u32)
        .map_err(|e| PdfRenderError::RenderFailed(format!("load PNG stream: {e}")))?
        .join()
        .map_err(|e| PdfRenderError::RenderFailed(format!("await load PNG stream: {e}")))?;
    let mut png_bytes = vec![0u8; out_len];
    reader
        .ReadBytes(&mut png_bytes)
        .map_err(|e| PdfRenderError::RenderFailed(format!("read PNG bytes: {e}")))?;
    let _ = reader.DetachStream();

    if !has_png_signature(&png_bytes) {
        return Err(PdfRenderError::RenderFailed(
            "Windows.Data.Pdf did not emit a valid PNG stream".to_owned(),
        ));
    }
    // Windows.Data.Pdf may apply monitor DPI scaling to the emitted bitmap; record actual PNG dimensions.
    let pixel_size = png_ihdr_dimensions(&png_bytes).unwrap_or((dest_w, dest_h));

    Ok(PdfRenderedPage {
        page_index,
        page_count,
        page_pts: (pt_w, pt_h),
        pixel_size,
        png_bytes,
    })
}

#[cfg(target_os = "macos")]
fn render_macos(
    pdf_bytes: &[u8],
    page_index: u32,
    target_width_px: u32,
    password: Option<&str>,
) -> Result<PdfRenderedPage, PdfRenderError> {
    const JXA_SCRIPT: &str = r#"
ObjC.import("PDFKit");
ObjC.import("AppKit");
ObjC.import("Foundation");
function readHeaderLine(handle) {
  var line = "";
  while (true) {
    var one = handle.readDataOfLength(1);
    if (!one || Number(one.length) === 0) break;
    var ch = ObjC.unwrap($.NSString.alloc.initWithDataEncoding(one, $.NSUTF8StringEncoding));
    if (ch === "\n") break;
    line += ch;
  }
  return line;
}
function run(argv) {
  var stdinHandle = $.NSFileHandle.fileHandleWithStandardInput;
  var header = {};
  try { header = JSON.parse(readHeaderLine(stdinHandle) || "{}"); } catch (e) { header = {}; }
  var data = stdinHandle.readDataToEndOfFile;
  var doc = $.PDFDocument.alloc.initWithData(data);
  if (!doc || doc.isNil()) return JSON.stringify({error: "open"});
  if (doc.isLocked) {
    var pw = "";
    if (header && header.pw_b64) {
      var pwData = $.NSData.alloc.initWithBase64EncodedStringOptions(header.pw_b64, 0);
      if (pwData && !pwData.isNil()) {
        var pwStr = $.NSString.alloc.initWithDataEncoding(pwData, $.NSUTF8StringEncoding);
        if (pwStr && !pwStr.isNil()) pw = ObjC.unwrap(pwStr);
      }
    }
    if (!pw) return JSON.stringify({error: "locked", pages: Number(doc.pageCount)});
    if (!doc.unlockWithPassword(pw)) return JSON.stringify({error: "bad_pw", pages: Number(doc.pageCount)});
  }
  var count = Number(doc.pageCount);
  if (count <= 0) return JSON.stringify({error: "empty"});
  var idx = parseInt(argv[0], 10);
  if (idx < 0 || idx >= count) return JSON.stringify({error: "range", pages: count});
  var page = doc.pageAtIndex(idx);
  if (!page || page.isNil()) return JSON.stringify({error: "page"});
  var bounds = page.boundsForBox($.kPDFDisplayBoxCropBox);
  var rawRot = Number(page.rotation);
  var rot = ((rawRot % 360) + 360) % 360;
  var bw = (rot === 90 || rot === 270) ? bounds.size.height : bounds.size.width;
  var bh = (rot === 90 || rot === 270) ? bounds.size.width : bounds.size.height;
  if (!(bw > 0) || !(bh > 0)) { bw = 612.0; bh = 792.0; }
  var targetW = parseFloat(argv[1]);
  var scale = targetW / Math.max(bw, 1.0);
  var w = Math.max(1, Math.round(bw * scale));
  var h = Math.max(1, Math.round(bh * scale));
  if (h > 3600) {
    var hs = 3600 / h;
    w = Math.max(1, Math.round(w * hs));
    h = 3600;
  }
  var img = page.thumbnailOfSizeForBox($.NSMakeSize(w, h), $.kPDFDisplayBoxCropBox);
  if (!img || img.isNil()) return JSON.stringify({error: "render"});
  var tiff = img.TIFFRepresentation;
  if (!tiff || tiff.isNil()) return JSON.stringify({error: "tiff"});
  var rep = $.NSBitmapImageRep.imageRepWithData(tiff);
  if (!rep || rep.isNil()) return JSON.stringify({error: "rep"});
  var png = rep.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $.NSDictionary.dictionary);
  if (!png || png.isNil()) return JSON.stringify({error: "png"});
  var b64 = ObjC.unwrap(png.base64EncodedStringWithOptions(0));
  return JSON.stringify({
    pages: count,
    w: Number(rep.pixelsWide),
    h: Number(rep.pixelsHigh),
    pt_w: bw,
    pt_h: bh,
    png_b64: b64
  });
}
"#;

    let header = zeroize::Zeroizing::new(pdf_stdin_header(password));
    let mut cmd = std::process::Command::new("/usr/bin/osascript");
    cmd.args([
        "-l",
        "JavaScript",
        "-e",
        JXA_SCRIPT,
        "--",
        &page_index.to_string(),
        &target_width_px.to_string(),
    ]);
    let (status, stdout_buf, stderr_buf) = run_piped_command_bounded(
        &mut cmd,
        "/usr/bin/osascript",
        &[header.as_bytes(), pdf_bytes],
        MAX_MACOS_JSON_BYTES,
        MAX_SUBPROCESS_STDERR_BYTES,
        PDF_SUBPROCESS_TIMEOUT,
    )?;
    if !status.success() {
        let err_text = String::from_utf8_lossy(&stderr_buf);
        return Err(PdfRenderError::RenderFailed(err_text.trim().to_owned()));
    }

    #[derive(serde::Deserialize)]
    struct JxaResp {
        error: Option<String>,
        pages: Option<u32>,
        w: Option<u32>,
        h: Option<u32>,
        pt_w: Option<f32>,
        pt_h: Option<f32>,
        png_b64: Option<String>,
    }

    let resp: JxaResp = serde_json::from_slice(&stdout_buf)
        .map_err(|e| PdfRenderError::RenderFailed(format!("parse PDFKit JSON: {e}")))?;
    if let Some(code) = resp.error {
        return Err(match code.as_str() {
            "open" | "empty" => PdfRenderError::InvalidPdf(code),
            "locked" => PdfRenderError::PasswordRequired,
            "bad_pw" => PdfRenderError::InvalidPassword,
            "range" => PdfRenderError::PageOutOfRange {
                page_index,
                page_count: resp.pages.unwrap_or(0),
            },
            _ => PdfRenderError::RenderFailed(code),
        });
    }

    let page_count = resp.pages.unwrap_or(0);
    let b64 = resp
        .png_b64
        .ok_or_else(|| PdfRenderError::RenderFailed("missing PNG payload".to_owned()))?;
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|e| PdfRenderError::RenderFailed(format!("decode PNG base64: {e}")))?;
    if png_bytes.len() > MAX_RENDERED_PNG_BYTES || !has_png_signature(&png_bytes) {
        return Err(PdfRenderError::RenderFailed(
            "PDFKit did not emit a valid PNG".to_owned(),
        ));
    }

    Ok(PdfRenderedPage {
        page_index,
        page_count,
        page_pts: (resp.pt_w.unwrap_or(612.0), resp.pt_h.unwrap_or(792.0)),
        pixel_size: (resp.w.unwrap_or(target_width_px), resp.h.unwrap_or(1)),
        png_bytes,
    })
}

#[cfg(not(target_os = "windows"))]
const MAX_SUBPROCESS_STDERR_BYTES: usize = 64 * 1024;
#[cfg(target_os = "macos")]
const MAX_MACOS_JSON_BYTES: usize = 96 * 1024 * 1024;
#[cfg(not(target_os = "windows"))]
const PDF_SUBPROCESS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

#[cfg(not(target_os = "windows"))]
fn read_bounded(mut reader: impl std::io::Read, max_bytes: usize) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let mut overflow = false;
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let remaining = max_bytes.saturating_sub(out.len());
                if remaining == 0 {
                    overflow = true;
                    break;
                }
                let take = n.min(remaining);
                out.extend_from_slice(&chunk[..take]);
                if n > take {
                    overflow = true;
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (out, overflow)
}

#[cfg(not(target_os = "windows"))]
fn run_piped_command_bounded(
    cmd: &mut std::process::Command,
    program: &str,
    inputs: &[&[u8]],
    max_stdout: usize,
    max_stderr: usize,
    timeout: std::time::Duration,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), PdfRenderError> {
    use std::io::Write as _;
    use std::process::Stdio;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            let msg = if program == "/usr/bin/osascript" {
                format!("{program} not found")
            } else {
                format!("{program} not found (install poppler-utils)")
            };
            PdfRenderError::RendererUnavailable(msg)
        } else {
            PdfRenderError::RenderFailed(format!("spawn {program}: {e}"))
        }
    })?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| PdfRenderError::RenderFailed(format!("missing {program} stdin")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| PdfRenderError::RenderFailed(format!("missing {program} stdout")))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| PdfRenderError::RenderFailed(format!("missing {program} stderr")))?;

    let stdout_overflow = Arc::new(AtomicBool::new(false));
    let timed_out = Arc::new(AtomicBool::new(false));

    let (out_buf, err_buf, status_res) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            for slice in inputs {
                if stdin.write_all(slice).is_err() {
                    break;
                }
            }
            let _ = stdin.flush();
            drop(stdin);
        });
        let ovf_flag = Arc::clone(&stdout_overflow);
        let out_reader = scope.spawn(move || {
            let (buf, ovf) = read_bounded(stdout, max_stdout);
            if ovf {
                ovf_flag.store(true, Ordering::Release);
            }
            buf
        });
        let err_reader = scope.spawn(move || read_bounded(stderr, max_stderr).0);

        let deadline = Instant::now() + timeout;
        let status = loop {
            if stdout_overflow.load(Ordering::Acquire) {
                let _ = child.kill();
                break child.wait();
            }
            match child.try_wait() {
                Ok(Some(st)) => break Ok(st),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out.store(true, Ordering::Release);
                        let _ = child.kill();
                        break child.wait();
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(e) => break Err(e),
            }
        };

        let _ = writer.join();
        let out = out_reader.join().unwrap_or_default();
        let err = err_reader.join().unwrap_or_default();
        (out, err, status)
    });

    if stdout_overflow.load(Ordering::Acquire) {
        return Err(PdfRenderError::RenderFailed(format!(
            "{program} output exceeded size limit"
        )));
    }
    if timed_out.load(Ordering::Acquire) {
        return Err(PdfRenderError::RenderFailed(format!(
            "{program} timed out"
        )));
    }
    let status =
        status_res.map_err(|e| PdfRenderError::RenderFailed(format!("wait {program}: {e}")))?;
    Ok((status, out_buf, err_buf))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn run_piped_command(
    program: &str,
    args: &[String],
    input: &[u8],
    max_stdout: usize,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), PdfRenderError> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args);
    run_piped_command_bounded(
        &mut cmd,
        program,
        &[input],
        max_stdout,
        MAX_SUBPROCESS_STDERR_BYTES,
        PDF_SUBPROCESS_TIMEOUT,
    )
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn parse_pdfinfo_output(text: &str) -> (u32, (f32, f32), bool) {
    let mut pages = 0u32;
    let mut pts = (612.0_f32, 792.0_f32);
    let mut rot = 0i32;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Pages:") {
            if let Ok(n) = rest.trim().parse::<u32>() {
                pages = n;
            }
        } else if let Some(after_page) = trimmed.strip_prefix("Page") {
            let after_ws = after_page.trim_start();
            let rest = if let Some(s) = after_ws.strip_prefix("size:") {
                Some(("size", s))
            } else if let Some(r) = after_ws.strip_prefix("rot:") {
                Some(("rot", r))
            } else {
                let digits = after_ws.bytes().take_while(u8::is_ascii_digit).count();
                if digits > 0 {
                    let tail = after_ws[digits..].trim_start();
                    if let Some(s) = tail.strip_prefix("size:") {
                        Some(("size", s))
                    } else {
                        tail.strip_prefix("rot:").map(|r| ("rot", r))
                    }
                } else {
                    None
                }
            };
            match rest {
                Some(("size", val)) => {
                    let mut parts = val.split_whitespace();
                    if let (Some(w_s), Some("x"), Some(h_s)) =
                        (parts.next(), parts.next(), parts.next())
                        && let (Ok(w), Ok(h)) = (w_s.parse::<f32>(), h_s.parse::<f32>())
                        && w.is_finite()
                        && h.is_finite()
                        && w > 0.0
                        && h > 0.0
                    {
                        pts = (w, h);
                    }
                }
                Some(("rot", val)) => {
                    if let Ok(r) = val.trim().parse::<i32>() {
                        rot = r.rem_euclid(360);
                    }
                }
                _ => {}
            }
        }
    }
    let rotated_90_270 = rot == 90 || rot == 270;
    if rotated_90_270 {
        pts = (pts.1, pts.0);
    }
    (pages, pts, rotated_90_270)
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn render_unix_poppler(
    pdf_bytes: &[u8],
    page_index: u32,
    target_width_px: u32,
    password: Option<&str>,
) -> Result<PdfRenderedPage, PdfRenderError> {
    const MAX_PDFINFO_STDOUT_BYTES: usize = 256 * 1024;
    let page_1 = page_index.saturating_add(1);
    let mut base_args = vec!["-f".to_owned(), page_1.to_string(), "-l".to_owned(), page_1.to_string()];
    if let Some(pw) = password {
        base_args.push("-upw".to_owned());
        base_args.push(pw.to_owned());
    }
    base_args.push("-".to_owned());

    // NOTE: poppler has no password-from-fd option, so `-upw <pw>` necessarily appears in
    // `/proc/<pid>/cmdline` while this short-lived helper runs (see `render_pdf_page` docs).
    let (info_status, info_out, info_err) =
        run_piped_command("pdfinfo", &base_args, pdf_bytes, MAX_PDFINFO_STDOUT_BYTES)?;
    if !info_status.success() {
        let err_str = String::from_utf8_lossy(&info_err);
        let lower = err_str.to_ascii_lowercase();
        if lower.contains("incorrect password") {
            return Err(if password.is_some() {
                PdfRenderError::InvalidPassword
            } else {
                PdfRenderError::PasswordRequired
            });
        }
        if lower.contains("wrong page") || lower.contains("first page") || lower.contains("last page") {
            let mut probe = Vec::new();
            if let Some(pw) = password {
                probe.push("-upw".to_owned());
                probe.push(pw.to_owned());
            }
            probe.push("-".to_owned());
            if let Ok((st, out, _)) =
                run_piped_command("pdfinfo", &probe, pdf_bytes, MAX_PDFINFO_STDOUT_BYTES)
                && st.success()
            {
                let (cnt, _, _) = parse_pdfinfo_output(&String::from_utf8_lossy(&out));
                if cnt > 0 && page_index >= cnt {
                    return Err(PdfRenderError::PageOutOfRange {
                        page_index,
                        page_count: cnt,
                    });
                }
            }
        }
        return Err(PdfRenderError::InvalidPdf(err_str.trim().to_owned()));
    }

    let info_text = String::from_utf8_lossy(&info_out);
    let (page_count, page_pts, rotated_90_270) = parse_pdfinfo_output(&info_text);
    if page_count == 0 {
        return Err(PdfRenderError::InvalidPdf(
            "pdfinfo reported 0 pages".to_owned(),
        ));
    }
    if page_index >= page_count {
        return Err(PdfRenderError::PageOutOfRange {
            page_index,
            page_count,
        });
    }

    let (dest_w, dest_h) = compute_target_pixel_size(page_pts.0, page_pts.1, target_width_px);
    // `pdftoppm` applies `-scale-to-x/-scale-to-y` before applying `/Rotate`, so swap the target
    // box for 90/270-degree pages and always match `pdfinfo`'s CropBox geometry.
    let (scale_x, scale_y) = if rotated_90_270 {
        (dest_h, dest_w)
    } else {
        (dest_w, dest_h)
    };
    let mut ppm_args = vec![
        "-png".to_owned(),
        "-cropbox".to_owned(),
        "-f".to_owned(),
        page_1.to_string(),
        "-l".to_owned(),
        page_1.to_string(),
        "-scale-to-x".to_owned(),
        scale_x.to_string(),
        "-scale-to-y".to_owned(),
        scale_y.to_string(),
        "-singlefile".to_owned(),
    ];
    if let Some(pw) = password {
        ppm_args.push("-upw".to_owned());
        ppm_args.push(pw.to_owned());
    }

    let (ppm_status, png_bytes, ppm_err) =
        run_piped_command("pdftoppm", &ppm_args, pdf_bytes, MAX_RENDERED_PNG_BYTES)?;
    if !ppm_status.success() {
        let err_str = String::from_utf8_lossy(&ppm_err);
        if err_str.to_ascii_lowercase().contains("incorrect password") {
            return Err(if password.is_some() {
                PdfRenderError::InvalidPassword
            } else {
                PdfRenderError::PasswordRequired
            });
        }
        return Err(PdfRenderError::RenderFailed(err_str.trim().to_owned()));
    }
    if png_bytes.len() > MAX_RENDERED_PNG_BYTES || !has_png_signature(&png_bytes) {
        return Err(PdfRenderError::RenderFailed(
            "pdftoppm did not emit a valid PNG".to_owned(),
        ));
    }
    let pixel_size = png_ihdr_dimensions(&png_bytes).unwrap_or((dest_w, dest_h));

    Ok(PdfRenderedPage {
        page_index,
        page_count,
        page_pts,
        pixel_size,
        png_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_two_page_pdf() -> Vec<u8> {
        let objects: [&[u8]; 6] = [
            b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
            b"2 0 obj\n<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>\nendobj\n",
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << >> /Contents 4 0 R >>\nendobj\n",
            b"4 0 obj\n<< /Length 36 >>\nstream\n0.2 0.4 0.8 rg 20 20 160 60 re f\nendstream\nendobj\n",
            b"5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << >> /Contents 6 0 R >>\nendobj\n",
            b"6 0 obj\n<< /Length 36 >>\nstream\n0.8 0.2 0.2 rg 20 20 260 360 re f\nendstream\nendobj\n",
        ];
        let mut out = Vec::from(&b"%PDF-1.4\n"[..]);
        let mut offsets = Vec::with_capacity(objects.len());
        for obj in objects {
            offsets.push(out.len());
            out.extend_from_slice(obj);
        }
        let xref_pos = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    #[test]
    fn stdin_header_is_single_ascii_line_carrying_base64_password() {
        let header = pdf_stdin_header(None);
        assert_eq!(header, "{}\n");

        let header = pdf_stdin_header(Some(""));
        assert_eq!(header, "{}\n");

        let header = pdf_stdin_header(Some("pässwörd 42"));
        assert!(header.is_ascii(), "header must stay ASCII for byte-wise JXA reads");
        assert!(header.ends_with('\n'));
        assert_eq!(header.matches('\n').count(), 1);
        let value: serde_json::Value = serde_json::from_str(header.trim()).unwrap();
        let b64 = value["pw_b64"].as_str().unwrap();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        assert_eq!(String::from_utf8(decoded).unwrap(), "pässwörd 42");
    }

    #[test]
    fn detects_pdf_attachments_and_magic_header() {
        assert!(is_pdf_attachment("application/pdf", "report.bin"));
        assert!(is_pdf_attachment("APPLICATION/PDF", "doc"));
        assert!(is_pdf_attachment("pdf", "doc"));
        assert!(is_pdf_attachment("application/octet-stream", "规格书.PDF"));
        assert!(!is_pdf_attachment("image/png", "photo.png"));
        assert!(!is_pdf_attachment("application/octet-stream", "pdf"));

        assert!(is_pdf_magic(b"%PDF-1.7\n..."));
        let mut leading = vec![b' '; 24];
        leading.extend_from_slice(b"%PDF-1.4\n");
        assert!(is_pdf_magic(&leading));
        assert!(!is_pdf_magic(b"not a pdf"));
    }

    #[test]
    fn computes_bounded_sizes_buckets_and_human_file_sizes() {
        assert_eq!(compute_target_pixel_size(200.0, 100.0, 800), (800, 400));
        assert_eq!(compute_target_pixel_size(300.0, 400.0, 900), (900, 1200));
        assert_eq!(compute_target_pixel_size(100.0, 1000.0, 800), (360, 3600));
        assert_eq!(compute_target_pixel_size(f32::NAN, -1.0, 100), (240, 311));

        assert_eq!(quantize_pdf_width(100), 640);
        assert_eq!(quantize_pdf_width(640), 640);
        assert_eq!(quantize_pdf_width(700), 960);
        assert_eq!(quantize_pdf_width(3000), 2400);

        assert_eq!(format_file_size(0), "0 B");
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(2048), "2.0 KB");
        assert_eq!(format_file_size(3 * 1024 * 1024), "3.0 MB");
    }

    #[test]
    fn renders_two_page_pdf_and_reports_range_and_invalid_errors() {
        let pdf = sample_two_page_pdf();

        let p0 = render_pdf_page(&pdf, 0, 640, None).expect("page 0 should render");
        assert_eq!(p0.page_index, 0);
        assert_eq!(p0.page_count, 2);
        assert!(has_png_signature(&p0.png_bytes));
        let img0 = image::load_from_memory(&p0.png_bytes).expect("decode page 0 PNG");
        assert_eq!((img0.width(), img0.height()), p0.pixel_size);
        let ratio0 = img0.width() as f32 / img0.height() as f32;
        assert!((ratio0 - 2.0).abs() < 0.08, "expected ~2:1 aspect, got {ratio0}");

        let p1 = render_pdf_page(&pdf, 1, 600, None).expect("page 1 should render");
        assert_eq!(p1.page_index, 1);
        assert_eq!(p1.page_count, 2);
        assert!(has_png_signature(&p1.png_bytes));
        let img1 = image::load_from_memory(&p1.png_bytes).expect("decode page 1 PNG");
        assert_eq!((img1.width(), img1.height()), p1.pixel_size);
        let ratio1 = img1.width() as f32 / img1.height() as f32;
        assert!((ratio1 - 0.75).abs() < 0.05, "expected ~3:4 aspect, got {ratio1}");

        assert_eq!(
            render_pdf_page(&pdf, 2, 640, None).unwrap_err(),
            PdfRenderError::PageOutOfRange {
                page_index: 2,
                page_count: 2,
            }
        );
        assert!(matches!(
            render_pdf_page(b"garbage bytes", 0, 640, None),
            Err(PdfRenderError::InvalidPdf(_))
        ));
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    #[test]
    fn parses_pdfinfo_rotation_and_renders_rotated_cropped_pdf() {
        let sample = "Pages:          3\nPage 2 size:    200 x 100 pts\nPage 2 rot:     90\n";
        let (pages, pts, rot90) = parse_pdfinfo_output(sample);
        assert_eq!(pages, 3);
        assert_eq!(pts, (100.0, 200.0));
        assert!(rot90);

        let objects: [&[u8]; 4] = [
            b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
            b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /CropBox [0 0 50 100] /Rotate 90 /Resources << >> /Contents 4 0 R >>\nendobj\n",
            b"4 0 obj\n<< /Length 33 >>\nstream\n0.1 0.5 0.9 rg 0 0 50 100 re f\nendstream\nendobj\n",
        ];
        let mut pdf = Vec::from(&b"%PDF-1.4\n"[..]);
        let mut offsets = Vec::with_capacity(objects.len());
        for obj in objects {
            offsets.push(pdf.len());
            pdf.extend_from_slice(obj);
        }
        let xref_pos = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for off in offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );

        let rendered = render_pdf_page(&pdf, 0, 640, None).expect("rotated cropped PDF should render");
        let img = image::load_from_memory(&rendered.png_bytes).expect("decode rotated PNG");
        assert_eq!((img.width(), img.height()), rendered.pixel_size);
        let ratio = img.width() as f32 / img.height() as f32;
        assert!((ratio - 2.0).abs() < 0.08, "expected ~2:1 rotated CropBox aspect, got {ratio}");
    }
}
