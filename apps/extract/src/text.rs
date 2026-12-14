// Shared text handling: budgets and chunking at character boundaries.
use crate::{CHUNK_BYTES, MAX_CHARS, MAX_TEXT_BYTES, Unit};

/// Counts what has been kept so far against the per-file text budget.
#[derive(Default, Debug)]
pub struct Budget {
    pub chars: usize,
    pub bytes: usize,
}

impl Budget {
    /// Takes as much of `text` as still fits; returns the kept part and
    /// whether anything had to be cut.
    pub fn take<'a>(&mut self, text: &'a str) -> (&'a str, bool) {
        let mut end = 0;
        for (i, c) in text.char_indices() {
            if self.chars + 1 > MAX_CHARS || self.bytes + i + c.len_utf8() > MAX_TEXT_BYTES {
                let kept = &text[..end];
                self.bytes += kept.len();
                return (kept, true);
            }
            self.chars += 1;
            end = i + c.len_utf8();
        }
        self.bytes += text.len();
        (text, false)
    }

    pub fn full(&self) -> bool {
        self.chars >= MAX_CHARS || self.bytes >= MAX_TEXT_BYTES
    }
}

/// Cuts `text` to at most `max` characters.
pub fn cap_chars(text: &str, max: usize) -> (&str, bool) {
    match text.char_indices().nth(max) {
        Some((i, _)) => (&text[..i], true),
        None => (text, false),
    }
}

/// Splits `text` into pieces of at most CHUNK_BYTES, at a line break when one
/// is near the end of the piece, else at a character boundary.
pub fn chunks(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while rest.len() > CHUNK_BYTES {
        let mut cut = CHUNK_BYTES;
        while !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        if let Some(nl) = rest[..cut].rfind('\n')
            && nl > CHUNK_BYTES / 2
        {
            cut = nl + 1;
        }
        out.push(&rest[..cut]);
        rest = &rest[cut..];
    }
    if !rest.trim().is_empty() {
        out.push(rest);
    }
    out
}

/// Text that holds no letters, digits or symbols is treated as no text.
pub fn has_text(text: &str) -> bool {
    text.chars().any(|c| !c.is_whitespace() && !c.is_control())
}

pub fn push_chunks(units: &mut Vec<Unit>, locator: serde_json::Value, text: &str) {
    for piece in chunks(text) {
        units.push(Unit {
            locator: locator.clone(),
            text: piece.to_owned(),
        });
    }
}
