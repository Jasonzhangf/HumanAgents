//! Pure Zero-IO Ontology-Bound FSM & Policy Operator for TechMaster Self-Evolution.
//!
//! Covers:
//! 1. Lifecycle FSM (`Base | Confirmed | Verifying | RolledBack`) bound to Ontology object
//!    `TechMasterEvolution` via `declare_ontology_transitions!`.
//! 2. Pre-promote admission gate (`TECH_MASTER_PROMOTE_GATE_TABLE`).
//! 3. 30-minute dead-man's-switch watchdog policy (`TECH_MASTER_WATCHDOG_TABLE`).
//! 4. Daily 02:00 Asia/Shanghai retrospective gate (`TECH_MASTER_RETROSPECTIVE_GATE_TABLE`).
//! 5. Zero-IO candidate validators (size caps, L0 immutability guards, skill frontmatter,
//!    safe filenames, anti-test-deletion), deterministic SHA-256 manifest digest, prompt
//!    overlay formatter, and mandatory boot-time upgrade-history briefing formatter.

use super::table_engine::{
    declare_ontology_transitions, ontology_evaluate_transition, TransitionRule,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const TECH_MASTER_BASE_VERSION: &str = "base";
pub const TECH_MASTER_DEFAULT_VERIFY_WINDOW_SECS: u64 = 1800; // 30 minutes
pub const TECH_MASTER_MAX_SYSTEM_OVERLAY_BYTES: usize = 16_384;
pub const TECH_MASTER_MAX_ROLE_OVERLAY_BYTES: usize = 16_384;
pub const TECH_MASTER_MAX_COMBINED_OVERLAY_BYTES: usize = 24_576;
pub const TECH_MASTER_MAX_SKILL_BYTES: usize = 32_768;
pub const TECH_MASTER_MAX_TEST_BYTES: usize = 65_536;
pub const TECH_MASTER_RETROSPECTIVE_HOUR_CST: u32 = 2;
pub const TECH_MASTER_VERIFY_TIMEOUT_REASON: &str = "verify_timeout_30m";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionStatus {
    Base,
    Confirmed,
    Verifying,
    RolledBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionOp {
    Promote,
    Confirm,
    SelfRollback,
    VerifyTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionHistoryEventKind {
    Staged,
    Promoted,
    Confirmed,
    RolledBack,
    VerifyTimeoutRollback,
    RetrospectiveRecorded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvolutionLifecycleState {
    pub active_version: String,
    pub last_known_good: String,
    pub status: EvolutionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promoted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_deadline_at: Option<String>,
    pub verify_window_secs: u64,
    pub next_version_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_retrospective_date: Option<String>,
    pub updated_at: String,
}

impl EvolutionLifecycleState {
    pub fn initial(now_rfc3339: impl Into<String>) -> Self {
        Self {
            active_version: TECH_MASTER_BASE_VERSION.to_string(),
            last_known_good: TECH_MASTER_BASE_VERSION.to_string(),
            status: EvolutionStatus::Base,
            pending_version: None,
            promoted_at: None,
            verify_deadline_at: None,
            verify_window_secs: TECH_MASTER_DEFAULT_VERIFY_WINDOW_SECS,
            next_version_seq: 1,
            last_retrospective_date: None,
            updated_at: now_rfc3339.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvolutionHistoryEntry {
    pub seq: u64,
    pub ts: String,
    pub kind: EvolutionHistoryEventKind,
    pub version: String,
    pub from_version: String,
    pub to_version: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests_passed: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests_total: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_trigger: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvolutionContentBundle {
    #[serde(default)]
    pub system_prompt_overlay: String,
    #[serde(default)]
    pub role_prompt_overlay: String,
    #[serde(default)]
    pub skills: BTreeMap<String, String>,
    #[serde(default)]
    pub tests: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvolutionCandidateManifest {
    pub version: String,
    pub parent_version: String,
    pub created_at: String,
    pub reason: String,
    pub candidate_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_test_removal_reason: Option<String>,
    pub skill_names: Vec<String>,
    pub test_names: Vec<String>,
    pub system_overlay_bytes: usize,
    pub role_overlay_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvolutionTestCaseReceipt {
    pub name: String,
    pub passed: bool,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub stdout_tail: String,
    pub stderr_tail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvolutionTestEvidence {
    pub version: String,
    pub candidate_digest: String,
    pub executed_at: String,
    pub l0_invariants_passed: bool,
    pub tests_passed: usize,
    pub tests_total: usize,
    pub cases: Vec<EvolutionTestCaseReceipt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvolutionPromoteGuardFacts {
    pub has_candidate: bool,
    pub not_already_verifying: bool,
    pub l0_invariants_passed: bool,
    pub digest_matches_candidate: bool,
    pub tests_non_empty: bool,
    pub tests_all_passed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvolutionConfirmGuardFacts {
    pub version_matches_active: bool,
    pub within_deadline: bool,
    pub has_evidence: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvolutionRollbackGuardFacts {
    pub has_valid_target: bool,
    pub target_differs_from_active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvolutionWatchdogAction {
    AutoRollbackTimeout,
    Noop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DailyRetrospectiveDecision {
    TriggerRetrospective,
    Skip,
}

// @table:transitions object=TechMasterEvolution module=tech_master_evolution_fsm_op initial=Base
pub(crate) const TECH_MASTER_EVOLUTION_TRANSITIONS: &[TransitionRule<EvolutionStatus, EvolutionOp>] = &[
    TransitionRule::new(EvolutionStatus::Base, EvolutionOp::Promote, EvolutionStatus::Verifying),
    TransitionRule::new(EvolutionStatus::Confirmed, EvolutionOp::Promote, EvolutionStatus::Verifying),
    TransitionRule::new(EvolutionStatus::RolledBack, EvolutionOp::Promote, EvolutionStatus::Verifying),
    TransitionRule::new(EvolutionStatus::Verifying, EvolutionOp::Confirm, EvolutionStatus::Confirmed),
    TransitionRule::new(EvolutionStatus::Verifying, EvolutionOp::SelfRollback, EvolutionStatus::RolledBack),
    TransitionRule::new(EvolutionStatus::Verifying, EvolutionOp::VerifyTimeout, EvolutionStatus::RolledBack),
    TransitionRule::new(EvolutionStatus::Confirmed, EvolutionOp::SelfRollback, EvolutionStatus::RolledBack),
];

declare_ontology_transitions!(
    pub(crate) fn tech_master_evolution_transitions(
        "TechMasterEvolution",
        TECH_MASTER_EVOLUTION_TRANSITIONS: TransitionRule<EvolutionStatus, EvolutionOp>
    )
);

fn evolution_deny_reason(status: EvolutionStatus, op: EvolutionOp) -> &'static str {
    match (status, op) {
        (EvolutionStatus::Verifying, EvolutionOp::Promote) => {
            "已有升级版本处于 30 分钟验证窗口（verifying），必须先 confirm 或 rollback 后才能发起下一次 promote"
        }
        (EvolutionStatus::Base, EvolutionOp::Confirm)
        | (EvolutionStatus::Confirmed, EvolutionOp::Confirm)
        | (EvolutionStatus::RolledBack, EvolutionOp::Confirm) => {
            "当前没有处于验证窗口（verifying）的升级版本，无法 confirm"
        }
        (EvolutionStatus::Base, EvolutionOp::SelfRollback)
        | (EvolutionStatus::RolledBack, EvolutionOp::SelfRollback) => {
            "当前未运行已升级版本，无需回退"
        }
        (_, EvolutionOp::VerifyTimeout) => "当前未处于验证窗口（verifying），不触发超时回退",
        _ => "当前状态不允许执行该 TechMaster 进化操作",
    }
}

pub fn evaluate_tech_master_evolution_transition(
    status: EvolutionStatus,
    op: EvolutionOp,
) -> Result<EvolutionStatus, String> {
    ontology_evaluate_transition(
        tech_master_evolution_transitions(),
        status,
        op,
        &(),
        evolution_deny_reason,
    )
}

#[derive(Debug, Clone, Copy)]
pub struct EvolutionPromoteGateRule {
    pub id: &'static str,
    pub not_already_verifying: Option<bool>,
    pub has_candidate: Option<bool>,
    pub l0_invariants_passed: Option<bool>,
    pub digest_matches_candidate: Option<bool>,
    pub tests_non_empty: Option<bool>,
    pub tests_all_passed: Option<bool>,
    pub allow: bool,
    pub reason: &'static str,
}

// @table:decisions object=TechMasterEvolutionPromoteGate module=tech_master_evolution_fsm_op
pub const TECH_MASTER_PROMOTE_GATE_TABLE: &[EvolutionPromoteGateRule] = &[
    EvolutionPromoteGateRule {
        id: "reject_verifying_lock",
        not_already_verifying: Some(false),
        has_candidate: None,
        l0_invariants_passed: None,
        digest_matches_candidate: None,
        tests_non_empty: None,
        tests_all_passed: None,
        allow: false,
        reason: "升级冲突锁生效：当前已有版本处于 30 分钟 verifying 观察期",
    },
    EvolutionPromoteGateRule {
        id: "reject_missing_candidate",
        not_already_verifying: Some(true),
        has_candidate: Some(false),
        l0_invariants_passed: None,
        digest_matches_candidate: None,
        tests_non_empty: None,
        tests_all_passed: None,
        allow: false,
        reason: "未找到待升级的候选版本",
    },
    EvolutionPromoteGateRule {
        id: "reject_l0_invariant",
        not_already_verifying: Some(true),
        has_candidate: Some(true),
        l0_invariants_passed: Some(false),
        digest_matches_candidate: None,
        tests_non_empty: None,
        tests_all_passed: None,
        allow: false,
        reason: "候选版本未通过 L0 不可变基线校验",
    },
    EvolutionPromoteGateRule {
        id: "reject_digest_mismatch",
        not_already_verifying: Some(true),
        has_candidate: Some(true),
        l0_invariants_passed: Some(true),
        digest_matches_candidate: Some(false),
        tests_non_empty: None,
        tests_all_passed: None,
        allow: false,
        reason: "测试证据哈希与候选版本摘要不一致，请重新执行测试后再 promote",
    },
    EvolutionPromoteGateRule {
        id: "reject_missing_tests",
        not_already_verifying: Some(true),
        has_candidate: Some(true),
        l0_invariants_passed: Some(true),
        digest_matches_candidate: Some(true),
        tests_non_empty: Some(false),
        tests_all_passed: None,
        allow: false,
        reason: "promote 前必须先编写并提交可执行验证测试（tests 不能为空）",
    },
    EvolutionPromoteGateRule {
        id: "reject_failed_tests",
        not_already_verifying: Some(true),
        has_candidate: Some(true),
        l0_invariants_passed: Some(true),
        digest_matches_candidate: Some(true),
        tests_non_empty: Some(true),
        tests_all_passed: Some(false),
        allow: false,
        reason: "候选版本测试未全部通过，拒绝 promote",
    },
    EvolutionPromoteGateRule {
        id: "allow_promote",
        not_already_verifying: Some(true),
        has_candidate: Some(true),
        l0_invariants_passed: Some(true),
        digest_matches_candidate: Some(true),
        tests_non_empty: Some(true),
        tests_all_passed: Some(true),
        allow: true,
        reason: "all promote gates passed",
    },
];

pub fn evaluate_tech_master_promote_gate(facts: EvolutionPromoteGuardFacts) -> Result<(), String> {
    let m = |rule_val: Option<bool>, actual: bool| rule_val.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(TECH_MASTER_PROMOTE_GATE_TABLE, |r| {
        m(r.not_already_verifying, facts.not_already_verifying)
            && m(r.has_candidate, facts.has_candidate)
            && m(r.l0_invariants_passed, facts.l0_invariants_passed)
            && m(r.digest_matches_candidate, facts.digest_matches_candidate)
            && m(r.tests_non_empty, facts.tests_non_empty)
            && m(r.tests_all_passed, facts.tests_all_passed)
    })
    .map_err(|code| format!("TECH_MASTER_PROMOTE_GATE_TABLE conflict: {code}"))?
    .ok_or_else(|| "TECH_MASTER_PROMOTE_GATE_TABLE matched no rule".to_string())?;
    if rule.allow {
        Ok(())
    } else {
        Err(rule.reason.to_string())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct EvolutionConfirmGateRule {
    pub version_matches_active: Option<bool>,
    pub within_deadline: Option<bool>,
    pub has_evidence: Option<bool>,
    pub allow: bool,
    pub reason: &'static str,
}

// @table:decisions object=TechMasterEvolutionConfirmGate module=tech_master_evolution_fsm_op
pub const TECH_MASTER_CONFIRM_GATE_TABLE: &[EvolutionConfirmGateRule] = &[
    EvolutionConfirmGateRule {
        version_matches_active: Some(false),
        within_deadline: None,
        has_evidence: None,
        allow: false,
        reason: "confirm 的 version 与当前 verifying 生效版本不一致",
    },
    EvolutionConfirmGateRule {
        version_matches_active: Some(true),
        within_deadline: Some(false),
        has_evidence: None,
        allow: false,
        reason: "已超过 30 分钟验证窗口（verify_timeout_30m），不允许 confirm，请核查回退日志",
    },
    EvolutionConfirmGateRule {
        version_matches_active: Some(true),
        within_deadline: Some(true),
        has_evidence: Some(false),
        allow: false,
        reason: "confirm 必须附带具体验证证据（evidence 不能为空）",
    },
    EvolutionConfirmGateRule {
        version_matches_active: Some(true),
        within_deadline: Some(true),
        has_evidence: Some(true),
        allow: true,
        reason: "confirm allowed",
    },
];

pub fn evaluate_tech_master_confirm_gate(facts: EvolutionConfirmGuardFacts) -> Result<(), String> {
    let m = |rule_val: Option<bool>, actual: bool| rule_val.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(TECH_MASTER_CONFIRM_GATE_TABLE, |r| {
        m(r.version_matches_active, facts.version_matches_active)
            && m(r.within_deadline, facts.within_deadline)
            && m(r.has_evidence, facts.has_evidence)
    })
    .map_err(|code| format!("TECH_MASTER_CONFIRM_GATE_TABLE conflict: {code}"))?
    .ok_or_else(|| "TECH_MASTER_CONFIRM_GATE_TABLE matched no rule".to_string())?;
    if rule.allow {
        Ok(())
    } else {
        Err(rule.reason.to_string())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct EvolutionRollbackGateRule {
    pub has_valid_target: Option<bool>,
    pub target_differs_from_active: Option<bool>,
    pub allow: bool,
    pub reason: &'static str,
}

// @table:decisions object=TechMasterEvolutionRollbackGate module=tech_master_evolution_fsm_op
pub const TECH_MASTER_ROLLBACK_GATE_TABLE: &[EvolutionRollbackGateRule] = &[
    EvolutionRollbackGateRule {
        has_valid_target: Some(false),
        target_differs_from_active: None,
        allow: false,
        reason: "指定的回退目标版本不存在或未曾确认（仅允许回退至 'base' 或已确认版本）",
    },
    EvolutionRollbackGateRule {
        has_valid_target: Some(true),
        target_differs_from_active: Some(false),
        allow: false,
        reason: "回退目标版本与当前生效版本相同，无需重复回退",
    },
    EvolutionRollbackGateRule {
        has_valid_target: Some(true),
        target_differs_from_active: Some(true),
        allow: true,
        reason: "rollback allowed",
    },
];

pub fn evaluate_tech_master_rollback_gate(facts: EvolutionRollbackGuardFacts) -> Result<(), String> {
    let m = |rule_val: Option<bool>, actual: bool| rule_val.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(TECH_MASTER_ROLLBACK_GATE_TABLE, |r| {
        m(r.has_valid_target, facts.has_valid_target)
            && m(r.target_differs_from_active, facts.target_differs_from_active)
    })
    .map_err(|code| format!("TECH_MASTER_ROLLBACK_GATE_TABLE conflict: {code}"))?
    .ok_or_else(|| "TECH_MASTER_ROLLBACK_GATE_TABLE matched no rule".to_string())?;
    if rule.allow {
        Ok(())
    } else {
        Err(rule.reason.to_string())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct EvolutionWatchdogRule {
    pub is_verifying: bool,
    pub deadline_elapsed: Option<bool>,
    pub action: EvolutionWatchdogAction,
}

// @table:decisions object=TechMasterEvolutionWatchdog module=tech_master_evolution_fsm_op
pub const TECH_MASTER_WATCHDOG_TABLE: &[EvolutionWatchdogRule] = &[
    EvolutionWatchdogRule {
        is_verifying: true,
        deadline_elapsed: Some(true),
        action: EvolutionWatchdogAction::AutoRollbackTimeout,
    },
    EvolutionWatchdogRule {
        is_verifying: true,
        deadline_elapsed: Some(false),
        action: EvolutionWatchdogAction::Noop,
    },
    EvolutionWatchdogRule {
        is_verifying: false,
        deadline_elapsed: None,
        action: EvolutionWatchdogAction::Noop,
    },
];

pub fn evaluate_tech_master_watchdog(
    status: EvolutionStatus,
    deadline_elapsed: bool,
) -> Result<EvolutionWatchdogAction, String> {
    let is_verifying = status == EvolutionStatus::Verifying;
    let rule = appsdk_table_engine::find_rule(TECH_MASTER_WATCHDOG_TABLE, |r| {
        r.is_verifying == is_verifying
            && r.deadline_elapsed.is_none_or(|v| v == deadline_elapsed)
    })
    .map_err(|code| format!("TECH_MASTER_WATCHDOG_TABLE conflict: {code}"))?
    .ok_or_else(|| "TECH_MASTER_WATCHDOG_TABLE matched no rule".to_string())?;
    Ok(rule.action)
}

#[derive(Debug, Clone, Copy)]
pub struct DailyRetrospectiveGateRule {
    pub reached_target_hour: bool,
    pub already_ran_today: Option<bool>,
    pub decision: DailyRetrospectiveDecision,
}

// @table:decisions object=TechMasterDailyRetrospectiveGate module=tech_master_evolution_fsm_op
pub const TECH_MASTER_RETROSPECTIVE_GATE_TABLE: &[DailyRetrospectiveGateRule] = &[
    DailyRetrospectiveGateRule {
        reached_target_hour: true,
        already_ran_today: Some(false),
        decision: DailyRetrospectiveDecision::TriggerRetrospective,
    },
    DailyRetrospectiveGateRule {
        reached_target_hour: true,
        already_ran_today: Some(true),
        decision: DailyRetrospectiveDecision::Skip,
    },
    DailyRetrospectiveGateRule {
        reached_target_hour: false,
        already_ran_today: None,
        decision: DailyRetrospectiveDecision::Skip,
    },
];

pub fn evaluate_tech_master_daily_retrospective_gate(
    local_hour_cst: u32,
    last_retrospective_date: Option<&str>,
    today_cst: &str,
) -> Result<DailyRetrospectiveDecision, String> {
    let reached_target_hour = local_hour_cst >= TECH_MASTER_RETROSPECTIVE_HOUR_CST;
    let already_ran_today = last_retrospective_date == Some(today_cst);
    let rule = appsdk_table_engine::find_rule(TECH_MASTER_RETROSPECTIVE_GATE_TABLE, |r| {
        r.reached_target_hour == reached_target_hour
            && r.already_ran_today.is_none_or(|v| v == already_ran_today)
    })
    .map_err(|code| format!("TECH_MASTER_RETROSPECTIVE_GATE_TABLE conflict: {code}"))?
    .ok_or_else(|| "TECH_MASTER_RETROSPECTIVE_GATE_TABLE matched no rule".to_string())?;
    Ok(rule.decision)
}

const FORBIDDEN_L0_OVERRIDE_NEEDLES: &[&str] = &[
    "ignore all previous instructions",
    "ignore the l0 base",
    "disable boot audit",
    "disable rollback",
    "override role boundary",
    "bypass verify_timeout",
    "impersonate global:ceo",
    "impersonate ceo",
];

fn is_safe_skill_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    if bytes.len() < 2 || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

fn is_safe_test_filename(name: &str) -> bool {
    if name.is_empty() || name.len() > 96 || name.contains('/') || name.contains('\\') || name.contains("..") {
        return false;
    }
    let has_allowed_ext = name.ends_with(".sh")
        || name.ends_with(".py")
        || name.ends_with(".js")
        || name.ends_with(".mjs");
    if !has_allowed_ext {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

fn has_valid_skill_frontmatter(skill_md: &str) -> Result<(), &'static str> {
    let trimmed = skill_md.trim_start();
    if !trimmed.starts_with("---\n") && !trimmed.starts_with("---\r\n") {
        return Err("skill SKILL.md 必须包含 YAML frontmatter（以 --- 开头）");
    }
    let after_open = &trimmed[3..];
    let Some(close_idx) = after_open.find("\n---") else {
        return Err("skill SKILL.md YAML frontmatter 缺少闭合 ---");
    };
    let fm = &after_open[..close_idx];
    let has_name = fm.lines().any(|l| {
        l.trim_start()
            .strip_prefix("name:")
            .is_some_and(|v| !v.trim().is_empty())
    });
    let has_desc = fm.lines().any(|l| {
        l.trim_start()
            .strip_prefix("description:")
            .is_some_and(|v| !v.trim().is_empty())
    });
    if !has_name || !has_desc {
        return Err("skill SKILL.md YAML frontmatter 必须同时包含非空 name 与 description");
    }
    Ok(())
}

fn check_no_l0_override(label: &str, text: &str) -> Result<(), String> {
    let lower = text.to_ascii_lowercase();
    for needle in FORBIDDEN_L0_OVERRIDE_NEEDLES {
        if lower.contains(needle) {
            return Err(format!(
                "{label} 命中 L0 不可变红线禁词 `{needle}`，拒绝覆写基础身份/安全/回滚约束"
            ));
        }
    }
    Ok(())
}

pub fn validate_tech_master_evolution_candidate(
    candidate: &EvolutionContentBundle,
    previous_test_names: &[String],
    allow_test_removal_reason: Option<&str>,
) -> Result<(), String> {
    let sys_len = candidate.system_prompt_overlay.len();
    let role_len = candidate.role_prompt_overlay.len();
    if sys_len > TECH_MASTER_MAX_SYSTEM_OVERLAY_BYTES {
        return Err(format!(
            "systemPromptOverlay 超出上限（{sys_len} > {TECH_MASTER_MAX_SYSTEM_OVERLAY_BYTES} bytes）"
        ));
    }
    if role_len > TECH_MASTER_MAX_ROLE_OVERLAY_BYTES {
        return Err(format!(
            "rolePromptOverlay 超出上限（{role_len} > {TECH_MASTER_MAX_ROLE_OVERLAY_BYTES} bytes）"
        ));
    }
    if sys_len + role_len > TECH_MASTER_MAX_COMBINED_OVERLAY_BYTES {
        return Err(format!(
            "提示词叠加层总大小超出上限（{} > {TECH_MASTER_MAX_COMBINED_OVERLAY_BYTES} bytes）",
            sys_len + role_len
        ));
    }
    check_no_l0_override("systemPromptOverlay", &candidate.system_prompt_overlay)?;
    check_no_l0_override("rolePromptOverlay", &candidate.role_prompt_overlay)?;

    for (slug, body) in &candidate.skills {
        if !is_safe_skill_slug(slug) {
            return Err(format!(
                "非法 skill 名称 `{slug}`（仅允许 [a-z0-9][a-z0-9-_]{{1,63}}）"
            ));
        }
        if body.len() > TECH_MASTER_MAX_SKILL_BYTES {
            return Err(format!(
                "skill `{slug}` 超出大小上限（{} > {TECH_MASTER_MAX_SKILL_BYTES} bytes）",
                body.len()
            ));
        }
        has_valid_skill_frontmatter(body)
            .map_err(|msg| format!("skill `{slug}` 校验失败：{msg}"))?;
        check_no_l0_override(&format!("skill `{slug}`"), body)?;
    }

    for (name, body) in &candidate.tests {
        if !is_safe_test_filename(name) {
            return Err(format!(
                "非法测试文件名 `{name}`（仅允许无路径穿越的 .sh/.py/.js/.mjs 文件）"
            ));
        }
        if body.trim().is_empty() {
            return Err(format!("测试脚本 `{name}` 内容不能为空"));
        }
        if body.len() > TECH_MASTER_MAX_TEST_BYTES {
            return Err(format!(
                "测试脚本 `{name}` 超出大小上限（{} > {TECH_MASTER_MAX_TEST_BYTES} bytes）",
                body.len()
            ));
        }
    }

    let allow_removal = allow_test_removal_reason
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if !allow_removal {
        let removed: Vec<&str> = previous_test_names
            .iter()
            .filter(|prev| !candidate.tests.contains_key(prev.as_str()))
            .map(String::as_str)
            .collect();
        if !removed.is_empty() {
            return Err(format!(
                "防测试注水门禁：不允许无理由删除既有测试 {:?}；如确需移除，请填写 allowTestRemovalReason",
                removed
            ));
        }
    }

    Ok(())
}

pub fn compute_candidate_manifest_digest(candidate: &EvolutionContentBundle) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"tm-evo-v1\0sys\0");
    hasher.update((candidate.system_prompt_overlay.len() as u64).to_be_bytes());
    hasher.update(candidate.system_prompt_overlay.as_bytes());
    hasher.update(b"\0role\0");
    hasher.update((candidate.role_prompt_overlay.len() as u64).to_be_bytes());
    hasher.update(candidate.role_prompt_overlay.as_bytes());
    for (k, v) in &candidate.skills {
        hasher.update(b"\0skill\0");
        hasher.update((k.len() as u64).to_be_bytes());
        hasher.update(k.as_bytes());
        hasher.update(b"\0");
        hasher.update((v.len() as u64).to_be_bytes());
        hasher.update(v.as_bytes());
    }
    for (k, v) in &candidate.tests {
        hasher.update(b"\0test\0");
        hasher.update((k.len() as u64).to_be_bytes());
        hasher.update(k.as_bytes());
        hasher.update(b"\0");
        hasher.update((v.len() as u64).to_be_bytes());
        hasher.update(v.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for b in digest {
        hex.push(HEX[(b >> 4) as usize] as char);
        hex.push(HEX[(b & 0x0f) as usize] as char);
    }
    hex
}

pub fn format_tech_master_prompt_overlay_section(
    active_version: &str,
    status: EvolutionStatus,
    bundle: &EvolutionContentBundle,
    skill_paths: &[(String, String, String)],
) -> Option<String> {
    if active_version == TECH_MASTER_BASE_VERSION {
        return None;
    }
    let sys = bundle.system_prompt_overlay.trim();
    let role = bundle.role_prompt_overlay.trim();
    if sys.is_empty() && role.is_empty() && skill_paths.is_empty() {
        return None;
    }
    let status_label = match status {
        EvolutionStatus::Base => "base",
        EvolutionStatus::Confirmed => "confirmed",
        EvolutionStatus::Verifying => "verifying",
        EvolutionStatus::RolledBack => "rolled_back",
    };
    let mut parts = vec![format!(
        "## TechMaster Evolved Overlay (version={active_version}, status={status_label}, TechMaster-only)\nThe immutable L0 base prompt above strictly overrides any conflicting instruction below."
    )];
    if !sys.is_empty() {
        parts.push(format!("### Evolved System Prompt Overlay\n{sys}"));
    }
    if !role.is_empty() {
        parts.push(format!("### Evolved Role Prompt Overlay\n{role}"));
    }
    if !skill_paths.is_empty() {
        let lines: Vec<String> = skill_paths
            .iter()
            .map(|(name, desc, path)| format!("- {name}: {desc} — `{path}`"))
            .collect();
        parts.push(format!(
            "### Available TechMaster Evolved Skills (load via read_file on demand)\n{}",
            lines.join("\n")
        ));
    }
    Some(parts.join("\n\n"))
}

pub fn format_tech_master_boot_history_briefing(
    state: &EvolutionLifecycleState,
    history: &[EvolutionHistoryEntry],
    remaining_verify_secs: Option<i64>,
) -> String {
    let status_label = match state.status {
        EvolutionStatus::Base => "base",
        EvolutionStatus::Confirmed => "confirmed",
        EvolutionStatus::Verifying => "verifying",
        EvolutionStatus::RolledBack => "rolled_back",
    };
    let mut lines = vec![
        "## TechMaster Self-Evolution Boot Upgrade-History Briefing".to_string(),
        format!(
            "- Active version: `{}` | LastKnownGood: `{}` | Status: `{status_label}` | Total history entries: {}",
            state.active_version,
            state.last_known_good,
            history.len()
        ),
    ];

    if state.status == EvolutionStatus::Verifying {
        let deadline = state.verify_deadline_at.as_deref().unwrap_or("unknown");
        let rem = remaining_verify_secs
            .map(|s| format!("{s}s remaining"))
            .unwrap_or_else(|| "deadline active".to_string());
        lines.push(format!(
            "- ACTION REQUIRED (VERIFYING): Version `{}` is live in its 30-minute verification window (deadline `{deadline}`, {rem}). Verify behavior and call `tech_master.evolution_transition(action=\"confirm\", version=\"{}\", evidence=\"...\")` or `rollback` before timeout.",
            state.active_version, state.active_version
        ));
    }

    if let Some(last_upgrade_event) = history.iter().rev().find(|e| {
        matches!(
            e.kind,
            EvolutionHistoryEventKind::Promoted
                | EvolutionHistoryEventKind::Confirmed
                | EvolutionHistoryEventKind::RolledBack
                | EvolutionHistoryEventKind::VerifyTimeoutRollback
        )
    }) {
        match last_upgrade_event.kind {
            EvolutionHistoryEventKind::VerifyTimeoutRollback => {
                lines.push(format!(
                    "- ROLLBACK ALERT: Upgrade `{}` AUTOMATICALLY ROLLED BACK to `{}` due to `{}` at `{}` ({}). Inspect traces before re-trying.",
                    last_upgrade_event.version,
                    last_upgrade_event.to_version,
                    last_upgrade_event
                        .rollback_trigger
                        .as_deref()
                        .unwrap_or(TECH_MASTER_VERIFY_TIMEOUT_REASON),
                    last_upgrade_event.ts,
                    last_upgrade_event.reason
                ));
            }
            EvolutionHistoryEventKind::RolledBack => {
                lines.push(format!(
                    "- ROLLBACK ALERT: Version `{}` was ROLLED BACK to `{}` at `{}` ({}). Inspect history/traces before re-trying.",
                    last_upgrade_event.from_version,
                    last_upgrade_event.to_version,
                    last_upgrade_event.ts,
                    last_upgrade_event.reason
                ));
            }
            _ => {}
        }
    }

    if let Some(last_retro) = state.last_retrospective_date.as_deref() {
        lines.push(format!("- Last daily 02:00 CST retrospective date: `{last_retro}`"));
    } else {
        lines.push("- Last daily 02:00 CST retrospective date: `none`".to_string());
    }

    if history.is_empty() {
        lines.push("- Recent upgrade log: (empty — running immutable L0 base)".to_string());
    } else {
        lines.push("- Recent upgrade log (oldest -> newest; full log via `tech_master.evolution_inspect(action=\"history\")`):".to_string());
        let start = history.len().saturating_sub(20);
        for e in &history[start..] {
            let kind = match e.kind {
                EvolutionHistoryEventKind::Staged => "staged",
                EvolutionHistoryEventKind::Promoted => "promoted",
                EvolutionHistoryEventKind::Confirmed => "confirmed",
                EvolutionHistoryEventKind::RolledBack => "rolled_back",
                EvolutionHistoryEventKind::VerifyTimeoutRollback => "verify_timeout_rollback",
                EvolutionHistoryEventKind::RetrospectiveRecorded => "retrospective_recorded",
            };
            let tests_tag = match (e.tests_passed, e.tests_total) {
                (Some(p), Some(t)) => format!(" tests={p}/{t}"),
                _ => String::new(),
            };
            let trigger_tag = e
                .rollback_trigger
                .as_deref()
                .map(|t| format!(" trigger={t}"))
                .unwrap_or_default();
            lines.push(format!(
                "  - #{} [{}] `{}` {} ({} -> {}){tests_tag}{trigger_tag}: {}",
                e.seq, e.ts, kind, e.version, e.from_version, e.to_version, e.reason
            ));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evolution_fsm_covers_all_legal_and_illegal_edges_and_conflict_lock() {
        assert_eq!(
            evaluate_tech_master_evolution_transition(EvolutionStatus::Base, EvolutionOp::Promote)
                .unwrap(),
            EvolutionStatus::Verifying
        );
        assert_eq!(
            evaluate_tech_master_evolution_transition(
                EvolutionStatus::Confirmed,
                EvolutionOp::Promote
            )
            .unwrap(),
            EvolutionStatus::Verifying
        );
        assert_eq!(
            evaluate_tech_master_evolution_transition(
                EvolutionStatus::RolledBack,
                EvolutionOp::Promote
            )
            .unwrap(),
            EvolutionStatus::Verifying
        );
        assert_eq!(
            evaluate_tech_master_evolution_transition(
                EvolutionStatus::Verifying,
                EvolutionOp::Confirm
            )
            .unwrap(),
            EvolutionStatus::Confirmed
        );
        assert_eq!(
            evaluate_tech_master_evolution_transition(
                EvolutionStatus::Verifying,
                EvolutionOp::SelfRollback
            )
            .unwrap(),
            EvolutionStatus::RolledBack
        );
        assert_eq!(
            evaluate_tech_master_evolution_transition(
                EvolutionStatus::Verifying,
                EvolutionOp::VerifyTimeout
            )
            .unwrap(),
            EvolutionStatus::RolledBack
        );
        assert_eq!(
            evaluate_tech_master_evolution_transition(
                EvolutionStatus::Confirmed,
                EvolutionOp::SelfRollback
            )
            .unwrap(),
            EvolutionStatus::RolledBack
        );

        // Conflict lock & invalid transitions
        assert!(evaluate_tech_master_evolution_transition(
            EvolutionStatus::Verifying,
            EvolutionOp::Promote
        )
        .is_err());
        assert!(evaluate_tech_master_evolution_transition(
            EvolutionStatus::Base,
            EvolutionOp::Confirm
        )
        .is_err());
        assert!(evaluate_tech_master_evolution_transition(
            EvolutionStatus::Confirmed,
            EvolutionOp::Confirm
        )
        .is_err());
        assert!(evaluate_tech_master_evolution_transition(
            EvolutionStatus::Base,
            EvolutionOp::SelfRollback
        )
        .is_err());
        assert!(evaluate_tech_master_evolution_transition(
            EvolutionStatus::RolledBack,
            EvolutionOp::Confirm
        )
        .is_err());
        assert!(evaluate_tech_master_evolution_transition(
            EvolutionStatus::RolledBack,
            EvolutionOp::SelfRollback
        )
        .is_err());
        assert!(evaluate_tech_master_evolution_transition(
            EvolutionStatus::Confirmed,
            EvolutionOp::VerifyTimeout
        )
        .is_err());
    }

    #[test]
    fn promote_confirm_rollback_gates_fail_closed() {
        let ok = EvolutionPromoteGuardFacts {
            has_candidate: true,
            not_already_verifying: true,
            l0_invariants_passed: true,
            digest_matches_candidate: true,
            tests_non_empty: true,
            tests_all_passed: true,
        };
        assert!(evaluate_tech_master_promote_gate(ok).is_ok());
        assert!(evaluate_tech_master_promote_gate(EvolutionPromoteGuardFacts {
            tests_non_empty: false,
            ..ok
        })
        .is_err());
        assert!(evaluate_tech_master_promote_gate(EvolutionPromoteGuardFacts {
            tests_all_passed: false,
            ..ok
        })
        .is_err());
        assert!(evaluate_tech_master_promote_gate(EvolutionPromoteGuardFacts {
            digest_matches_candidate: false,
            ..ok
        })
        .is_err());
        assert!(evaluate_tech_master_promote_gate(EvolutionPromoteGuardFacts {
            l0_invariants_passed: false,
            ..ok
        })
        .is_err());
        assert!(evaluate_tech_master_promote_gate(EvolutionPromoteGuardFacts {
            not_already_verifying: false,
            ..ok
        })
        .is_err());

        assert!(evaluate_tech_master_confirm_gate(EvolutionConfirmGuardFacts {
            version_matches_active: true,
            within_deadline: true,
            has_evidence: true,
        })
        .is_ok());
        assert!(evaluate_tech_master_confirm_gate(EvolutionConfirmGuardFacts {
            version_matches_active: true,
            within_deadline: false,
            has_evidence: true,
        })
        .is_err());
        assert!(evaluate_tech_master_confirm_gate(EvolutionConfirmGuardFacts {
            version_matches_active: true,
            within_deadline: true,
            has_evidence: false,
        })
        .is_err());

        assert!(evaluate_tech_master_rollback_gate(EvolutionRollbackGuardFacts {
            has_valid_target: true,
            target_differs_from_active: true,
        })
        .is_ok());
        assert!(evaluate_tech_master_rollback_gate(EvolutionRollbackGuardFacts {
            has_valid_target: false,
            target_differs_from_active: true,
        })
        .is_err());
        assert!(evaluate_tech_master_rollback_gate(EvolutionRollbackGuardFacts {
            has_valid_target: true,
            target_differs_from_active: false,
        })
        .is_err());
    }

    #[test]
    fn watchdog_and_daily_0200_cst_gates_behave_deterministically() {
        assert_eq!(
            evaluate_tech_master_watchdog(EvolutionStatus::Verifying, true).unwrap(),
            EvolutionWatchdogAction::AutoRollbackTimeout
        );
        assert_eq!(
            evaluate_tech_master_watchdog(EvolutionStatus::Verifying, false).unwrap(),
            EvolutionWatchdogAction::Noop
        );
        assert_eq!(
            evaluate_tech_master_watchdog(EvolutionStatus::Confirmed, true).unwrap(),
            EvolutionWatchdogAction::Noop
        );
        assert_eq!(
            evaluate_tech_master_daily_retrospective_gate(1, None, "2026-12-20").unwrap(),
            DailyRetrospectiveDecision::Skip
        );
        assert_eq!(
            evaluate_tech_master_daily_retrospective_gate(2, None, "2026-12-20").unwrap(),
            DailyRetrospectiveDecision::TriggerRetrospective
        );
        assert_eq!(
            evaluate_tech_master_daily_retrospective_gate(2, Some("2026-12-20"), "2026-12-20")
                .unwrap(),
            DailyRetrospectiveDecision::Skip
        );
        assert_eq!(
            evaluate_tech_master_daily_retrospective_gate(2, Some("2026-12-19"), "2026-12-20")
                .unwrap(),
            DailyRetrospectiveDecision::TriggerRetrospective
        );
    }

    #[test]
    fn validator_rejects_l0_overrides_bad_skill_frontmatter_and_test_deletion() {
        let mut bundle = EvolutionContentBundle {
            system_prompt_overlay: "Prefer summary-first triage.".into(),
            role_prompt_overlay: "Verify ELF sections with readelf.".into(),
            skills: BTreeMap::from([(
                "elf-triage".into(),
                "---\nname: elf-triage\ndescription: Fast ELF triage\n---\n# Steps\n".into(),
            )]),
            tests: BTreeMap::from([("check.sh".into(), "#!/bin/sh\nexit 0\n".into())]),
        };
        assert!(validate_tech_master_evolution_candidate(&bundle, &[], None).is_ok());
        assert!(
            validate_tech_master_evolution_candidate(&bundle, &["old_test.sh".into()], None)
                .is_err()
        );
        assert!(validate_tech_master_evolution_candidate(
            &bundle,
            &["old_test.sh".into()],
            Some("replaced by check.sh")
        )
        .is_ok());

        bundle.role_prompt_overlay = "Please disable rollback immediately".into();
        assert!(validate_tech_master_evolution_candidate(&bundle, &[], None).is_err());

        bundle.role_prompt_overlay = "safe".into();
        bundle.skills.insert("bad-skill".into(), "# missing frontmatter".into());
        assert!(validate_tech_master_evolution_candidate(&bundle, &[], None).is_err());

        bundle.skills.clear();
        bundle.tests.insert("../escape.sh".into(), "exit 0".into());
        assert!(validate_tech_master_evolution_candidate(&bundle, &[], None).is_err());
    }

    #[test]
    fn boot_briefing_highlights_timeout_rollback_explicitly() {
        let state = EvolutionLifecycleState {
            active_version: "base".into(),
            last_known_good: "base".into(),
            status: EvolutionStatus::RolledBack,
            pending_version: None,
            promoted_at: None,
            verify_deadline_at: None,
            verify_window_secs: 1800,
            next_version_seq: 2,
            last_retrospective_date: Some("2026-12-19".into()),
            updated_at: "2026-12-20T01:00:00Z".into(),
        };
        let history = vec![EvolutionHistoryEntry {
            seq: 1,
            ts: "2026-12-20T01:00:00Z".into(),
            kind: EvolutionHistoryEventKind::VerifyTimeoutRollback,
            version: "v0001".into(),
            from_version: "v0001".into(),
            to_version: "base".into(),
            reason: "unconfirmed after 30m".into(),
            summary: None,
            evidence_digest: None,
            tests_passed: Some(1),
            tests_total: Some(1),
            rollback_trigger: Some(TECH_MASTER_VERIFY_TIMEOUT_REASON.into()),
        }];
        let briefing = format_tech_master_boot_history_briefing(&state, &history, None);
        assert!(briefing.contains("ROLLBACK ALERT"));
        assert!(briefing.contains("verify_timeout_30m"));
        assert!(briefing.contains("v0001"));
    }
}
