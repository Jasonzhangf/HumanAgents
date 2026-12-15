//! S4 Execution runtime Subject (`S4_EXECUTION`, layer `L2Execution`).
//!
//! Orchestrates pure `ha_operators::subjects::s4_execution` chips (`S4_TASK_CREATE_ADMISSION`,
//! `S4_TASK_WAKEUP`, `S4_TASK_MUTATION`) and delegates all Task journal/state writes to
//! single-owner `task_lifecycle` helpers without bypassing storage invariants.

use crate::{CreateTrustLevel, KernelRuntime, ProjectedTask};
use ha_operators::subjects::s4_execution::{
    s4_task_create_admission, s4_task_mutation, s4_task_wakeup, BoundTicketFacts,
    TaskCreateAdmissionRequest, TaskMutationRequest, TaskWakeupRequest,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    KernelError, SubagentRole, TaskCreateTrust, TaskMutationMode, TaskStage, TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Authoritative S4 runtime Task creation entrypoint backed by `S4_TASK_CREATE_ADMISSION`.
pub fn create_task_via_chip(
    rt: &Arc<KernelRuntime>,
    input: TaskCreateInput,
    auto_dispatch: bool,
    trust: CreateTrustLevel,
    wait_graph_prevalidated: bool,
) -> Result<ProjectedTask, KernelError> {
    let trust_port = match trust {
        CreateTrustLevel::External => TaskCreateTrust::External,
        CreateTrustLevel::Internal => TaskCreateTrust::Internal,
    };

    let reviewer_parent_snapshot = if input.subagent_role == Some(SubagentRole::Reviewer) {
        input
            .parent_task_id
            .as_deref()
            .and_then(|pid| rt.store.rebuild_task_snapshot(pid))
    } else {
        None
    };

    let bound_ticket = input
        .ticket_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|tid| rt.get_structured_ticket(tid))
        .map(|t| BoundTicketFacts {
            ticket_id: t.ticket_id,
            project_id: t.project_id,
            kind: t.kind,
            status: t.status,
            has_bugs: !t.bug_ids.is_empty(),
        });

    let fallback_task_id = format!("task-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let req = TaskCreateAdmissionRequest {
        input: input.clone(),
        trust: trust_port,
        auto_dispatch,
        wait_graph_prevalidated,
        fallback_task_id,
        reviewer_parent_snapshot,
        bound_ticket,
    };

    let admitted = {
        let st = rt.read_state();
        s4_task_create_admission()
            .run(&st.tasks, req)
            .map_err(KernelError::Invalid)??
    };

    rt.persist_admitted_task_create(input, &admitted)
}

/// Authoritative S4 runtime Task wakeup entrypoint backed by `S4_TASK_WAKEUP`.
pub fn wake_task_via_chip(
    rt: &Arc<KernelRuntime>,
    task_id: &str,
    input_text: &str,
    reopen_reason: &str,
    progress_note: Option<&str>,
    source: &str,
    delivery_event_id: Option<&str>,
) -> Result<bool, KernelError> {
    let clean_ev = delivery_event_id
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (snapshot, is_active) = {
        let st = rt.read_state();
        (st.tasks.get(task_id).cloned(), st.active.contains(task_id))
    };
    let already_persisted_in_input = match clean_ev {
        Some(ev_id) if snapshot.is_some() => rt.has_persisted_task_input_event(task_id, ev_id),
        _ => false,
    };

    let admitted = s4_task_wakeup()
        .run(
            &(),
            TaskWakeupRequest {
                task_id: task_id.to_string(),
                snapshot,
                is_active,
                already_persisted_in_input,
                reopen_reason: reopen_reason.to_string(),
                progress_note: progress_note.map(ToString::to_string),
                source: source.to_string(),
                delivery_event_id: clean_ev.map(ToString::to_string),
            },
        )
        .map_err(KernelError::Invalid)?;

    rt.apply_admitted_task_wakeup(&admitted, input_text)
}

