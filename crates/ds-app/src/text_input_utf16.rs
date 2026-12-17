//! UTF-8 / UTF-16 offset conversion and Unicode word/char boundary helpers for [`TextInput`].

use std::ops::Range;

/// Clamps `idx` to `s.len()` and snaps backward to a valid UTF-8 character boundary.
#[must_use]
pub fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Clamps and orders a byte `range` so both bounds lie on valid UTF-8 boundaries with `start <= end`.
#[must_use]
pub fn clamp_byte_range(s: &str, range: Range<usize>) -> Range<usize> {
    let start = clamp_char_boundary(s, range.start);
    let end = clamp_char_boundary(s, range.end).max(start);
    start..end
}

/// Converts a UTF-8 byte offset into a UTF-16 code unit offset (for GPUI `EntityInputHandler`).
#[must_use]
pub fn byte_to_utf16(s: &str, byte_offset: usize) -> usize {
    let clamped = clamp_char_boundary(s, byte_offset);
    s[..clamped].encode_utf16().count()
}

/// Converts a UTF-16 code unit offset into a clamped UTF-8 byte offset.
#[must_use]
pub fn utf16_to_byte(s: &str, utf16_offset: usize) -> usize {
    let mut u16_count = 0usize;
    for (idx, ch) in s.char_indices() {
        if u16_count >= utf16_offset {
            return idx;
        }
        u16_count += ch.len_utf16();
    }
    s.len()
}

/// Steps backward one full Unicode scalar value from `idx`.
#[must_use]
pub fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let clamped = clamp_char_boundary(s, idx);
    s[..clamped].char_indices().next_back().map_or(0, |(i, _)| i)
}

/// Steps forward one full Unicode scalar value from `idx`.
#[must_use]
pub fn next_char_boundary(s: &str, idx: usize) -> usize {
    let clamped = clamp_char_boundary(s, idx);
    s[clamped..]
        .chars()
        .next()
        .map_or(s.len(), |c| clamped + c.len_utf8())
}

/// Moves backward to the start of the previous word.
#[must_use]
pub fn prev_word_boundary(s: &str, idx: usize) -> usize {
    let mut i = prev_char_boundary(s, idx);
    while i > 0 && s[..i].chars().next_back().is_some_and(char::is_whitespace) {
        i = prev_char_boundary(s, i);
    }
    while i > 0 && !s[..i].chars().next_back().is_some_and(char::is_whitespace) {
        i = prev_char_boundary(s, i);
    }
    i
}

/// Moves forward to the end of the next word.
#[must_use]
pub fn next_word_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    while i < s.len() && !s[i..].chars().next().is_some_and(char::is_whitespace) {
        i = next_char_boundary(s, i);
    }
    while i < s.len() && s[i..].chars().next().is_some_and(char::is_whitespace) {
        i = next_char_boundary(s, i);
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mid_utf8_offsets_snap_safely_without_panicking() {
        let s = "你好世界🚀";
        assert_eq!(clamp_char_boundary(s, 0), 0);
        assert_eq!(clamp_char_boundary(s, 1), 0);
        assert_eq!(clamp_char_boundary(s, 2), 0);
        assert_eq!(clamp_char_boundary(s, 4), 3);
        assert_eq!(clamp_char_boundary(s, 14), 12);
        assert_eq!(clamp_char_boundary(s, 999), s.len());
        #[allow(clippy::reversed_empty_ranges)]
        let rev = 8..4;
        assert_eq!(clamp_byte_range(s, rev), 6..6);
        assert_eq!(clamp_byte_range(s, 1..7), 0..6);
        for off in 0..=s.len() + 4 {
            let _ = byte_to_utf16(s, off);
            let p = prev_char_boundary(s, off);
            let n = next_char_boundary(s, off);
            let pw = prev_word_boundary(s, off);
            let nw = next_word_boundary(s, off);
            assert!(s.is_char_boundary(p));
            assert!(s.is_char_boundary(n));
            assert!(s.is_char_boundary(pw));
            assert!(s.is_char_boundary(nw));
        }
    }
}
