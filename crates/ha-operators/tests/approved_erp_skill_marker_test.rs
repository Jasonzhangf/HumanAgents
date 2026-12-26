use ha_operators::memory_lifecycle_op::upsert_erp_skill_markdown_section;

const MARKER: &str = "<!-- ha:approved-erp-updates -->";

#[test]
fn upsert_erp_skill_adds_standalone_marker_after_inline_mention() {
    let existing = "---\nname: memory-curation\n---\n规则写入 `SKILL.md` 的 `<!-- ha:approved-erp-updates -->` 保护区。\n";
    let updated = upsert_erp_skill_markdown_section(
        Some(existing),
        "memory-curation",
        MARKER,
        "mem-1",
        "Rule title",
        "Rule content",
    )
    .expect("new memory block should be appended");
    let marker_lines = updated.lines().filter(|line| line.trim() == MARKER).count();
    assert_eq!(marker_lines, 1, "must add a standalone protected section marker: {updated}");
    assert_eq!(updated.matches("<!-- mem:mem-1 -->").count(), 1);
    assert!(updated.contains("### Rule title\n\nRule content"));
    let again = upsert_erp_skill_markdown_section(
        Some(&updated),
        "memory-curation",
        MARKER,
        "mem-1",
        "Rule title",
        "Rule content",
    );
    assert!(again.is_none(), "same mem id must be idempotent");
}
