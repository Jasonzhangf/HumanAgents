use super::*;

/// Pure display-name normalization for Project Center scopes.
/// Single owner for workspace/project short-name rules; runtime only reads raw names.
pub fn normalize_project_center_short_name(
    raw_proj_name: &str,
    ws_name: &str,
    single_proj_in_ws: bool,
) -> String {
    let trimmed = raw_proj_name.trim();
    let ws_trimmed = ws_name.trim();
    if single_proj_in_ws && !ws_trimmed.is_empty() {
        return ws_trimmed.to_string();
    }
    if trimmed.is_empty() {
        return ws_trimmed.to_string();
    }
    if (trimmed == "新项目"
        || trimmed.contains('…')
        || trimmed.contains('：')
        || trimmed.chars().count() > 24)
        && !ws_trimmed.is_empty()
    {
        return ws_trimmed.to_string();
    }
    trimmed
        .strip_suffix(" 项目")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

/// Pure Project Center workspace scope resolution from the workspace registry.
pub struct ProjectCenterScope {
    pub project_name: String,
    pub project_cwd: String,
    pub registered_agents: Vec<ha_types::AgentNode>,
    pub global_agent_live_map: HashMap<String, bool>,
    pub project_names_by_id: HashMap<String, String>,
    pub total_managed_projects: usize,
}

/// Resolve the active project's display metadata and agent roster without IO.
pub fn resolve_project_center_scope(
    workspaces: &ha_types::WorkspaceRegistry,
    pid: &str,
) -> ProjectCenterScope {
    let mut found_proj: Option<(String, String, Vec<ha_types::AgentNode>)> = None;
    let mut global_live: HashMap<String, bool> = HashMap::new();
    let mut project_names_by_id: HashMap<String, String> = HashMap::new();
    project_names_by_id.insert("global".to_string(), "全局 (CEO)".to_string());
    for p in &workspaces.global_projects {
        for a in &p.agents {
            global_live.insert(a.key.clone(), a.live);
        }
        if !ha_types::is_global_project(&p.id) && !p.id.trim().is_empty() {
            project_names_by_id.insert(
                p.id.clone(),
                normalize_project_center_short_name(&p.name, "", false),
            );
        }
        if p.id == pid {
            found_proj = Some((p.name.clone(), p.cwd.clone(), p.agents.clone()));
        }
    }
    let mut managed_project_count = 0usize;
    for w in &workspaces.workspaces {
        let single_proj_in_ws = w.projects.len() == 1;
        for p in &w.projects {
            managed_project_count += 1;
            project_names_by_id.insert(
                p.id.clone(),
                normalize_project_center_short_name(&p.name, &w.name, single_proj_in_ws),
            );
        }
        if found_proj.is_none() {
            if let Some(p) = w.projects.iter().find(|p| p.id == pid) {
                let cwd = if p.cwd.trim().is_empty() {
                    w.cwd.clone()
                } else {
                    p.cwd.clone()
                };
                found_proj = Some((p.name.clone(), cwd, p.agents.clone()));
            }
        }
    }
    let total_managed_projects = managed_project_count.max(1);
    let (project_name, project_cwd, registered_agents) = found_proj.unwrap_or_else(|| {
        let fallback_name = if ha_types::is_global_project(pid) {
            "全局 (CEO)".to_string()
        } else {
            pid.to_string()
        };
        (fallback_name, String::new(), Vec::new())
    });
    ProjectCenterScope {
        project_name,
        project_cwd,
        registered_agents,
        global_agent_live_map: global_live,
        project_names_by_id,
        total_managed_projects,
    }
}

/// Pure header fingerprint hash for the Project Center response cache.
pub fn hash_project_center_header(
    h: &mut impl std::hash::Hasher,
    pid: &str,
    is_global_ceo_scope: bool,
    total_managed_projects: usize,
    section_key: &str,
    root_filter: Option<&str>,
    history_limit: Option<usize>,
    history_offset: usize,
    done_limit: Option<usize>,
    done_offset: usize,
    deliverables_limit: Option<usize>,
    agents: &[ha_types::AgentNode],
) {
    use std::hash::Hash;
    pid.hash(h);
    is_global_ceo_scope.hash(h);
    total_managed_projects.hash(h);
    section_key.hash(h);
    root_filter.hash(h);
    history_limit.hash(h);
    history_offset.hash(h);
    done_limit.hash(h);
    done_offset.hash(h);
    deliverables_limit.hash(h);
    for a in agents {
        a.key.hash(h);
        a.live.hash(h);
    }
}

/// Pure per-snapshot fingerprint hash over the matched visible tasks.
pub fn hash_project_center_snapshots(
    h: &mut impl std::hash::Hasher,
    snaps: &[&TaskSnapshot],
    active: &HashSet<String>,
) {
    use std::hash::Hash;
    for snap in snaps {
        snap.task_id.hash(h);
        snap.updated_at.hash(h);
        snap.closed_at.hash(h);
        std::mem::discriminant(&snap.status).hash(h);
        snap.stage.as_ref().map(std::mem::discriminant).hash(h);
        active.contains(&snap.task_id).hash(h);
        snap.turn_count.hash(h);
        snap.delivery_version.hash(h);
        snap.pending_approval
            .as_ref()
            .map(|a| (&a.approval_id, &a.reason, a.requires_human))
            .hash(h);
        snap.pending_ask.as_ref().map(|a| &a.question).hash(h);
        snap.review_receipts.len().hash(h);
        snap.checkpoint
            .as_ref()
            .map(|c| c.checkpoint_id.as_str())
            .hash(h);
        snap.progress_note.hash(h);
        snap.leader_agent_key.hash(h);
        snap.current_owner.hash(h);
        snap.depends_on.hash(h);
    }
}

/// Pure task visibility filter for Project Center read-model assembly.
pub fn project_center_task_visible(snap: &TaskSnapshot) -> bool {
    !snap.archived
        && !snap.is_design_member()
        && !snap.is_memory_background()
        && !snap.is_system_wakeup_or_diagnostic()
}

/// Pure Project Center project-id normalization (empty defaults to global).
pub fn normalize_project_center_pid(project_id: &str) -> String {
    let trimmed = project_id.trim();
    if trimmed.is_empty() {
        ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Pure Project Center root filter normalization.
pub fn normalize_project_center_root_filter(root_task_id: Option<&str>) -> Option<String> {
    root_task_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Pure deliverable journal-fallback eligibility predicate.
pub fn project_center_deliverable_journal_fallback_eligible(
    status: TaskStatus,
    delivery_outcome: Option<DeliveryOutcome>,
) -> bool {
    let flags = crate::shared_chips::shared_task_lifecycle_flags(status);
    flags.is_closed_success
        || status == TaskStatus::ReadyForReview
        || delivery_outcome == Some(DeliveryOutcome::VerifiedDelivered)
}

/// Pure center-column + awaits-review projection from the S11 board fact.
pub fn project_center_entry_board_state(
    fact: Option<&ha_types::ProjectedTaskBoardFacts>,
) -> (bool, ProjectCenterBoardColumn) {
    let Some(fact) = fact else {
        return (false, ProjectCenterBoardColumn::Pending);
    };
    let column = match fact.center_column {
        ha_types::ProjectedCenterColumnKind::Pending => ProjectCenterBoardColumn::Pending,
        ha_types::ProjectedCenterColumnKind::InProgress => ProjectCenterBoardColumn::InProgress,
        ha_types::ProjectedCenterColumnKind::PendingReview => {
            ProjectCenterBoardColumn::PendingReview
        }
        ha_types::ProjectedCenterColumnKind::Done => ProjectCenterBoardColumn::Done,
    };
    (fact.awaits_review, column)
}

/// Pure root filter / default board-hint root selection over matched tasks.
pub fn pick_project_center_board_hint_root_id(
    matched_snaps: &[&TaskSnapshot],
    root_filter: Option<&str>,
) -> Option<String> {
    if let Some(root) = root_filter {
        return Some(root.to_string());
    }
    let matched_ids: HashSet<&str> = matched_snaps.iter().map(|s| s.task_id.as_str()).collect();
    let mut best: Option<(&TaskSnapshot, bool)> = None;
    for snap in matched_snaps {
        let is_root = snap
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|p| !matched_ids.contains(p))
            .unwrap_or(true);
        if !is_root {
            continue;
        }
        let active = matches!(
            crate::fsm::task_fsm_op::classify_task_lifecycle_state(snap),
            crate::fsm::task_fsm_op::TaskLifecycleState::Created
                | crate::fsm::task_fsm_op::TaskLifecycleState::Queued
                | crate::fsm::task_fsm_op::TaskLifecycleState::Running
                | crate::fsm::task_fsm_op::TaskLifecycleState::Waiting
                | crate::fsm::task_fsm_op::TaskLifecycleState::Blocked
                | crate::fsm::task_fsm_op::TaskLifecycleState::ReadyForReview
        );
        let replace = match best {
            None => true,
            Some((prev, prev_act)) => {
                (active, snap.updated_at.as_str()) > (prev_act, prev.updated_at.as_str())
            }
        };
        if replace {
            best = Some((snap, active));
        }
    }
    best.map(|(s, _)| s.task_id.clone())
}

/// Pure deliverable source precedence after runtime IO has loaded each candidate.
pub fn select_project_center_deliverable_content(
    from_report: Option<String>,
    from_compressed: Option<String>,
    from_output: Option<String>,
    from_model_text: Option<String>,
) -> Option<String> {
    from_report
        .or(from_compressed)
        .or(from_output)
        .or(from_model_text)
}

