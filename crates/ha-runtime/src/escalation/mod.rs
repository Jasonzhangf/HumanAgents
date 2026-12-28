//! Owns runtime approval inbox projection, resolution, and escalation coordination.
//! Inbox methods compose `approval` decisions and `escalate_flow` routing.
//! Coordinates task and checkpoint effects; escalation rules remain in `ha-operators`
//! and approval contracts remain in `ha-types`.
use crate::{KernelRuntime, ProjectedTask};
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::escalation_op::{
    build_escalation_chain_for_origin, clean_ticket_display_title, extract_ticket_id_from_text,
};
use ha_operators::task_ops::task_close_op;
use ha_types::{
    ApprovalKind, ApprovalOutcome, CompressedCheckpoint, ImageAttachment, KernelError, TaskSnapshot,
    TaskStatus, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

mod approval;
pub(crate) mod escalate_flow;

/// Narrow read-only query handle for the Approval Inbox (`GET /api/approvals/inbox`).
/// Does not expose `KernelRuntime` or any write/ledger methods to edge adapters.
///
/// Direct cross-crate calls to `KernelRuntime::list_approval_inbox` must fail to compile:
/// ```compile_fail
/// fn bypass(rt: &ha_runtime::KernelRuntime) {
///     let _inbox = rt.list_approval_inbox();
/// }
/// ```
#[derive(Clone)]
pub struct ApprovalInboxQueryHandle {
    runtime: Arc<KernelRuntime>,
}

impl ApprovalInboxQueryHandle {
    pub fn list_approval_inbox(&self) -> Value {
        self.runtime.list_approval_inbox()
    }
}

impl KernelRuntime {
    pub fn approval_inbox_query_handle(self: &Arc<Self>) -> ApprovalInboxQueryHandle {
        ApprovalInboxQueryHandle {
            runtime: Arc::clone(self),
        }
    }
    pub(crate) fn match_workspace_cwd_project_id_in_state(
        st: &crate::WorkspaceRegistryState,
        raw_cwd: Option<&str>,
    ) -> Option<String> {
        let task_cwd = raw_cwd?.trim().trim_end_matches('/');
        if task_cwd.is_empty() {
            return None;
        }
        let mut best: Option<(usize, String)> = None;
        for w in &st.workspaces.workspaces {
            for p in &w.projects {
                if ha_types::is_global_project(&p.id) {
                    continue;
                }
                let raw_pcwd = if p.cwd.trim().is_empty() {
                    w.cwd.trim()
                } else {
                    p.cwd.trim()
                };
                let pcwd = raw_pcwd.trim_end_matches('/');
                if pcwd.is_empty() {
                    continue;
                }
                let matched = task_cwd == pcwd
                    || (task_cwd.starts_with(pcwd)
                        && task_cwd.as_bytes().get(pcwd.len()) == Some(&b'/'));
                if matched && best.as_ref().is_none_or(|(len, _)| pcwd.len() > *len) {
                    best = Some((pcwd.len(), p.id.clone()));
                }
            }
        }
        best.map(|(_, pid)| pid)
    }

    pub(crate) fn resolve_task_owning_project_in_state(
        ws_st: &crate::WorkspaceRegistryState,
        sched: &crate::TaskSchedulerState,
        snap: &TaskSnapshot,
        ticket_project_id: Option<&str>,
    ) -> String {
        let mut reg = HashSet::new();
        for p in &ws_st.workspaces.global_projects {
            reg.insert(p.id.clone());
        }
        for w in &ws_st.workspaces.workspaces {
            for p in &w.projects {
                reg.insert(p.id.clone());
            }
        }
        let creator_snap = snap
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .and_then(|pid| sched.tasks.get(pid))
            .or_else(|| {
                snap.creator_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty() && id.starts_with("task-"))
                    .and_then(|cid| sched.tasks.get(cid))
            });
        let workspace_cwd_project_id =
            Self::match_workspace_cwd_project_id_in_state(ws_st, snap.workspace_cwd.as_deref());
        ha_operators::escalation_op::resolve_approval_owning_project(
            ha_operators::escalation_op::ApprovalOwningProjectFacts {
                task_project_id: snap.project_id.as_deref(),
                task_agent_key: snap.agent_key.as_deref(),
                task_current_owner: snap.current_owner.as_deref(),
                requested_by: snap
                    .pending_approval
                    .as_ref()
                    .map(|ap| ap.requested_by.as_str()),
                ticket_project_id,
                creator_task_project_id: creator_snap.and_then(|c| c.project_id.as_deref()),
                creator_task_agent_key: creator_snap
                    .and_then(|c| c.agent_key.as_deref().or(c.current_owner.as_deref())),
                workspace_cwd_project_id: workspace_cwd_project_id.as_deref(),
                registered_projects: &reg,
            },
        )
    }

    /// List all blocked/waiting tasks awaiting approval or feedback visible to `agent_key`
    /// (including tasks initiated by `agent_key` even if delegated to a child agent/project).
    /// Non-global project approvals initiated inside `<project>:explicit` remain scoped to that
    /// project and are NOT leaked to `global:ceo`.
    pub fn list_pending_approvals_for_agent(&self, agent_key: Option<&str>) -> Vec<ProjectedTask> {
        let key = agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY);
        let is_ceo = ha_types::is_ceo_agent(key);
        let proj_prefix = ha_types::project_id_from_agent_key(key);
        let is_explicit = ha_types::ConsoleAgentRole::from_agent_key(key)
            == ha_types::ConsoleAgentRole::Explicit
            && !proj_prefix.is_empty();
        let proj_agent_prefix = if proj_prefix.is_empty() {
            String::new()
        } else {
            format!("{proj_prefix}:")
        };
        let tickets_by_id: std::collections::HashMap<String, ha_types::TicketRecord> = self
            .list_structured_tickets(None)
            .into_iter()
            .map(|t| (t.ticket_id.clone(), t))
            .collect();
        let resolve_root_ticket_issuer = |t: &TaskSnapshot| -> Option<String> {
            let mut cur_id = t
                .ticket_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.split('.').next().unwrap_or(s))?;
            let mut seen = HashSet::new();
            let mut issuer = None;
            while seen.insert(cur_id.to_string()) {
                if let Some(rec) = tickets_by_id.get(cur_id) {
                    if !rec.from_agent_key.trim().is_empty() {
                        issuer = Some(rec.from_agent_key.trim().to_string());
                    }
                    if let Some(parent_tkt) = rec.parent_ticket_id.as_deref() {
                        cur_id = parent_tkt;
                        continue;
                    }
                }
                break;
            }
            issuer
        };
        let snaps: Vec<TaskSnapshot> = {
            let ws_st = self.read_workspaces();
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter(|t| !t.archived && t.subagent_role != Some(ha_types::SubagentRole::Reviewer))
                .filter(|t| {
                    let eff = Self::effective_task_status_in_state(&st, t);
                    ha_operators::escalation_op::is_pending_approval_candidate(
                        eff == TaskStatus::Blocked,
                        eff == TaskStatus::Waiting,
                        t.stage == Some(ha_types::TaskStage::WaitingUser),
                        t.pending_approval.is_some(),
                        t.pending_ask.is_some(),
                        t.waiting_question.is_some(),
                    )
                })
                .filter(|t| {
                    let root_tkt_id = t
                        .ticket_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| s.split('.').next().unwrap_or(s));
                    let ticket_project_id = root_tkt_id
                        .and_then(|id| tickets_by_id.get(id))
                        .map(|rec| rec.project_id.as_str());
                    let owning_proj =
                        Self::resolve_task_owning_project_in_state(&ws_st, &st, t, ticket_project_id);
                    let task_is_global_project = ha_types::is_global_project(&owning_proj);
                    let root_issuer = resolve_root_ticket_issuer(t);
                    let viewer_matches_approval_chain = t.pending_approval.as_ref().is_some_and(|ap| {
                        ap.origin_initiator == key
                            || ap.current_approver == key
                            || (!is_ceo && ap.escalation_chain.iter().any(|layer| layer == key))
                    }) || root_issuer.as_deref() == Some(key);
                    let viewer_matches_direct_actor = t.agent_key.as_deref() == Some(key)
                        || t.current_owner.as_deref() == Some(key)
                        || t.creator_id.as_deref() == Some(key);
                    let viewer_matches_task_project = is_explicit
                        && (owning_proj == proj_prefix
                            || t.project_id.as_deref() == Some(proj_prefix)
                            || t.agent_key
                                .as_deref()
                                .is_some_and(|k| k.starts_with(&proj_agent_prefix))
                            || t.current_owner
                                .as_deref()
                                .is_some_and(|k| k.starts_with(&proj_agent_prefix)));
                    ha_operators::escalation_op::is_approval_visible_to_agent(
                        ha_operators::escalation_op::ApprovalVisibilityFacts {
                            viewer_is_ceo: is_ceo,
                            viewer_is_project_explicit: is_explicit,
                            task_is_global_project,
                            requires_human: t
                                .pending_approval
                                .as_ref()
                                .is_some_and(|ap| ap.requires_human),
                            viewer_matches_approval_chain,
                            viewer_matches_direct_actor,
                            viewer_matches_task_project,
                        },
                    )
                })
                .map(|v| v.as_ref().clone())
                .collect()
        };
        let mut out = self.project_tasks_batch(snaps);
        out.sort_by(|a, b| b.snapshot.updated_at.cmp(&a.snapshot.updated_at));
        out
    }

    /// Single canonical predicate: whether a task genuinely requires HUMAN approval/decision.
    /// Internal agent-to-agent coordination (`requires_human == false`, or non-user-facing
    /// `implicit`/`memory`/`reviewer` tasks without an explicit `requires_human == true` approval)
    /// MUST return `false` and never surface in human approval dialogs or the Approval Inbox.
    pub(crate) fn is_human_approval_required(snap: &TaskSnapshot) -> bool {
        ha_operators::subjects::s11_runtime_projection_plan::is_human_approval_required_pure(
            snap.status,
            snap,
        )
    }

    /// Unified Email-Style Approval Inbox:
    /// Groups all pending approvals across all projects by canonical Project/Workspace name ->
    /// canonical root Ticket (deduplicating cross-project CEO + project restart escalations
    /// for the same Ticket) and clearly shows who issued the Ticket (`issuedBy`).
    pub(crate) fn list_approval_inbox(&self) -> Value {
        let pending_snaps: Vec<TaskSnapshot> = {
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter_map(|t| {
                    if t.archived {
                        return None;
                    }
                    let eff = Self::effective_task_status_in_state(&st, t);
                    if !matches!(eff, TaskStatus::Blocked | TaskStatus::Waiting) {
                        return None;
                    }
                    let mut cloned = t.as_ref().clone();
                    cloned.status = eff;
                    Self::is_human_approval_required(&cloned).then_some(cloned)
                })
                .collect()
        };
        let mut pending_tasks = self.project_tasks_batch(pending_snaps);
        pending_tasks.sort_by(|a, b| b.snapshot.updated_at.cmp(&a.snapshot.updated_at));

        // Prefer human-readable Workspace name (e.g. `routecodex`, `humanagent`, `全局总控处理中心`)
        // over truncated auto-generated project titles or raw `proj--...` IDs.
        let proj_names: std::collections::HashMap<String, String> = {
            let st = self.read_workspaces();
            let mut names = std::collections::HashMap::new();
            for p in &st.workspaces.global_projects {
                names.insert(p.id.clone(), p.name.clone());
            }
            for w in &st.workspaces.workspaces {
                for p in &w.projects {
                    let display = if !w.name.trim().is_empty() {
                        w.name.clone()
                    } else {
                        p.name.clone()
                    };
                    names.insert(p.id.clone(), display);
                }
            }
            names
        };

        let tickets_by_id: std::collections::HashMap<String, ha_types::TicketRecord> = self
            .list_structured_tickets(None)
            .into_iter()
            .map(|t| (t.ticket_id.clone(), t))
            .collect();

        let format_agent_readable = |agent_key: &str| -> String {
            let trimmed = agent_key.trim();
            if trimmed.is_empty() || trimmed == "user" {
                return "用户".to_string();
            }
            if ha_types::is_ceo_agent(trimmed) {
                return format!("CEO（{}）", ha_types::DEFAULT_GLOBAL_PROJECT_NAME);
            }
            let pid = ha_types::project_id_from_agent_key(trimmed);
            let pname = proj_names.get(pid).cloned().unwrap_or_else(|| {
                if ha_types::is_global_project(pid) {
                    ha_types::DEFAULT_GLOBAL_PROJECT_NAME.to_string()
                } else {
                    "项目".to_string()
                }
            });
            match ha_types::ConsoleAgentRole::from_agent_key(trimmed) {
                ha_types::ConsoleAgentRole::Ceo => {
                    format!("CEO（{}）", ha_types::DEFAULT_GLOBAL_PROJECT_NAME)
                }
                ha_types::ConsoleAgentRole::Explicit => format!("{pname} · 交互 Agent"),
                ha_types::ConsoleAgentRole::Implicit => format!("{pname} · 后台编排"),
                ha_types::ConsoleAgentRole::Memory => format!("{pname} · 记忆 Agent"),
                ha_types::ConsoleAgentRole::Patrol => format!("{pname} · 巡检 Agent"),
                ha_types::ConsoleAgentRole::Auditor => format!("{pname} · 深度审计 Auditor"),
                ha_types::ConsoleAgentRole::TechMaster => format!("{pname} · 技术大师 TechMaster"),
            }
        };

        struct TicketGroupAcc {
            ticket_key: String,
            ticket_title: String,
            project_id: String,
            project_name: String,
            issued_by: String,
            issued_by_label: String,
            requested_by: String,
            requested_by_label: String,
            origin_initiator: String,
            created_at: String,
            items: Vec<Value>,
        }

        let mut by_ticket: BTreeMap<String, TicketGroupAcc> = BTreeMap::new();
        for pt in pending_tasks {
            let s = &pt.snapshot;
            let (ticket_key, ticket_title) = self.resolve_lineage_root_key(s);
            let canonical_tkt = tickets_by_id.get(&ticket_key);

            let ap = s.pending_approval.as_ref();
            let raw_proj = {
                let ws_st = self.read_workspaces();
                let st = self.read_scheduler();
                Self::resolve_task_owning_project_in_state(
                    &ws_st,
                    &st,
                    s,
                    canonical_tkt.map(|r| r.project_id.as_str()),
                )
            };
            let proj_name = proj_names
                .get(&raw_proj)
                .cloned()
                .unwrap_or_else(|| {
                    if ha_types::is_global_project(&raw_proj) {
                        ha_types::DEFAULT_GLOBAL_PROJECT_NAME.to_string()
                    } else {
                        "项目".to_string()
                    }
                });
            let requested_by = ap
                .map(|a| a.requested_by.clone())
                .or_else(|| s.agent_key.clone())
                .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
            let origin_initiator = match ap {
                Some(a) => a.origin_initiator.clone(),
                None => match self.try_resolve_origin_initiator(s) {
                    Ok(origin) => origin,
                    Err(err) => {
                        eprintln!(
                            "[ha-runtime][escalation] failed to resolve origin initiator for approval inbox projection of {}: {err}",
                            s.task_id
                        );
                        String::new()
                    }
                },
            };
            let issued_by = canonical_tkt
                .map(|r| r.from_agent_key.clone())
                .filter(|k| !k.trim().is_empty())
                .unwrap_or_else(|| origin_initiator.clone());
            let issued_by_label = format_agent_readable(&issued_by);
            let requested_by_label = format_agent_readable(&requested_by);
            let created_at = ap
                .map(|a| a.created_at.clone())
                .unwrap_or_else(|| s.updated_at.clone());
            let reason = ap
                .map(|a| a.reason.clone())
                .or_else(|| s.waiting_question.clone())
                .unwrap_or_else(|| s.title.clone());
            let options: Vec<String> = s
                .pending_ask
                .as_ref()
                .map(|pa| pa.options.iter().map(|o| o.label.clone()).collect())
                .unwrap_or_default();
            let kind_str = ap
                .map(|a| match a.kind {
                    ApprovalKind::Permission => "permission",
                    ApprovalKind::Feedback => "feedback",
                })
                .unwrap_or("feedback");
            let kind_label = if kind_str == "permission" {
                "权限审批"
            } else if !options.is_empty() {
                "方案裁决（多选）"
            } else {
                "信息补充 / 确认"
            };
            let role_label = match s.subagent_role {
                Some(ha_types::SubagentRole::Worker) => Some("Worker（执行）"),
                Some(ha_types::SubagentRole::Reviewer) => Some("Reviewer（审查）"),
                Some(ha_types::SubagentRole::Auditor) => Some("Auditor（深度审计）"),
                Some(ha_types::SubagentRole::TechMaster) => Some("TechMaster（技术大师）"),
                None => None,
            };
            let directive_summary: String = s.directive.trim().chars().take(240).collect();
            let audit_advice = self
                .read_scheduler()
                .approval_audits
                .get(&s.task_id)
                .cloned();
            let target_path = ap
                .filter(|a| a.kind == ApprovalKind::Permission)
                .and_then(|a| ha_operators::tool_ops::extract_outside_workspace_path(&a.reason));
            let item_val = json!({
                "taskId": s.task_id,
                "approvalId": ap.map(|a| a.approval_id.clone()).unwrap_or_else(|| format!("ask-{}", s.task_id)),
                "projectId": raw_proj,
                "projectName": proj_name,
                "issuedBy": issued_by,
                "issuedByLabel": issued_by_label,
                "originInitiator": origin_initiator,
                "kind": ap.map(|a| json!(a.kind)).unwrap_or_else(|| json!("feedback")),
                "kindLabel": kind_label,
                "subagentRoleLabel": role_label,
                "directiveSummary": directive_summary,
                "workspaceCwd": s.workspace_cwd,
                "targetPath": target_path,
                "status": s.status,
                "title": s.title,
                "reason": reason,
                "options": options,
                "requestedBy": requested_by,
                "requestedByLabel": requested_by_label,
                "createdAt": created_at,
                "auditAdvice": audit_advice,
            });
            let acc = by_ticket
                .entry(ticket_key.clone())
                .or_insert_with(|| TicketGroupAcc {
                    ticket_key: ticket_key.clone(),
                    ticket_title: ticket_title.clone(),
                    project_id: raw_proj.clone(),
                    project_name: proj_name.clone(),
                    issued_by: issued_by.clone(),
                    issued_by_label: issued_by_label.clone(),
                    requested_by: requested_by.clone(),
                    requested_by_label: requested_by_label.clone(),
                    origin_initiator: origin_initiator.clone(),
                    created_at: created_at.clone(),
                    items: Vec::new(),
                });
            if created_at > acc.created_at {
                acc.created_at = created_at;
            }
            acc.items.push(item_val);
        }

        let mut ticket_list: Vec<Value> = by_ticket
            .into_values()
            .map(|g| {
                json!({
                    "ticketKey": g.ticket_key,
                    "ticketTitle": g.ticket_title,
                    "projectId": g.project_id,
                    "projectName": g.project_name,
                    "issuedBy": g.issued_by,
                    "issuedByLabel": g.issued_by_label,
                    "requestedBy": g.requested_by,
                    "requestedByLabel": g.requested_by_label,
                    "originInitiator": g.origin_initiator,
                    "createdAt": g.created_at,
                    "itemCount": g.items.len(),
                    "items": g.items,
                })
            })
            .collect();
        ticket_list.sort_by(|a, b| {
            let ta = a.get("createdAt").and_then(|v| v.as_str()).unwrap_or("");
            let tb = b.get("createdAt").and_then(|v| v.as_str()).unwrap_or("");
            tb.cmp(ta)
        });

        let mut by_proj: BTreeMap<String, (String, Vec<Value>)> = BTreeMap::new();
        let mut total_items = 0usize;
        for t in &ticket_list {
            let pid = t
                .get("projectId")
                .and_then(|v| v.as_str())
                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
                .to_string();
            let pname = t
                .get("projectName")
                .and_then(|v| v.as_str())
                .unwrap_or(&pid)
                .to_string();
            let ic = t.get("itemCount").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            total_items += ic;
            by_proj
                .entry(pid)
                .or_insert_with(|| (pname, Vec::new()))
                .1
                .push(t.clone());
        }
        let projects: Vec<Value> = by_proj
            .into_iter()
            .map(|(pid, (pname, tks))| {
                let ic: usize = tks
                    .iter()
                    .map(|x| x.get("itemCount").and_then(|v| v.as_u64()).unwrap_or(0) as usize)
                    .sum();
                json!({
                    "projectId": pid,
                    "projectName": pname,
                    "ticketCount": tks.len(),
                    "itemCount": ic,
                    "tickets": tks,
                })
            })
            .collect();

        json!({
            "totalTickets": ticket_list.len(),
            "totalItems": total_items,
            "projects": projects,
            "tickets": ticket_list,
        })
    }

    /// Resolve 1..N approval items for a ticket in a single batch submission from the Approval Inbox.
    ///
    /// Each receipt reports the outcome's own decision label, never the decision that was *requested*:
    /// an agent approving a human-only capability is `approve_refused_capability`, not `approved`.
    /// The three states stay distinguishable — `refused ≠ resolved ≠ failed`.
    /// Dispatches an independent read-only Reviewer to audit a pending approval item and return
    /// an actionable recommendation that the user can feed directly back into "Other" to bounce back.
    pub fn start_approval_independent_audit(
        self: &Arc<Self>,
        task_id: &str,
    ) -> Result<Value, KernelError> {
        let snap = self
            .read_scheduler()
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        let pid = snap
            .project_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
        let cwd = snap
            .workspace_cwd
            .clone()
            .or_else(|| self.find_project_cwd(&pid));
        let reviewer_key = ha_types::reviewer_agent_for_project(&pid);
        let reason = snap
            .pending_approval
            .as_ref()
            .map(|a| a.reason.clone())
            .or_else(|| snap.waiting_question.clone())
            .unwrap_or_else(|| snap.title.clone());
        let opts_text = snap
            .pending_ask
            .as_ref()
            .map(|pa| {
                pa.options
                    .iter()
                    .enumerate()
                    .map(|(i, o)| format!("{}. {}", i + 1, o.label))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        let directive = format!(
            "[审批收件箱独立审计 · 只读 Reviewer]\n\
            你是当前项目（{pid}）的独立只读 Reviewer。用户即将对下面这条待审批事项做裁决，请快速核实事实并给出清晰、可直接发回执行方的建议：\n\
            - 待审任务：{}\n\
            - 审批说明：\n{}\n\
            {}\n\n\
            请执行只读核查：\n\
            1. 核对审批说明中的代码事实、阻塞前提与方案优劣，指出是否存在误判、遗漏或更干净的最小根因方案；\n\
            2. 严禁修改任何文件，严禁调用 ask.user / permission.request；核查完成后立即调用 `turn.end(outcome=\"succeeded\", summary=\"...\")`；\n\
            3. `summary` 第一行必须严格以 `VERDICT: APPROVE`、`VERDICT: REVISE` 或 `VERDICT: REJECT` 开头，随后换行给出可直接发回给执行方的明确指令与依据（简洁、具体、可执行）。",
            snap.title,
            reason,
            if opts_text.is_empty() {
                String::new()
            } else {
                format!("- 候选方案：\n{opts_text}")
            }
        );
        let created = self.create_task(
            crate::TaskCreateInput {
                title: format!("[审批独立审计] {}", snap.title),
                directive,
                workspace_cwd: cwd,
                project_id: Some(pid.clone()),
                agent_key: Some(reviewer_key.clone()),
                initial_owner: Some(reviewer_key),
                dispatch_purpose: Some(ha_types::DispatchPurpose {
                    kind: ha_types::DispatchPurposeKind::ApprovalReview,
                    source_task_id: Some(task_id.to_string()),
                    target_id: Some(task_id.to_string()),
                    scope_ids: Vec::new(),
                    memory_review_trigger: None,
                    reconcile_scope: None,
                }),
                subagent_role: Some(ha_types::SubagentRole::Reviewer),
                task_kind: Some(ha_types::TaskKind::Search),
                write_scope: Vec::new(),
                ..Default::default()
            },
            true,
            // Internal orchestration (reviewer subagent for an approval audit), not an external
            // inbound request — it must not be subject to the external target gate.
            crate::CreateTrustLevel::Internal,
        )?;
        let reviewer_tid = created.snapshot.task_id.clone();
        let advice = crate::ApprovalAuditAdvice {
            status: "running".to_string(),
            verdict: "pending".to_string(),
            advice: "已派发独立 Reviewer 核查代码事实与方案...".to_string(),
            reviewer_task_id: Some(reviewer_tid.clone()),
            updated_at: chrono::Utc::now().to_rfc3339(),
        };
        self.write_scheduler()
            .approval_audits
            .insert(task_id.to_string(), advice.clone());
        self.broadcast_update(
            "approval.audit.started",
            json!({ "taskId": task_id, "reviewerTaskId": reviewer_tid }),
        );
        Ok(json!({
            "ok": true,
            "taskId": task_id,
            "reviewerTaskId": reviewer_tid,
            "auditAdvice": advice,
        }))
    }

    /// Callback invoked when an `ApprovalReview` Reviewer finishes.
    pub(crate) fn complete_approval_independent_audit(
        &self,
        snap: &TaskSnapshot,
        outcome: &str,
        summary_note: &str,
    ) -> bool {
        let Some(target_tid) = snap
            .dispatch_purpose
            .as_ref()
            .filter(|d| d.kind == ha_types::DispatchPurposeKind::ApprovalReview)
            .and_then(|d| {
                d.target_id
                    .as_deref()
                    .or(d.source_task_id.as_deref())
                    .filter(|s| !s.is_empty())
            })
        else {
            return false;
        };
        let raw = summary_note.trim();
        let first_line = raw.lines().next().unwrap_or("").trim().to_ascii_uppercase();
        let (verdict, cleaned_advice) = if outcome != "succeeded" {
            (
                "failed".to_string(),
                if raw.is_empty() {
                    "独立 Reviewer 审计未正常完成".to_string()
                } else {
                    raw.to_string()
                },
            )
        } else if first_line.starts_with("VERDICT: REJECT") || first_line.starts_with("VERDICT:REJECT") {
            let body = raw.lines().skip(1).collect::<Vec<_>>().join("\n").trim().to_string();
            ("reject".to_string(), if body.is_empty() { raw.to_string() } else { body })
        } else if first_line.starts_with("VERDICT: REVISE") || first_line.starts_with("VERDICT:REVISE") {
            let body = raw.lines().skip(1).collect::<Vec<_>>().join("\n").trim().to_string();
            ("revise".to_string(), if body.is_empty() { raw.to_string() } else { body })
        } else if first_line.starts_with("VERDICT: APPROVE") || first_line.starts_with("VERDICT:APPROVE") {
            let body = raw.lines().skip(1).collect::<Vec<_>>().join("\n").trim().to_string();
            ("approve".to_string(), if body.is_empty() { raw.to_string() } else { body })
        } else {
            ("revise".to_string(), raw.to_string())
        };
        let advice = crate::ApprovalAuditAdvice {
            status: if outcome == "succeeded" { "done" } else { "failed" }.to_string(),
            verdict,
            advice: cleaned_advice,
            reviewer_task_id: Some(snap.task_id.clone()),
            updated_at: chrono::Utc::now().to_rfc3339(),
        };
        self.write_scheduler()
            .approval_audits
            .insert(target_tid.to_string(), advice.clone());
        let mut close_map = BTreeMap::new();
        close_map.insert("outcome".into(), Value::String(outcome.to_string()));
        close_map.insert("summary".into(), Value::String(summary_note.to_string()));
        close_map.insert("closedBy".into(), Value::String("framework-approval-reviewer".into()));
        if let Err(err) =
            self.store
                .append(&self.store.journal_path(&snap.task_id), "task.closed", close_map)
        {
            eprintln!(
                "[ha-runtime][escalation] failed to append task.closed for approval audit {} (target {target_tid}): {err}",
                snap.task_id
            );
        }
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(&snap.task_id) {
            self.write_scheduler().tasks.insert(snap.task_id.clone(), Arc::new(rebuilt));
        }
        self.broadcast_update(
            "approval.audit.completed",
            json!({ "taskId": target_tid, "reviewerTaskId": snap.task_id, "auditAdvice": advice }),
        );
        true
    }

    pub async fn resolve_approval_inbox_batch(
        self: &Arc<Self>,
        items: Vec<(String, String, Option<String>)>,
        actor: &str,
        channel: ha_types::ApprovalChannel,
    ) -> Value {
        let mut results = Vec::new();
        let mut resolved = 0usize;
        let mut refused = 0usize;
        let mut failed = 0usize;
        for (task_id, decision, note) in items {
            match self
                .resolve_task_approval_decision(
                    &task_id,
                    &decision,
                    actor,
                    note.as_deref(),
                    channel,
                )
                .await
            {
                Ok(resolution) => {
                    let mut receipt = json!({
                        "taskId": task_id,
                        "decision": resolution.outcome.decision_label(),
                        "ok": matches!(resolution.outcome, ApprovalOutcome::Approved),
                    });
                    if let Some(cap) = resolution.outcome.refused_capability() {
                        refused += 1;
                        receipt["refused"] = json!(true);
                        receipt["capability"] = serde_json::to_value(cap)
                            .unwrap_or_else(|_| json!("bulk_delete"));
                        receipt["reason"] = json!(cap.agent_approval_limitation());
                    } else {
                        resolved += 1;
                    }
                    results.push(receipt);
                }
                Err(e) => {
                    failed += 1;
                    results.push(json!({
                        "taskId": task_id,
                        "decision": "failed",
                        "ok": false,
                        "error": e.to_string(),
                    }));
                }
            }
        }
        json!({
            "ok": failed == 0 && refused == 0,
            "resolvedCount": resolved,
            "refusedCount": refused,
            "failedCount": failed,
            "results": results,
        })
    }
}

pub(crate) use approval::ResolveApprovalInput;
pub use escalate_flow::EscalateBlockedOptionsInput;
