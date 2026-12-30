//! Whitebox regression tests for BUG-proj-787818a8-0237:
//! 1. `checkpoint.op` L1 tool schema frames `action="save"` as saving stage progress & compacting
//!    live context (zero `"handoff"` or `"Rollback why"` misdirection), and explicitly guides
//!    zero-extra-LLM `DirectSaveAndReset` fields (`title`, `conclusion`, `verifiedFacts`, `nextGoal`).
//! 2. `PROACTIVE_PACING_WATERMARK_TABLE` triggers proactive stage-progress saving on large windows
//!    (`>= 200K`) starting at `<= 25K` tokens (`22_000`) instead of waiting until `35K`.
//! 3. Zero-branch `evaluate_unsaved_progress_pacing_hint` emits `<checkpoint-pacing-hint>` across
//!    all three trigger tiers (`phase_shift`, `unsaved_reads`, `unsaved_steps`), enforces cooldown
//!    anti-spam, masks read-only roles (`can_proactive_save == false`), and clears cleanly upon
//!    `checkpoint.op(action="save"|"load"|"rollback")`.

use ha_config::RoleSurfaceMask;
use ha_operators::fsm::repeat_tool_guard_op::{
    evaluate_proactive_compaction_nudge, evaluate_unsaved_progress_pacing_hint,
    ContextWatermarkTelemetry, UnsavedProgressPacingInput, UnsavedProgressPacingState,
    PROACTIVE_PACING_GENTLE_TOKENS,
};
use ha_operators::tool_ops::core_tool_definitions_for_mask;

