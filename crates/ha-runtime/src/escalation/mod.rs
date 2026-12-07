//! Owns runtime approval inbox projection, resolution, and escalation coordination.
//! Inbox methods compose `approval` decisions and `escalate_flow` routing.
//! Coordinates task and checkpoint effects; escalation rules remain in `ha-operators`
//! and approval contracts remain in `ha-types`.
use crate::{KernelRuntime, ProjectedTask};
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::escalation_op::{
    build_escalation_chain_for_origin, clean_ticket_display_title, extract_ticket_id_from_text,
    normalize_approval_options,
};
use ha_operators::task_ops::task_close_op;
use ha_types::{
    default_explicit_agent_for_project, is_global_project, ApprovalKind, ApprovalOutcome,
    CompressedCheckpoint, ImageAttachment, KernelError, PendingApproval, TaskSnapshot, TaskStatus,
    DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

mod approval;
mod escalate_flow;

impl KernelRuntime {
    /// List all blocked/waiting tasks awaiting approval or feedback visible to `agent_key`
    /// (including tasks initiated by `agent_key` even if delegated to a child agent/project).
    pub fn list_pending_approvals_for_agent(&self, agent_key: Option<&str>) -> Vec<ProjectedTask> {
        let all = self.list_tasks(None);
        let key = agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY);
        let is_ceo = ha_types::is_ceo_agent(key);
        let proj_prefix = ha_types::project_id_from_agent_key(key);
        all.into_iter()
            .filter(|t| t.snapshot.subagent_role != Some(ha_types::SubagentRole::Reviewer))
            .filter(|t| matches!(t.snapshot.status, TaskStatus::Blocked | TaskStatus::Waiting))
            .filter(|t| {
                if is_ceo {
                    return true;
                }
                if let Some(ap) = t.snapshot.pending_approval.as_ref() {
                    if ap.origin_initiator == key
                        || ap.current_approver == key
                        || ap.escalation_chain.iter().any(|layer| layer == key)
                    {
                        return true;
                    }
                }
                if ha_types::ConsoleAgentRole::from_agent_key(key)
                    == ha_types::ConsoleAgentRole::Explicit
                    && !proj_prefix.is_empty()
                {
                    return self.task_belongs_to_project(&t.snapshot, proj_prefix);
                }
                t.snapshot.agent_key.as_deref() == Some(key)
                    || t.snapshot.current_owner.as_deref() == Some(key)
                    || t.snapshot.creator_id.as_deref() == Some(key)
            })
            .collect()
    }

    /// Unified Email-Style Approval Inbox:
    /// Groups all pending approvals across all projects by canonical Project/Workspace name ->
    /// canonical root Ticket (deduplicating cross-project CEO + project restart escalations
    /// for the same Ticket) and clearly shows who issued the Ticket (`issuedBy`).
    pub fn list_approval_inbox(&self) -> Value {
        let pending_tasks: Vec<ProjectedTask> = self
            .list_tasks(None)
            .into_iter()
            .filter(|t| !t.snapshot.archived)
            .filter(|t| {
                let is_mem = t
                    .snapshot
                    .agent_key
                    .as_deref()
                    .map(|k| {
                        ha_types::ConsoleAgentRole::from_agent_key(k)
                            == ha_types::ConsoleAgentRole::Memory
                    })
                    .unwrap_or(false)
                    || t.snapshot.creator_id.as_deref() == Some("framework-memory-auditor");
                !is_mem
            })
            .filter(|t| t.snapshot.subagent_role != Some(ha_types::SubagentRole::Reviewer))
            .filter(|t| matches!(t.snapshot.status, TaskStatus::Blocked | TaskStatus::Waiting))
            // Provider/runtime errors without an explicit approval or question are errors,
            // NEVER human approvals (they trigger failover or escalate as errors to parent/issuer).
            .filter(|t| {
                !(t.snapshot.error.is_some()
                    && t.snapshot.pending_approval.is_none()
                    && t.snapshot.waiting_question.is_none()
                    && t.snapshot.pending_ask.is_none())
            })
            // Only surface approvals that genuinely require human approval (`requires_human != false`).
            // Internal Implicit -> Explicit/CEO triage requests stay with Explicit/CEO and do NOT
            // disturb the human Approval Inbox.
            .filter(|t| {
                t.snapshot
                    .pending_approval
                    .as_ref()
                    .map(|a| a.requires_human)
                    .unwrap_or(true)
            })
            .collect();

        // Prefer human-readable Workspace name (e.g. `routecodex`, `humanagent`, `全局总控处理中心`)
        // over truncated auto-generated project titles or raw `proj--...` IDs.
        let (proj_names, registered_projs): (
            std::collections::HashMap<String, String>,
            HashSet<String>,
        ) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut names = std::collections::HashMap::new();
            let mut reg = HashSet::new();
            for p in &st.workspaces.global_projects {
                names.insert(p.id.clone(), p.name.clone());
                reg.insert(p.id.clone());
            }
            for w in &st.workspaces.workspaces {
                for p in &w.projects {
                    let display = if !w.name.trim().is_empty() {
                        w.name.clone()
                    } else {
                        p.name.clone()
                    };
                    names.insert(p.id.clone(), display);
                    reg.insert(p.id.clone());
                }
            }
            (names, reg)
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
                ha_types::ConsoleAgentRole::Explicit => format!("{pname} · 显式 Agent"),
                ha_types::ConsoleAgentRole::Implicit => format!("{pname} · 隐式 Agent"),
                ha_types::ConsoleAgentRole::Memory => format!("{pname} · 记忆 Agent"),
                ha_types::ConsoleAgentRole::Patrol => format!("{pname} · 巡检 Agent"),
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

            // Resolve canonical target project (prefer registered project from TicketRecord or task)
            let raw_proj = canonical_tkt
                .map(|r| r.project_id.clone())
                .filter(|p| registered_projs.contains(p))
                .or_else(|| {
                    s.project_id
                        .clone()
                        .filter(|p| registered_projs.contains(p))
                })
                .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
            let proj_name = proj_names
                .get(&raw_proj)
                .cloned()
                .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_NAME.to_string());

            let ap = s.pending_approval.as_ref();
            let requested_by = ap
                .map(|a| a.requested_by.clone())
                .or_else(|| s.agent_key.clone())
                .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string());
            let origin_initiator = ap
                .map(|a| a.origin_initiator.clone())
                .unwrap_or_else(|| self.resolve_origin_initiator(s));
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
                Some(ha_types::SubagentRole::Planner) => Some("Planner（规划）"),
                Some(ha_types::SubagentRole::Worker) => Some("Worker（执行）"),
                Some(ha_types::SubagentRole::Reviewer) => Some("Reviewer（审查）"),
                Some(ha_types::SubagentRole::Auditor) => Some("Auditor（深度审计）"),
                None => None,
            };
            let directive_summary: String = s.directive.trim().chars().take(240).collect();
            let item_val = json!({
                "taskId": s.task_id,
                "approvalId": ap.map(|a| a.approval_id.clone()).unwrap_or_else(|| format!("ask-{}", s.task_id)),
                "kind": ap.map(|a| json!(a.kind)).unwrap_or_else(|| json!("feedback")),
                "kindLabel": kind_label,
                "subagentRoleLabel": role_label,
                "directiveSummary": directive_summary,
                "workspaceCwd": s.workspace_cwd,
                "status": s.status,
                "title": s.title,
                "reason": reason,
                "options": options,
                "requestedBy": requested_by,
                "requestedByLabel": requested_by_label,
                "createdAt": created_at,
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
