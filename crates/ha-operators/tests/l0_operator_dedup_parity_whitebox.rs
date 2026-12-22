//! Focused parity tests for the batch-D L0 operator deduplication.
//!
//! These tests pin behavior equivalence between the handwritten parse chains
//! replaced in this batch and the AppSDK L0 operators they now delegate to:
//! - `parse_gate::first_non_empty`  ↔ `opt.map(str::trim).filter(|s| !s.is_empty())`
//! - `parse_gate::truncate_chars(.., "")` ↔ `text.chars().take(n).collect::<String>()`
//!
//! The replacement uses an empty truncation suffix so the emitted string is
//! byte-for-byte identical to the old handwritten take/collect truncation.

use pipeline_runtime::operators::parse_gate;

/// Handwritten baseline kept side-by-side to prove `first_non_empty` parity.
fn legacy_first_non_empty(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
}

#[test]
fn first_non_empty_matches_legacy_trim_filter_across_cases() {
    let cases: &[Option<&str>] = &[
        None,
        Some(""),
        Some("   "),
        Some("\t\n"),
        Some("  alpha "),
        Some("beta"),
        Some("  gamma delta  "),
        Some("  你好世界 "),
    ];

    for &opt in cases {
        let expected = legacy_first_non_empty(opt);
        let actual = parse_gate::first_non_empty(&[opt]);
        assert_eq!(actual, expected, "first_non_empty diverged for input {opt:?}");
    }
}

/// Handwritten baseline kept side-by-side to prove `truncate_chars` parity.
fn legacy_truncate(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect::<String>()
}

#[test]
fn truncate_chars_matches_legacy_take_collect_across_cases() {
    let cases: &[(&str, usize)] = &[
        ("", 10),
        ("a", 1),
        ("ab", 1),
        ("ab", 2),
        ("abcdef", 3),
        ("abcdef", 10),
        ("你好世界", 2),
        ("你好世界", 10),
        ("emoji 😀 笑脸", 3),
    ];

    for &(text, max) in cases {
        let expected = legacy_truncate(text, max);
        let (actual, _was_truncated) = parse_gate::truncate_chars(text, max, "");
        assert_eq!(actual, expected, "truncate_chars diverged for {text:?}@{max}");
    }
}

#[test]
fn truncate_chars_reports_truncation_only_when_over_limit() {
    // Under/at limit: unchanged text, not flagged.
    let (out, truncated) = parse_gate::truncate_chars("ab", 2, "");
    assert_eq!(out, "ab");
    assert!(!truncated);

    // Over limit: first n chars, flagged.
    let (out, truncated) = parse_gate::truncate_chars("abcdef", 3, "");
    assert_eq!(out, "abc");
    assert!(truncated);
}
