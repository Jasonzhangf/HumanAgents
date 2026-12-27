//! Whitebox regression test for `ContextTunables::tool_fold_cache_block_align_tokens`.
//! Linked to `BUG-proj-787818a8-0190`.

use ha_operators::bedrock_tunables_op::{clamp_bedrock_tunables, validate_bedrock_tunables_strict};
use ha_types::{BedrockTunables, ContextTunables};

#[test]
fn tool_fold_cache_block_align_defaults_to_8192_and_roundtrips_json() {
    let defaults = BedrockTunables::default();
    assert_eq!(defaults.context.tool_fold_cache_block_align_tokens, 8_192);
    assert_eq!(defaults.context.tool_fold_min_context_tokens, 60_000);

    let json = serde_json::to_value(&defaults.context).expect("serialize ContextTunables");
    assert_eq!(json["toolFoldCacheBlockAlignTokens"], 8_192);
    assert_eq!(json["toolFoldMinContextTokens"], 60_000);

    let legacy: ContextTunables =
        serde_json::from_str("{}").expect("legacy empty JSON must deserialize with defaults");
    assert_eq!(legacy.tool_fold_cache_block_align_tokens, 8_192);
    assert_eq!(legacy.tool_fold_min_context_tokens, 60_000);
}

#[test]
fn clamp_and_strict_validation_enforce_min_context_bounds() {
    let mut t = BedrockTunables::default();
    t.context.tool_fold_min_context_tokens = 0;
    assert_eq!(clamp_bedrock_tunables(t.clone()).context.tool_fold_min_context_tokens, 0);
    assert!(validate_bedrock_tunables_strict(&t).is_ok());

    for valid in [32_000usize, 60_000, 200_000] {
        t.context.tool_fold_min_context_tokens = valid;
        assert_eq!(
            clamp_bedrock_tunables(t.clone())
                .context
                .tool_fold_min_context_tokens,
            valid
        );
        assert!(validate_bedrock_tunables_strict(&t).is_ok());
    }

    t.context.tool_fold_min_context_tokens = 200_001;
    assert_eq!(
        clamp_bedrock_tunables(t.clone())
            .context
            .tool_fold_min_context_tokens,
        200_000
    );
    let errs = validate_bedrock_tunables_strict(&t).expect_err("200_001 must be rejected");
    assert!(
        errs.iter()
            .any(|e| e.contains("context.toolFoldMinContextTokens")),
        "unexpected validation errors: {errs:?}"
    );
}

#[test]
fn clamp_and_strict_validation_enforce_block_align_bounds() {
    let mut t = BedrockTunables::default();

    t.context.tool_fold_cache_block_align_tokens = 0;
    assert_eq!(
        clamp_bedrock_tunables(t.clone())
            .context
            .tool_fold_cache_block_align_tokens,
        0
    );
    assert!(validate_bedrock_tunables_strict(&t).is_ok());

    for valid in [128usize, 8_192, 65_536] {
        t.context.tool_fold_cache_block_align_tokens = valid;
        assert_eq!(
            clamp_bedrock_tunables(t.clone())
                .context
                .tool_fold_cache_block_align_tokens,
            valid
        );
        assert!(
            validate_bedrock_tunables_strict(&t).is_ok(),
            "expected valid align={valid}"
        );
    }

    t.context.tool_fold_cache_block_align_tokens = 65_537;
    assert_eq!(
        clamp_bedrock_tunables(t.clone())
            .context
            .tool_fold_cache_block_align_tokens,
        65_536
    );
    let errs = validate_bedrock_tunables_strict(&t).expect_err("65_537 must be rejected");
    assert!(
        errs.iter()
            .any(|e| e.contains("context.toolFoldCacheBlockAlignTokens")),
        "unexpected validation errors: {errs:?}"
    );
}
