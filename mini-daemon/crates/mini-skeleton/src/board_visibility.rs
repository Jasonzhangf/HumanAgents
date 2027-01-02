//! Table-driven hierarchical Board visibility rules:
//! - Project Member (`worker`, `reviewer`, `auditor`, `patrol`, etc.): locked strictly to
//!   its own project board & tasks (cannot query `global` or sibling projects).
//! - Manager (`explicit`, `implicit`, `tech_master`): full visibility across tasks & board.
//! - CEO (`ceo`): Tier-1 board layer only — sees ONLY top-level manager tasks and
//!   messages authored by top-level managers (`explicit`, `tech_master`, `ceo`, `human`).

use mini_config::TaskSnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardViewerTier {
    HumanUi,
    ProjectMember,
    Manager,
    Ceo,
}

impl BoardViewerTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::HumanUi => "human_ui",
            Self::ProjectMember => "project_member",
            Self::Manager => "manager",
            Self::Ceo => "ceo",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardVisibilityPolicy {
    pub viewer_tier: BoardViewerTier,
    pub lock_to_own_project: bool,
    pub top_layer_only: bool,
    pub manager_speakers_only: bool,
}

// @table:decisions object=BoardVisibilityPolicy module=board_visibility
pub const BOARD_VISIBILITY_POLICY_TABLE: &[BoardVisibilityPolicy] = &[
    BoardVisibilityPolicy {
        viewer_tier: BoardViewerTier::HumanUi,
        lock_to_own_project: false,
        top_layer_only: false,
        manager_speakers_only: false,
    },
    BoardVisibilityPolicy {
        viewer_tier: BoardViewerTier::ProjectMember,
        lock_to_own_project: true,
        top_layer_only: false,
        manager_speakers_only: false,
    },
    BoardVisibilityPolicy {
        viewer_tier: BoardViewerTier::Manager,
        lock_to_own_project: false,
        top_layer_only: false,
        manager_speakers_only: false,
    },
    BoardVisibilityPolicy {
        viewer_tier: BoardViewerTier::Ceo,
        lock_to_own_project: false,
        top_layer_only: true,
        manager_speakers_only: true,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardRoleRule {
    pub role: &'static str,
    pub tier: BoardViewerTier,
    pub is_top_manager_speaker: bool,
}

// @table:decisions object=BoardRoleRule module=board_visibility
pub const BOARD_ROLE_CLASS_TABLE: &[BoardRoleRule] = &[
    BoardRoleRule { role: "ceo", tier: BoardViewerTier::Ceo, is_top_manager_speaker: true },
    BoardRoleRule { role: "explicit", tier: BoardViewerTier::Manager, is_top_manager_speaker: true },
    BoardRoleRule { role: "tech_master", tier: BoardViewerTier::Manager, is_top_manager_speaker: true },
    BoardRoleRule { role: "implicit", tier: BoardViewerTier::Manager, is_top_manager_speaker: false },
    BoardRoleRule { role: "human", tier: BoardViewerTier::HumanUi, is_top_manager_speaker: true },
];

/// Split an agent key (`"<project>:<role>"` or bare `"<role>"`) into `(project_id, role)`.
/// Returns `None` for project when empty or `"global"`.
pub fn parse_agent_project_and_role(agent_key: &str) -> (Option<&str>, &str) {
    let trimmed = agent_key.trim();
    match trimmed.rsplit_once(':') {
        Some((proj, role)) => {
            let p = proj.trim();
            let proj_opt = (!p.is_empty() && !p.eq_ignore_ascii_case("global")).then_some(p);
            (proj_opt, role.trim())
        }
        None => (None, trimmed),
    }
}

fn lookup_role_rule(role: &str) -> Option<&'static BoardRoleRule> {
    let lower = role.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(BOARD_ROLE_CLASS_TABLE, |r| r.role == lower)
        .ok()
        .flatten()
}

fn lookup_policy(tier: BoardViewerTier) -> BoardVisibilityPolicy {
    appsdk_table_engine::find_rule(BOARD_VISIBILITY_POLICY_TABLE, |r| r.viewer_tier == tier)
        .ok()
        .flatten()
        .copied()
        .unwrap_or(BoardVisibilityPolicy {
            viewer_tier: BoardViewerTier::ProjectMember,
            lock_to_own_project: true,
            top_layer_only: false,
            manager_speakers_only: false,
        })
}

/// Resolve the visibility policy and owning project scope for an optional caller `agent_key`.
/// Unidentified requests (`None` / empty) default to `HumanUi` (full UI view).
pub fn resolve_viewer_policy(agent_key: Option<&str>) -> (BoardVisibilityPolicy, Option<String>) {
    let Some(raw) = agent_key.map(str::trim).filter(|s| !s.is_empty()) else {
        return (lookup_policy(BoardViewerTier::HumanUi), None);
    };
    let (proj_opt, role) = parse_agent_project_and_role(raw);
    let tier = lookup_role_rule(role)
        .map(|r| r.tier)
        .unwrap_or(BoardViewerTier::ProjectMember);
    (lookup_policy(tier), proj_opt.map(ToOwned::to_owned))
}

/// Return true iff `agent_key` represents a Tier-1 manager speaker visible to the CEO.
pub fn is_top_manager_speaker(agent_key: &str) -> bool {
    let (_, role) = parse_agent_project_and_role(agent_key);
    lookup_role_rule(role).is_some_and(|r| r.is_top_manager_speaker)
}

/// Return true iff `task` is a Tier-1 manager task (no parent task and owned by a top manager).
pub fn is_tier1_manager_task(task: &TaskSnapshot) -> bool {
    task.parent_task_id
        .as_deref()
        .is_none_or(|p| p.trim().is_empty())
        && is_top_manager_speaker(&task.current_owner)
}
