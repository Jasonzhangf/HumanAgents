use ha_config::CHIP_REGISTRY;
use ha_operators::shared_chips::{
    shared_clip_chars_with_suffix, shared_format_compact_tokens,
    shared_text_and_token_format_chip, shared_truncate_byte_tail, SharedChipPolicyTable,
    SharedTextFormatRequest,
};
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn wave9_backend_shared_text_and_token_format_chip_registered_and_pure() {
    let row = CHIP_REGISTRY
        .iter()
        .find(|r| r.chip_id == "SharedTextAndTokenFormatChip")
        .expect("missing SharedTextAndTokenFormatChip in @table:chips");
    assert_eq!(row.tier, "L1");
    assert_eq!(row.cold_policy, "SharedChipPolicyTable");
    assert!(std::mem::size_of::<SharedTextFormatRequest<'static>>() <= 64);

    let clipped = shared_text_and_token_format_chip()
        .run(
            &SharedChipPolicyTable,
            SharedTextFormatRequest::ClipHead {
                text: "一二三四五六七",
                max_chars: 5,
                suffix: "…",
            },
        )
        .expect("ClipHead");
    assert_eq!(clipped, "一二三四五…");
    assert_eq!(
        shared_clip_chars_with_suffix("abc", 5, "…"),
        ("abc".to_string(), false)
    );
    assert_eq!(shared_truncate_byte_tail(b"0123456789", 4), "6789");
    assert_eq!(shared_format_compact_tokens(2_500_000), "2.5M");
    assert_eq!(shared_format_compact_tokens(18_400), "18.4K");
    assert_eq!(shared_format_compact_tokens(950), "950");
}
