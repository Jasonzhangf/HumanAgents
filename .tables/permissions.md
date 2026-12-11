---
module: permissions
mode: manual
updated_at: 2026-12-11T03:56:54Z
verified_commit: 6d656ec90
source_paths:
  - crates/ha-config/src/tools.rs
  - crates/ha-operators/src/fsm/approval_policy_op.rs
  - crates/ha-operators/src/fsm/turn_tool_policy_op.rs
  - crates/ha-operators/src/fsm/task_fsm_op.rs
---
# Role x Channel Permission Matrix

## Permissions

| Actor | Channel | Target | Effect | Guard | Source |
| --- | --- | --- | --- | --- | --- |
| human | http_ui | task.stop | allow | live_task_only | crates/ha-operators/src/fsm/task_fsm_op.rs:93 |
| human | http_ui | task.archive | allow | closed_or_terminal_only | crates/ha-operators/src/fsm/task_fsm_op.rs:93 |
| human | http_ui | memory.approve | allow | human_only_law | crates/ha-operators/src/fsm/memory_approval_fsm_op.rs:27 |
| ceo | agent | task.create | allow | explicit_or_ceo_target_only | crates/ha-config/src/tools.rs:8 |
| explicit | agent | task.handoff | allow | owner_epoch_cas | crates/ha-config/src/tools.rs:74 |
| explicit | agent | task.resume | allow | live_or_paused_only | crates/ha-operators/src/fsm/task_fsm_op.rs:93 |
| explicit | agent | task.update | allow | non_closed_only | crates/ha-operators/src/fsm/task_fsm_op.rs:413 |
| explicit | agent | task.close | allow | no_live_subtasks | crates/ha-operators/src/fsm/task_fsm_op.rs:297 |
| implicit | agent | task.close | deny | subagent_cannot_self_close | crates/ha-config/src/tools.rs:110 |
| all_agents | agent | task.inspect | allow | scoped_read | crates/ha-config/src/tools.rs:8 |
| all_agents | agent | plan.update | allow | live_task_only | crates/ha-config/src/tools.rs:8 |
| reviewer | agent | review.write_report | allow | review_md_contract | crates/ha-config/src/tools.rs:110 |
| all_agents | agent | turn.end | allow | bound_ticket_conservation | crates/ha-operators/src/fsm/task_fsm_op.rs:435 |
| explicit | agent | ticket.create | allow | active_bug_if_non_simple | crates/ha-config/src/tools.rs:74 |
| all_agents | agent | ticket.list | allow | readonly_query | crates/ha-config/src/tools.rs:8 |
| explicit | agent | ticket.update | allow | ticket_holder_only | crates/ha-config/src/tools.rs:74 |
| explicit | agent | ticket.resolve | allow | ticket_resolve_guard | crates/ha-operators/src/fsm/ticket_fsm_op.rs:181 |
| explicit | agent | ticket.reject | allow | active_ticket_only | crates/ha-operators/src/fsm/ticket_fsm_op.rs:181 |
| all_agents | agent | bug.search | allow | readonly_query | crates/ha-config/src/tools.rs:8 |
| explicit | agent | bug.create | allow | project_scoped | crates/ha-config/src/tools.rs:74 |
| explicit | agent | bug.reopen | allow | clears_stale_resolution | crates/ha-operators/src/fsm/bug_fsm_op.rs:28 |
| explicit | agent | bug.update | allow | no_active_tickets_on_close | crates/ha-operators/src/fsm/bug_fsm_op.rs:87 |
| all_agents | agent | timer.schedule | allow | bounded_timer | crates/ha-config/src/tools.rs:8 |
| explicit | agent | patrol.status | allow | readonly_query | crates/ha-config/src/tools.rs:74 |
| explicit | agent | patrol.subscribe | allow | project_scoped | crates/ha-config/src/tools.rs:74 |
| explicit | agent | patrol.unsubscribe | allow | project_scoped | crates/ha-config/src/tools.rs:74 |
| explicit | agent | patrol.create | allow | project_scoped | crates/ha-config/src/tools.rs:74 |
| explicit | agent | patrol.list | allow | readonly_query | crates/ha-config/src/tools.rs:74 |
| explicit | agent | patrol.update | allow | project_scoped | crates/ha-config/src/tools.rs:74 |
| explicit | agent | patrol.delete | allow | project_scoped | crates/ha-config/src/tools.rs:74 |
| explicit | agent | patrol.trigger | allow | patrol_fsm_gate | crates/ha-operators/src/fsm/patrol_fsm_op.rs:31 |
| explicit | agent | patrol.silence | allow | extend_only_min_300s | crates/ha-operators/src/patrol_pool_op.rs:117 |
| implicit | agent | permission.request | allow | routes_to_explicit_or_human | crates/ha-config/src/tools.rs:110 |
| explicit | agent | approval.approve | allow | human_channel_for_human_only | crates/ha-operators/src/fsm/task_fsm_op.rs:341 |
| explicit | agent | approval.reject | allow | preserves_contract_for_manager | crates/ha-operators/src/fsm/task_fsm_op.rs:341 |
| explicit | agent | approval.escalate | allow | requires_existing_approval | crates/ha-operators/src/fsm/task_fsm_op.rs:341 |
| explicit | agent | ask.user | allow | active_ceo_node_only | crates/ha-operators/src/fsm/turn_tool_policy_op.rs:68 |
| implicit | agent | ask.user | deny | implicit_must_use_ask_agent | crates/ha-operators/src/fsm/task_fsm_op.rs:341 |
| implicit | agent | ask.agent | allow | routes_to_creator_only | crates/ha-config/src/tools.rs:110 |
| auditor | agent | ask.agent | deny | readonly_auditor_isolation | crates/ha-operators/src/fsm/turn_tool_policy_op.rs:68 |
| all_agents | agent | comm.inbox | allow | readonly_query | crates/ha-config/src/tools.rs:8 |
| all_agents | agent | comm.send | allow | explicit_coalesce_only | crates/ha-config/src/tools.rs:8 |
| explicit | agent | user.reply | allow | same_channel_reply | crates/ha-config/src/tools.rs:74 |
| explicit | agent | qqbot.send | allow | configured_channel_only | crates/ha-config/src/tools.rs:74 |
| all_agents | agent | scope.status | allow | readonly_query | crates/ha-config/src/tools.rs:8 |
| explicit | agent | policy.manage | allow | explicit_or_ceo_policy | crates/ha-config/src/tools.rs:74 |
| all_agents | agent | board.read | allow | readonly_query | crates/ha-config/src/tools.rs:8 |
| all_agents | agent | session.list | allow | readonly_query | crates/ha-config/src/tools.rs:8 |
| all_agents | agent | checkpoint.search | allow | readonly_query | crates/ha-config/src/tools.rs:8 |
| all_agents | agent | checkpoint.read | allow | readonly_query | crates/ha-config/src/tools.rs:8 |
| explicit | agent | checkpoint.edit | allow | active_task_only | crates/ha-config/src/tools.rs:74 |
| explicit | agent | checkpoint.prune | allow | active_task_only | crates/ha-config/src/tools.rs:74 |
| all_agents | agent | inbox.list | allow | readonly_query | crates/ha-config/src/tools.rs:8 |
| explicit | agent | inbox.claim | allow | inbox_fsm_claim | crates/ha-operators/src/fsm/inbox_fsm_op.rs:20 |
| explicit | agent | inbox.complete | allow | inbox_fsm_complete | crates/ha-operators/src/fsm/inbox_fsm_op.rs:20 |
| memory | agent | memory.commit_default | allow | memory_root_only | crates/ha-config/src/tools.rs:236 |
| memory | agent | memory.propose_approval | allow | human_approve_required | crates/ha-operators/src/fsm/memory_approval_fsm_op.rs:27 |
| ceo | agent | workspace.create | allow | explicit_project_registration | crates/ha-config/src/tools.rs:8 |
| all_agents | agent | web.search | allow | non_blocking_side_branch | crates/ha-config/src/tools.rs:8 |
| all_agents | agent | web.fetch | allow | non_blocking_side_branch | crates/ha-config/src/tools.rs:8 |
| explicit | agent | remote.machines | allow | readonly_cluster_query | crates/ha-config/src/tools.rs:74 |
| explicit | agent | remote.exec | allow | zterm_credential_and_safety | crates/ha-config/src/tools.rs:74 |
| ceo | agent | node.upgrade | allow | cluster_ota_only | crates/ha-config/src/tools.rs:8 |
| explicit | agent | browser.nodes | allow | readonly_query | crates/ha-config/src/tools.rs:74 |
| explicit | agent | browser.op | allow | arbitrator_agent_active | crates/ha-operators/src/browser_bridge_op.rs:332 |
| explicit | agent | browser.takeover | allow | arbitrator_human_handoff | crates/ha-operators/src/browser_bridge_op.rs:332 |
| explicit | agent | vault.request_credential | allow | explicit_only | crates/ha-config/src/tools.rs:74 |
| external_acp | acp | task.create | allow | explicit_only_target_gate | crates/ha-runtime/src/task_lifecycle/create.rs:1 |
| memory | agent | filesystem.write | deny | memory_root_only | crates/ha-config/src/tools.rs:236 |
| human | http_ui | task.resume | allow | paused_or_resumable_only | crates/ha-server/src/routes/resource_op.rs:321 |
| human | http_ui | task.reopen | allow | terminal_task_only | crates/ha-server/src/routes/resource_op.rs:322 |
| human | http_ui | task.close | allow | actor_required | crates/ha-server/src/routes/resource_op.rs:323 |
| human | http_ui | task.unarchive | allow | archived_task_only | crates/ha-server/src/routes/resource_op.rs:325 |
| human | http_ui | task.remove | allow | human_ui_only | crates/ha-server/src/routes/resource_op.rs:326 |
| human | http_ui | task.inspect_stall | allow | target_required | crates/ha-server/src/routes/resource_op.rs:327 |
| human | http_ui | task.audit | allow | human_ui_only | crates/ha-server/src/routes/resource_op.rs:328 |
| human | http_ui | task.audit_rework | allow | human_ui_only | crates/ha-server/src/routes/resource_op.rs:329 |
| human | http_ui | bug.reopen | allow | reason_required | crates/ha-server/src/routes/resource_op.rs:330 |
| human | http_ui | bug.review | allow | human_ui_only | crates/ha-server/src/routes/resource_op.rs:331 |
| human | http_ui | bug.update | allow | status_valid_only | crates/ha-server/src/routes/resource_op.rs:332 |
| human | http_ui | design.stop | allow | design_fsm_gate | crates/ha-server/src/routes/resource_op.rs:333 |
| human | http_ui | design.finalize | allow | design_fsm_gate | crates/ha-server/src/routes/resource_op.rs:334 |
| human | http_ui | design.continue | allow | design_fsm_gate | crates/ha-server/src/routes/resource_op.rs:335 |
| human | http_ui | design.interject | allow | design_fsm_gate | crates/ha-server/src/routes/resource_op.rs:336 |
| human | http_ui | design.delete | allow | design_fsm_gate | crates/ha-server/src/routes/resource_op.rs:337 |
| human | http_ui | design.deliver_ticket | allow | design_fsm_gate | crates/ha-server/src/routes/resource_op.rs:338 |
| human | http_ui | design.deliver_bug | allow | kind_required | crates/ha-server/src/routes/resource_op.rs:339 |
| human | http_ui | memory.remove | allow | human_only_law | crates/ha-server/src/routes/resource_op.rs:341 |
| human | http_ui | patrol.trigger | allow | patrol_fsm_gate | crates/ha-server/src/routes/resource_op.rs:342 |
| human | http_ui | patrol.delete | allow | human_ui_only | crates/ha-server/src/routes/resource_op.rs:343 |