/// Authoritative S4 runtime Task mutation (`task.update`) entrypoint backed by `S4_TASK_MUTATION`.
#[allow(clippy::too_many_arguments)]
pub async fn mutate_task_via_chip(
    rt: &Arc<KernelRuntime>,
    target_task_id: &str,
    caller_task_id: &str,
    caller_agent_key: &str,
    title: Option<&str>,
    progress_note: Option<&str>,
    directive: Option<&str>,
    stage: Option<&str>,
    delivery_mode: Option<&str>,
) -> Result<Value, String> {
    let target_snapshot = rt.get_task(target_task_id).map(|p| p.snapshot);
    let origin_anchor = target_snapshot.as_ref().and_then(|task| {
        if task.subagent_role.is_some() {
            rt.origin_reference(target_task_id)
        } else {
            rt.resolve_origin_anchor_for_task(target_task_id)
        }
    });
    let existing_queued_followup_id = target_snapshot.as_ref().and_then(|snap| {
        let st = rt.read_state();
        st.tasks.values().find_map(|t| {
            (!t.archived
                && t.stage != Some(TaskStage::Closed)
                && matches!(t.status, TaskStatus::Created | TaskStatus::Queued)
                && t.parent_task_id == snap.parent_task_id
                && t.depends_on.iter().any(|d| d == target_task_id)
                && t.write_scope == snap.write_scope)
                .then(|| t.task_id.clone())
        })
    });

    let admitted = s4_task_mutation().run(
        &(),
        TaskMutationRequest {
            target_task_id: target_task_id.to_string(),
            caller_task_id: caller_task_id.to_string(),
            caller_agent_key: caller_agent_key.to_string(),
            target_snapshot: target_snapshot.clone(),
            origin_anchor,
            title: title.map(ToString::to_string),
            progress_note: progress_note.map(ToString::to_string),
            directive: directive.map(ToString::to_string),
            stage: stage.map(ToString::to_string),
            delivery_mode: delivery_mode.map(ToString::to_string),
            existing_queued_followup_id,
        },
    )?;

    let tid = admitted.task.task_id();
    match admitted.mode {
        TaskMutationMode::QueueFollowup => {
            let dir_text = admitted
                .aligned_directive
                .as_deref()
                .ok_or_else(|| "missing aligned directive for queue followup".to_string())?;
            let follow_title = admitted
                .followup_title
                .as_deref()
                .ok_or_else(|| "missing followup title".to_string())?
                .to_string();
            if let Some(ref dup_id) = admitted.dedupe_followup_task_id {
                let mut um = BTreeMap::new();
                um.insert("updatedBy".into(), Value::String(caller_agent_key.to_string()));
                um.insert("title".into(), Value::String(follow_title));
                um.insert("directive".into(), Value::String(dir_text.to_string()));
                rt.persist_task_update_with_broadcast(
                    dup_id,
                    um,
                    json!({ "taskId": dup_id, "dedupedQueuedFollowup": true }),
                )
                .map_err(|e| e.to_string())?;
                return Ok(json!({
                    "updated": true,
                    "deduped": true,
                    "deliveryMode": "queue",
                    "queuedAfterTaskId": tid,
                    "taskId": dup_id,
                    "editableInQueue": true,
                }));
            }
            let snap = target_snapshot.expect("target snapshot validated by S4_TASK_MUTATION");
            let created = rt
                .create_task(
                    TaskCreateInput {
                        title: follow_title,
                        directive: dir_text.to_string(),
                        project_id: snap.project_id,
                        parent_task_id: snap.parent_task_id,
                        ticket_id: snap.ticket_id,
                        creator_id: Some(caller_agent_key.to_string()),
                        initial_owner: snap.agent_key.clone(),
                        agent_key: snap.agent_key,
                        workspace_cwd: snap.workspace_cwd,
                        subagent_role: snap.subagent_role,
                        task_kind: snap.task_kind,
                        depends_on: vec![tid.to_string()],
                        write_scope: snap.write_scope,
                        ..Default::default()
                    },
                    true,
                    CreateTrustLevel::Internal,
                )
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "updated": true,
                "deliveryMode": "queue",
                "queuedAfterTaskId": tid,
                "taskId": created.snapshot.task_id,
                "editableInQueue": true,
            }))
        }
        TaskMutationMode::SteerActive => {
            let dir_text = admitted
                .aligned_directive
                .as_deref()
                .ok_or_else(|| "missing aligned directive for steer".to_string())?;
            let steered = rt
                .steer_task(tid, dir_text, Vec::new())
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "updated": true,
                "steered": true,
                "deliveryMode": "steer",
                "taskId": tid,
                "task": steered,
            }))
        }
        TaskMutationMode::PatchInPlace => {
            if admitted.unarchive_before_patch {
                rt.set_task_archived(tid, false)
                    .map_err(|e| e.to_string())?;
            }
            if admitted.reopen_before_patch {
                rt.reopen_task_by_actor(tid, caller_agent_key)
                    .map_err(|e| e.to_string())?;
            }
            let mut upd = BTreeMap::new();
            if let Some(ref t) = admitted.title {
                upd.insert("title".into(), Value::String(t.clone()));
            }
            if let Some(ref n) = admitted.progress_note {
                upd.insert("progressNote".into(), Value::String(n.clone()));
            }
            if let Some(ref d) = admitted.aligned_directive {
                upd.insert("directive".into(), Value::String(d.clone()));
            }
            if let Some(ref s) = admitted.patch_stage {
                upd.insert("stage".into(), Value::String(s.clone()));
            }
            rt.persist_task_update(tid, upd)
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "updated": true,
                "editedInQueue": admitted.edited_in_queue,
                "taskId": tid,
            }))
        }
    }
}
