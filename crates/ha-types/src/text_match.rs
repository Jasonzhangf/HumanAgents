//! Shared small text predicates used across crates.

/// True when `value` starts with any prefix in `prefixes`.
pub fn starts_with_any(value: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|prefix| value.starts_with(prefix))
}

/// True when `value` contains any needle in `needles`, ASCII case-insensitively.
pub fn contains_any_ascii_ci(value: &str, needles: &[&str]) -> bool {
    let lower = value.to_ascii_lowercase();
    needles.iter().any(|needle| lower.contains(needle))
}

/// True when a base URL targets the local loopback host.
pub fn is_loopback_base_url(base_url: &str) -> bool {
    const LOOPBACK_PREFIXES: &[&str] = &[
        "http://127.0.0.1",
        "https://127.0.0.1",
        "http://localhost",
        "https://localhost",
        "http://[::1]",
        "https://[::1]",
    ];
    let lower = base_url.trim().to_ascii_lowercase();
    starts_with_any(&lower, LOOPBACK_PREFIXES)
}
