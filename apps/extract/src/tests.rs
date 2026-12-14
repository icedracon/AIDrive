use crate::sheet::column_name;
use crate::text::{Budget, cap_chars, chunks, has_text};
use crate::{CHUNK_BYTES, Kind, MAX_CHARS, sniff};

#[test]
fn the_format_comes_from_the_bytes() {
    assert_eq!(sniff(b"%PDF-1.7\n"), Kind::Pdf);
    assert_eq!(sniff(b"PK\x03\x04rest"), Kind::Xlsx);
    assert_eq!(sniff(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1"), Kind::Encrypted);
    assert_eq!(sniff(b"<svg"), Kind::Other);
    assert_eq!(sniff(b""), Kind::Other);
}

#[test]
fn chunks_stay_under_8_kib_and_split_on_characters() {
    let armenian = "Բարեւ ".repeat(3000);
    let parts = chunks(&armenian);
    assert!(parts.len() > 1);
    assert!(parts.iter().all(|p| p.len() <= CHUNK_BYTES));
    assert_eq!(parts.concat(), armenian, "nothing lost or doubled");
    let lines = "line of text\n".repeat(2000);
    let parts = chunks(&lines);
    assert!(parts[0].ends_with('\n'), "a cut prefers a line break");
    assert!(chunks("   \n ").is_empty(), "blank text makes no chunk");
}

#[test]
fn the_file_budget_stops_at_one_million_characters() {
    let mut budget = Budget::default();
    let block = "a".repeat(400_000);
    assert_eq!(budget.take(&block), (block.as_str(), false));
    assert_eq!(budget.take(&block), (block.as_str(), false));
    let (kept, cut) = budget.take(&block);
    assert!(cut);
    assert_eq!(kept.len(), MAX_CHARS - 800_000);
    assert!(budget.full());
    assert_eq!(budget.take("more"), ("", true));
}

#[test]
fn the_file_budget_also_stops_at_2_mib_of_utf8() {
    let mut budget = Budget::default();
    let wide = "€".repeat(400_000); // 3 bytes each: 1.2 MB, far below a million characters
    assert!(!budget.take(&wide).1);
    let (kept, cut) = budget.take(&wide);
    assert!(cut);
    let limit = 2 * 1024 * 1024;
    assert!(
        budget.bytes <= limit && budget.bytes > limit - 3,
        "{}",
        budget.bytes
    );
    assert!(budget.chars < MAX_CHARS, "stopped by bytes, not characters");
    assert!(kept.is_char_boundary(kept.len()));
}

#[test]
fn small_helpers() {
    assert_eq!(cap_chars("ԱԲԳԴ", 2), ("ԱԲ", true));
    assert_eq!(cap_chars("ab", 5), ("ab", false));
    assert!(!has_text(" \t\n\u{c}"));
    assert!(has_text(" x "));
    assert_eq!(
        (
            column_name(0),
            column_name(25),
            column_name(26),
            column_name(27),
            column_name(701),
            column_name(702)
        ),
        (
            "A".into(),
            "Z".into(),
            "AA".into(),
            "AB".into(),
            "ZZ".into(),
            "AAA".into()
        )
    );
}
