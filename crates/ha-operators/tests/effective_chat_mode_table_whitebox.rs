use ha_operators::intake_op::{
    resolve_effective_chat_mode, ChatInputModeKind, EffectiveChatModeAction,
    CHAT_INPUT_MODE_TOKEN_TABLE, EFFECTIVE_CHAT_MODE_TABLE,
};
use ha_types::BusyInputMode;

#[test]
fn effective_chat_mode_table_is_complete_and_mutually_exclusive() {
    let input_kinds = [
        ChatInputModeKind::DefaultBusy,
        ChatInputModeKind::ExplicitSteer,
        ChatInputModeKind::ExplicitQueue,
        ChatInputModeKind::UnknownRaw,
    ];
    let busy_modes = [BusyInputMode::Steer, BusyInputMode::Queue];

    for is_replay in [false, true] {
        for is_fake in [false, true] {
            for input_kind in input_kinds {
                for default_busy in busy_modes {
                    let matched = appsdk_table_engine::find_rule(
                        EFFECTIVE_CHAT_MODE_TABLE,
                        |r| {
                            r.is_replay_cutoff.is_none_or(|v| v == is_replay)
                                && r.is_fake_provider.is_none_or(|v| v == is_fake)
                                && r.input_kind.is_none_or(|v| v == input_kind)
                                && r.default_busy_mode.is_none_or(|v| v == default_busy)
                        },
                    )
                    .expect("EFFECTIVE_CHAT_MODE_TABLE must not have overlapping matches")
                    .expect("EFFECTIVE_CHAT_MODE_TABLE must cover all combinations");

                    let expected = if is_replay || is_fake {
                        EffectiveChatModeAction::PassThroughRaw
                    } else {
                        match (input_kind, default_busy) {
                            (ChatInputModeKind::ExplicitSteer, _) => {
                                EffectiveChatModeAction::ForceSteer
                            }
                            (ChatInputModeKind::ExplicitQueue, _) => {
                                EffectiveChatModeAction::ForceQueue
                            }
                            (ChatInputModeKind::DefaultBusy, BusyInputMode::Steer) => {
                                EffectiveChatModeAction::ForceSteer
                            }
                            (ChatInputModeKind::DefaultBusy, BusyInputMode::Queue) => {
                                EffectiveChatModeAction::ForceQueue
                            }
                            (ChatInputModeKind::UnknownRaw, _) => {
                                EffectiveChatModeAction::PassThroughRaw
                            }
                        }
                    };
                    assert_eq!(matched.action, expected);
                }
            }
        }
    }
}

#[test]
fn resolve_effective_chat_mode_cartesian_product() {
    assert!(!CHAT_INPUT_MODE_TOKEN_TABLE.is_empty());

    let raw_modes = [
        None,
        Some(""),
        Some("   "),
        Some("auto"),
        Some("AUTO"),
        Some("classify"),
        Some("flush"),
        Some("steer"),
        Some("STEER"),
        Some("queue"),
        Some("QUEUE"),
        Some("custom_invalid"),
    ];
    let busy_modes = [BusyInputMode::Steer, BusyInputMode::Queue];

    for is_replay in [false, true] {
        for is_fake in [false, true] {
            for raw_mode in raw_modes {
                for default_busy in busy_modes {
                    let actual =
                        resolve_effective_chat_mode(raw_mode, is_replay, is_fake, default_busy);
                    let expected = if is_replay || is_fake {
                        raw_mode.map(ToString::to_string)
                    } else {
                        let trimmed = raw_mode.map(str::trim).unwrap_or("");
                        if trimmed.eq_ignore_ascii_case("steer") {
                            Some("steer".to_string())
                        } else if trimmed.eq_ignore_ascii_case("queue") {
                            Some("queue".to_string())
                        } else if trimmed.is_empty()
                            || trimmed.eq_ignore_ascii_case("auto")
                            || trimmed.eq_ignore_ascii_case("classify")
                            || trimmed.eq_ignore_ascii_case("flush")
                        {
                            Some(
                                match default_busy {
                                    BusyInputMode::Queue => "queue",
                                    BusyInputMode::Steer => "steer",
                                }
                                .to_string(),
                            )
                        } else {
                            raw_mode.map(ToString::to_string)
                        }
                    };
                    assert_eq!(
                        actual, expected,
                        "mismatch for replay={is_replay} fake={is_fake} raw={raw_mode:?} default={default_busy:?}"
                    );
                }
            }
        }
    }
}
