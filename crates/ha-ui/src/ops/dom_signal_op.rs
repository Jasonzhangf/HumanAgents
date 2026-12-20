//! Tier-0 Operator `O01 dom_signal_op`: Minimal Focus-Preserving DOM Patch & HTML Escaping Operator.
//!
//! Eliminates full-container `innerHTML` wipes on active inputs by emitting minimal `DomPatch`
//! instructions consumed by the WebAssembly DOM host.

/// Atomic DOM mutation instruction emitted by `crates/ha-ui` to the thin host executor.
/// Never touches active `<input>` selection unless `SetInputValue` is explicitly emitted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomPatch {
    ToggleClass {
        selector: String,
        class_name: String,
        enabled: bool,
    },
    SetInputValue {
        selector: String,
        value: String,
    },
}

/// Escapes untrusted text for safe HTML text-node / attribute interpolation.
#[inline(never)]
pub fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dom_patch_and_escape_html_are_minimal_and_safe() {
        let p = DomPatch::SetInputValue {
            selector: "#ha-composer-input".into(),
            value: String::new(),
        };
        assert!(matches!(p, DomPatch::SetInputValue { .. }));
        assert_eq!(
            escape_html("<script>alert(\"x\" & 'y')</script>"),
            "&lt;script&gt;alert(&quot;x&quot; &amp; &#39;y&#39;)&lt;/script&gt;"
        );
    }
}
