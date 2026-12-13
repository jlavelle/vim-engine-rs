//! Fast Unicode scalar (character) indexing helpers over UTF-8 `&str`.
//!
//! All public column coordinates in `vim-engine-rs` are Unicode scalar indices
//! (`0..=char_len(line)`), matching Vim's `charidx()` / `strchars()`.
//! On ASCII lines these helpers avoid UTF-8 decoding entirely.

#[inline]
pub fn char_len(s: &str) -> usize {
    if s.is_ascii() {
        return s.len();
    }
    s.as_bytes().iter().filter(|&&b| (b & 0xC0) != 0x80).count()
}

#[inline]
pub fn char_to_byte(s: &str, col: usize) -> usize {
    let bytes = s.as_bytes();
    let limit = col.min(bytes.len());
    if bytes[..limit].iter().all(|&b| b < 0x80) {
        return limit;
    }
    s.char_indices().nth(col).map_or(s.len(), |(i, _)| i)
}

#[inline]
pub fn byte_to_char(s: &str, byte_idx: usize) -> usize {
    let limit = byte_idx.min(s.len());
    let bytes = &s.as_bytes()[..limit];
    if bytes.iter().all(|&b| b < 0x80) {
        return limit;
    }
    bytes.iter().filter(|&&b| (b & 0xC0) != 0x80).count()
}

#[inline]
pub fn char_at(s: &str, col: usize) -> Option<char> {
    let b = char_to_byte(s, col);
    s[b..].chars().next()
}

#[inline]
pub fn slice_chars(s: &str, start_col: usize, end_col: usize) -> &str {
    if start_col >= end_col {
        return "";
    }
    let start_b = char_to_byte(s, start_col);
    let end_b = start_b + char_to_byte(&s[start_b..], end_col - start_col);
    &s[start_b..end_b]
}

#[inline]
pub fn slice_from_char(s: &str, start_col: usize) -> &str {
    let start_b = char_to_byte(s, start_col);
    &s[start_b..]
}

#[inline]
pub fn slice_to_char(s: &str, end_col: usize) -> &str {
    let end_b = char_to_byte(s, end_col);
    &s[..end_b]
}

#[inline]
pub fn is_printable_ascii(s: &str) -> bool {
    s.bytes().all(|b| (0x20..=0x7e).contains(&b))
}