#[test]
fn checkpoint_op_l1_schema_frames_save_as_stage_progress_without_handoff_or_rollback_why() {
    for mask in [
        RoleSurfaceMask::EXPLICIT,
        RoleSurfaceMask::IMPLICIT,
        RoleSurfaceMask::SUB_WORKER,
        RoleSurfaceMask::TECH_MASTER,
    ] {
        let defs = core_tool_definitions_for_mask(mask);
        let def = defs
            .iter()
            .find(|d| d.name == "checkpoint.op")
            .expect("checkpoint.op wire tool definition");
        let desc_lower = def.description.to_ascii_lowercase();
        assert!(
            desc_lower.contains("save stage progress") || desc_lower.contains("save progress"),
            "checkpoint.op L1 description must frame save as saving stage progress, got: {}",
            def.description
        );
        assert!(
            !desc_lower.contains("handoff"),
            "checkpoint.op L1 description must NOT mislabel progress saving as handoff, got: {}",
            def.description
        );

        let props = def.parameters["properties"].as_object().expect("properties");
        let action_desc = props
            .get("action")
            .and_then(|v| v.get("description"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(
            action_desc.to_ascii_lowercase().contains("progress")
                && !action_desc.to_ascii_lowercase().contains("handoff"),
            "checkpoint.op `action` param must describe progress saving instead of `save=handoff`, got: {action_desc}"
        );

        let reason_desc = props
            .get("reason")
            .and_then(|v| v.get("description"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(
            !reason_desc.to_ascii_lowercase().contains("rollback why"),
            "checkpoint.op `reason` param must NOT say `Rollback why` (which deters save), got: {reason_desc}"
        );
    }
    assert!(
        PROACTIVE_PACING_GENTLE_TOKENS <= 25_000,
        "large-window proactive pacing gentle token threshold must fire by <=25K tokens, got {PROACTIVE_PACING_GENTLE_TOKENS}"
    );
    let large_win_nudge = evaluate_proactive_compaction_nudge(
        ContextWatermarkTelemetry {
            estimated_tokens: 23_000,
            window_tokens: 262_144,
            auto_rotate_percent: 75,
            can_proactive_save: true,
        },
        None,
        6,
    )
    .expect("23K tokens on 262K window must emit proactive stage-progress nudge");
    assert!(
        large_win_nudge.contains("保存阶段进度"),
        "large-window nudge must say 保存阶段进度, got: {large_win_nudge}"
    );
}

#[test]
fn unsaved_progress_pacing_hint_fires_on_phase_shift_heavy_reads_long_span_and_resets_on_save() {
    // 1. Read -> Write phase shift (>=4 steps, >=12K read chars, write_file / swarm.spawn)
    let mut st = UnsavedProgressPacingState::default();
    for _ in 0..3 {
        assert!(
            evaluate_unsaved_progress_pacing_hint(
                &mut st,
                UnsavedProgressPacingInput {
                    operation: "read_file",
                    action: None,
                    tool_ok: true,
                    output_chars: 4_500,
                    can_proactive_save: true,
                    estimated_tokens: 14_000,
                },
            )
            .is_none(),
            "first 3 read steps should not spam pacing hint"
        );
    }
    let phase_hint = evaluate_unsaved_progress_pacing_hint(
        &mut st,
        UnsavedProgressPacingInput {
            operation: "write_file",
            action: None,
            tool_ok: true,
            output_chars: 80,
            can_proactive_save: true,
            estimated_tokens: 15_000,
        },
    )
    .expect("4th step write_file after 13.5K read chars must emit phase_shift pacing hint");
    assert!(phase_hint.contains("<checkpoint-pacing-hint trigger=\"phase_shift\""));
    assert!(phase_hint.contains("保存阶段进度"));
    assert!(phase_hint.contains("非跨 Agent 交接"));

    // Cooldown suppresses duplicate hints for the next 3 steps (steps 5, 6, 7).
    for _ in 0..3 {
        assert!(
            evaluate_unsaved_progress_pacing_hint(
                &mut st,
                UnsavedProgressPacingInput {
                    operation: "edit_file",
                    action: None,
                    tool_ok: true,
                    output_chars: 60,
                    can_proactive_save: true,
                    estimated_tokens: 16_000,
                },
            )
            .is_none(),
            "cooldown must suppress consecutive pacing hints"
        );
    }

    // `checkpoint.op(action="save")` resets counters & cooldown immediately.
    assert!(
        evaluate_unsaved_progress_pacing_hint(
            &mut st,
            UnsavedProgressPacingInput {
                operation: "checkpoint.op",
                action: Some("save"),
                tool_ok: true,
                output_chars: 200,
                can_proactive_save: true,
                estimated_tokens: 8_000,
            },
        )
        .is_none()
    );
    assert_eq!(st.steps_since_save, 0);
    assert_eq!(st.read_chars_since_save, 0);
    assert_eq!(st.last_hint_step, 0);

    // 2. Heavy unsaved read volume (>=5 steps, >=20K read chars without writes)
    let mut read_st = UnsavedProgressPacingState::default();
    for step_idx in 1..=5 {
        let hint = evaluate_unsaved_progress_pacing_hint(
            &mut read_st,
            UnsavedProgressPacingInput {
                operation: "fs.op",
                action: Some("read_batch"),
                tool_ok: true,
                output_chars: 4_500,
                can_proactive_save: true,
                estimated_tokens: 16_000,
            },
        );
        if step_idx < 5 {
            assert!(hint.is_none());
        } else {
            let h = hint.expect("5th heavy read step (22.5K chars) must emit unsaved_reads hint");
            assert!(h.contains("<checkpoint-pacing-hint trigger=\"unsaved_reads\""));
        }
    }

    // 3. Read-only roles (`can_proactive_save == false`) NEVER receive `<checkpoint-pacing-hint>`.
    let mut ro_st = UnsavedProgressPacingState::default();
    for _ in 0..8 {
        assert!(
            evaluate_unsaved_progress_pacing_hint(
                &mut ro_st,
                UnsavedProgressPacingInput {
                    operation: "read_file",
                    action: None,
                    tool_ok: true,
                    output_chars: 8_000,
                    can_proactive_save: false,
                    estimated_tokens: 45_000,
                },
            )
            .is_none(),
            "read-only roles without checkpoint.save permission must never be nudged to save"
        );
    }

    // 4. Long unsaved step span (>=12 steps & >=20K estimated tokens even with small read outputs)
    let mut span_st = UnsavedProgressPacingState::default();
    for step_idx in 1..=12 {
        let hint = evaluate_unsaved_progress_pacing_hint(
            &mut span_st,
            UnsavedProgressPacingInput {
                operation: "code.op",
                action: Some("symbols"),
                tool_ok: true,
                output_chars: 500,
                can_proactive_save: true,
                estimated_tokens: 21_000,
            },
        );
        if step_idx < 12 {
            assert!(hint.is_none());
        } else {
            let h = hint.expect("12th unsaved step at 21K tokens must emit unsaved_steps hint");
            assert!(h.contains("<checkpoint-pacing-hint trigger=\"unsaved_steps\""));
        }
    }
}
