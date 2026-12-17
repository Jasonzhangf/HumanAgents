//! Public-entry regression for the origin side of remote engineering delivery.

use ha_runtime::KernelRuntime;
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::CreateTrustLevel;
use ha_types::{SubagentRole, TaskKind, ToolCall};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn args(value: Value) -> BTreeMap<String, Value> {
    value.as_object().unwrap().iter().map(|(key, value)| (key.clone(), value.clone())).collect()
}

struct TestRoots(Vec<PathBuf>);

impl Drop for TestRoots {
    fn drop(&mut self) {
        for root in &self.0 {
            let _ = std::fs::remove_dir_all(root);
        }
    }
}

#[tokio::test]
async fn remote_engineering_delivery_returns_to_origin_once_and_recovers_report_replay() {
    let origin_root = std::env::temp_dir().join(format!(
        "ha-flow-remote-origin-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let remote_root = std::env::temp_dir().join(format!(
        "ha-flow-remote-peer-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let _roots = TestRoots(vec![origin_root.clone(), remote_root.clone()]);
    std::fs::create_dir_all(&origin_root).unwrap();
    std::fs::create_dir_all(&remote_root).unwrap();
    std::fs::write(
        origin_root.join("node.json"),
        serde_json::json!({"nodeId":"origin","role":"active_ceo","leaseEpoch":4,"port":10086}).to_string(),
    )
    .unwrap();
    std::fs::write(
        remote_root.join("node.json"),
        serde_json::json!({"nodeId":"executor","role":"local_president","leaseEpoch":4,"port":10086}).to_string(),
    )
    .unwrap();

    let origin = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(origin_root.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let remote = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(remote_root.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let origin_project = origin
        .create_workspace_with_machine("origin-work", origin_root.to_str().unwrap(), None, None)
        .projects[0]
        .id
        .clone();
    let workspace = remote.create_workspace_with_machine("remote-work", remote_root.to_str().unwrap(), None, None);
    let project_id = workspace.projects[0].id.clone();
    let peer_snapshot = remote.build_local_infra_envelope(
        ha_operators::cluster_op::ClusterEnvelopeKind::InfraSyncSnapshot,
        Some("origin".into()),
    );
    origin.receive_cluster_envelope(peer_snapshot).unwrap();
    assert!(origin.cluster_status().peers.get("executor").is_some_and(|peer| peer.online));
    let origin_feature = origin
        .create_bug(
            Some(&origin_project),
            ha_types::BugKind::Feature,
            "Origin engineering commitment",
            "The originating task owns this Feature archive",
            None,
            None,
            vec![],
            vec![],
            "user",
        )
        .unwrap();
    let feature = remote
        .create_bug(
            Some(&project_id),
            ha_types::BugKind::Feature,
            "Remote engineering delivery",
            "Build and verify the remote change",
            None,
            None,
            vec![],
            vec![],
            "user",
        )
        .unwrap();
    let origin_task = origin
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "Dispatch remote engineering work".into(),
                directive: "Return the verified remote delivery to this task".into(),
                project_id: Some(origin_project.clone()),
                agent_key: Some(format!("{origin_project}:explicit")),
                initial_owner: Some(format!("{origin_project}:explicit")),
                task_kind: Some(ha_types::TaskKind::Coding),
                bug_ids: vec![origin_feature.bug_id],
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap()
        .snapshot;

    let dispatched = origin
        .dispatch_cross_machine_ticket(
            "executor",
            &origin_task.task_id,
            &project_id,
            "Remote engineering delivery",
            "Build and verify the remote change",
            "dev",
            &[feature.bug_id.clone()],
            None,
            Some("flow-remote-origin-ticket".into()),
        )
        .unwrap();
    assert!(origin.cluster_status().pending_outbox.iter().any(|item| {
        item.topic == ha_operators::cluster_op::CLUSTER_TICKET_DISPATCH_PROTOCOL
            && item.payload.get("ticketId").and_then(Value::as_str)
                == Some("flow-remote-origin-ticket")
    }), "online dispatch must persist its original message in outbox before attempting delivery");
    tokio::task::yield_now().await;
    assert!(origin.cluster_status().pending_outbox.iter().any(|item| {
        item.topic == ha_operators::cluster_op::CLUSTER_TICKET_DISPATCH_PROTOCOL
            && item.payload.get("ticketId").and_then(Value::as_str)
                == Some("flow-remote-origin-ticket")
    }), "failed immediate delivery must retain the exact dispatch for reconnect recovery");

    let origin_ticket = origin
        .list_structured_tickets(None)
        .into_iter()
        .find(|ticket| ticket.ticket_id == "flow-remote-origin-ticket");
    assert!(
        origin_ticket.is_some(),
        "the dispatch entry must persist the originating structured Ticket that the eventual verified remote report settles"
    );
    let ticket = origin_ticket.unwrap();
    assert_eq!(ticket.from_task_id.as_deref(), Some(origin_task.task_id.as_str()));
    assert_eq!(ticket.bug_ids.len(), 1, "origin Ticket must retain its task's structured Feature association");

    let protocol_dispatch = dispatched["dispatch"].clone();
    let accepted = remote.receive_cross_machine_ticket_dispatch(
        serde_json::from_value(protocol_dispatch).unwrap(),
    ).unwrap();
    let local_ticket_id = accepted["localTicketId"].as_str().unwrap().to_string();
    let implicit = ha_types::default_implicit_agent_for_project(&project_id);
    let explicit = ha_types::default_explicit_agent_for_project(&project_id);
    let worker = remote.create_task(
        ha_operators::task_ops::TaskCreateInput {
            title: "Execute remote engineering delivery".into(),
            directive: "Create remote-result.txt with the requested proof line and verify it before return".into(),
            project_id: Some(project_id.clone()),
            workspace_cwd: Some(remote_root.display().to_string()),
            ticket_id: Some(local_ticket_id.clone()),
            creator_id: Some(explicit.clone()),
            agent_key: Some(implicit.clone()),
            initial_owner: Some(implicit.clone()),
            subagent_role: Some(SubagentRole::Worker),
            task_kind: Some(TaskKind::Coding),
            bug_ids: vec![feature.bug_id.clone()],
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    ).unwrap().snapshot;
    remote.update_structured_ticket(
        &local_ticket_id,
        &explicit,
        Some(ha_types::TicketStatus::InProgress),
        Some(&worker.task_id),
        None,
    ).unwrap();
    let remote_artifact = remote_root.join("remote-result.txt");
    std::fs::write(&remote_artifact, "remote behavior proof\n").unwrap();
    let worker_verification = std::process::Command::new("/bin/sh")
        .args(["-c", "grep -Fxq 'remote behavior proof' remote-result.txt"])
        .current_dir(&remote_root)
        .status()
        .unwrap();
    assert!(worker_verification.success(), "remote worker must execute a successful verification against the produced artifact");
    let reviewer = remote.create_task(
        ha_operators::task_ops::TaskCreateInput {
            title: "Independent review of remote delivery".into(),
            directive: "Independently read remote-result.txt and rerun its verification".into(),
            project_id: Some(project_id.clone()),
            workspace_cwd: Some(remote_root.display().to_string()),
            parent_task_id: Some(worker.task_id.clone()),
            ticket_id: Some(local_ticket_id.clone()),
            creator_id: Some(explicit.clone()),
            agent_key: Some(implicit.clone()),
            initial_owner: Some(implicit.clone()),
            subagent_role: Some(SubagentRole::Reviewer),
            task_kind: Some(TaskKind::Search),
            reviewed_delivery_version: Some(worker.delivery_version),
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    ).unwrap().snapshot;
    assert_eq!(std::fs::read_to_string(&remote_artifact).unwrap(), "remote behavior proof\n");
    let reviewer_verification = std::process::Command::new("/bin/sh")
        .args(["-c", "grep -Fxq 'remote behavior proof' remote-result.txt"])
        .current_dir(&remote_root)
        .status()
        .unwrap();
    assert!(reviewer_verification.success(), "reviewer must independently execute the delivery assertion");
    let worker_end = remote.handle_kernel_tool(
        &worker.task_id,
        &worker,
        &implicit,
        &ToolCall {
            call_id: "remote-worker-return".into(),
            name: "turn.end".into(),
            arguments: args(json!({
                "outcome":"succeeded",
                "deliveryOutcome":"verified_delivered",
                "summary":"Created remote-result.txt and verified its proof line"
            })),
        },
        &[],
    ).await.unwrap();
    assert!(worker_end.ok, "remote worker return must be accepted: {}", worker_end.output);
    let report_write = remote.handle_kernel_tool(
        &reviewer.task_id,
        &reviewer,
        &implicit,
        &ToolCall {
            call_id: "remote-review-report".into(),
            name: "review.write_report".into(),
            arguments: args(json!({"content":"# Remote Review\n\nRead remote-result.txt and independently reran `grep -Fxq 'remote behavior proof' remote-result.txt`; the assertion passed. The report matches the produced artifact and execution evidence. Verdict: ok."})),
        },
        &[],
    ).await.unwrap();
    assert!(report_write.ok, "remote reviewer must write a standalone report: {}", report_write.output);
    let report_path = serde_json::from_str::<Value>(&report_write.output).unwrap()["reportPath"]
        .as_str().unwrap().to_string();
    let reviewer_end = remote.handle_kernel_tool(
        &reviewer.task_id,
        &reviewer,
        &implicit,
        &ToolCall {
            call_id: "remote-review-return".into(),
            name: "turn.end".into(),
            arguments: args(json!({
                "outcome":"succeeded", "verdict":"ok", "reportPath":report_path,
                "summary":"Independent review passed"
            })),
        },
        &[],
    ).await.unwrap();
    assert!(reviewer_end.ok, "remote review receipt must be issued by turn.end: {}", reviewer_end.output);
    let reviewed_worker = remote.get_task(&worker.task_id).unwrap().snapshot;
    assert!(reviewed_worker.review_receipts.iter().any(|receipt| {
        receipt.verdict == "ok"
            && receipt.reviewed_task_id.as_deref() == Some(worker.task_id.as_str())
            && receipt.reviewed_delivery_version == Some(reviewed_worker.delivery_version)
    }), "remote runtime must mint a current independent ReviewReceipt");

    let missing_report_path = PathBuf::from(&report_path);
    let missing_report_backup = missing_report_path.with_extension("md.remote-proof-binding-backup");
    std::fs::rename(&missing_report_path, &missing_report_backup).unwrap();
    let missing_sender_report = remote.send_cross_machine_ticket_report(
        "flow-remote-origin-ticket",
        "completed",
        "This report must be refused while the review file is absent",
        None,
    );
    std::fs::rename(&missing_report_backup, &missing_report_path).unwrap();
    assert!(missing_sender_report.is_err(),
        "sender must read and validate the actual report file before creating a completed return");

    remote.receive_cluster_envelope(origin.build_local_infra_envelope(
        ha_operators::cluster_op::ClusterEnvelopeKind::CeoHeartbeat,
        None,
    )).unwrap();
    let remote_cluster_file = remote_root.join("cluster-state.json");
    let remote_cluster_backup = remote_root.join("cluster-state.remote-report-backup");
    let mut persisted_cluster: Value = serde_json::from_slice(&std::fs::read(&remote_cluster_file).unwrap()).unwrap();
    let accepted_record = persisted_cluster["remoteTickets"]["flow-remote-origin-ticket"].clone();
    let mut historical_outbound = accepted_record.clone();
    historical_outbound["ticketId"] = json!("historical-outbound-ticket");
    historical_outbound["issuerNodeId"] = json!("executor");
    historical_outbound["targetNodeId"] = json!("origin");
    historical_outbound["status"] = json!("dispatched");
    historical_outbound["localTaskId"] = Value::Null;
    let mut broken_inbound = accepted_record;
    broken_inbound["ticketId"] = json!("aaa-broken-inbound-ticket");
    broken_inbound["issuerNodeId"] = json!("origin");
    broken_inbound["targetNodeId"] = json!("executor");
    broken_inbound["localTaskId"] = json!("missing-local-ticket");
    persisted_cluster["remoteTickets"]["historical-outbound-ticket"] = historical_outbound;
    persisted_cluster["remoteTickets"]["aaa-broken-inbound-ticket"] = broken_inbound;
    std::fs::write(&remote_cluster_file, serde_json::to_vec(&persisted_cluster).unwrap()).unwrap();
    std::fs::rename(&remote_cluster_file, &remote_cluster_backup).unwrap();
    std::fs::create_dir(&remote_cluster_file).unwrap();
    assert!(remote.resolve_or_reject_ticket(
        &local_ticket_id,
        &explicit,
        false,
        "Remote change built, verified, and independently reviewed",
    ).is_err(), "Ticket settlement must report the failed cluster-state persistence");
    std::fs::remove_dir(&remote_cluster_file).unwrap();
    std::fs::rename(&remote_cluster_backup, &remote_cluster_file).unwrap();

    drop(remote);
    let remote = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(remote_root.clone()), provider: Some("fake".into()), ..Default::default()
        })),
        true,
    );
    let recovered_report = remote.cluster_status().pending_outbox.iter()
        .find(|item| item.topic == ha_operators::cluster_op::CLUSTER_TICKET_REPORT_PROTOCOL)
        .expect("restart must rebuild the missing report from the persisted terminal Ticket")
        .payload.clone();
    let recovered_report_message_id = recovered_report["messageId"].as_str().unwrap().to_string();
    assert_eq!(
        remote.cluster_status().pending_outbox.iter()
            .filter(|item| item.topic == ha_operators::cluster_op::CLUSTER_TICKET_REPORT_PROTOCOL)
            .count(),
        1,
        "historical outbound and malformed independent records must not prevent exactly one valid return"
    );
    assert!(remote.cluster_status().pending_outbox.iter().any(|item| {
        item.topic == ha_operators::cluster_op::CLUSTER_TICKET_REPORT_PROTOCOL
            && item.payload.get("messageId").and_then(Value::as_str) == Some(recovered_report_message_id.as_str())
    }), "recovered structured report must be in the durable outbox");
    tokio::task::yield_now().await;
    assert!(remote.cluster_status().pending_outbox.iter().any(|item| {
        item.topic == ha_operators::cluster_op::CLUSTER_TICKET_REPORT_PROTOCOL
            && item.payload.get("messageId").and_then(Value::as_str) == Some(recovered_report_message_id.as_str())
    }), "failed immediate report delivery must retain the recovered report for reconnect recovery");
    let remote_report = recovered_report;
    let mut wrong_version: ha_operators::cluster_op::ClusterTicketReport =
        serde_json::from_value(remote_report.clone()).unwrap();
    wrong_version.message_id.push_str("-wrong-version");
    wrong_version.idempotency_key.push_str(":wrong-version");
    wrong_version.review_receipt.as_mut().unwrap().reviewed_delivery_version =
        Some(reviewed_worker.delivery_version.saturating_add(1));
    assert!(origin.receive_cross_machine_ticket_report(wrong_version).is_err(),
        "origin must reject a ReviewReceipt whose version differs from the independently reported current task version");

    let mut missing_report: ha_operators::cluster_op::ClusterTicketReport =
        serde_json::from_value(remote_report.clone()).unwrap();
    missing_report.message_id.push_str("-missing-report");
    missing_report.idempotency_key.push_str(":missing-report");
    missing_report.review_receipt.as_mut().unwrap().report_path =
        Some(remote_root.join("does-not-exist.md").display().to_string());
    assert!(origin.receive_cross_machine_ticket_report(missing_report).is_err(),
        "origin must reject a Markdown path that the sender did not prove exists and meets the report contract");

    let mut legacy_payload = remote_report.clone();
    legacy_payload.as_object_mut().unwrap().remove("deliveryProof");
    let legacy_report: ha_operators::cluster_op::ClusterTicketReport =
        serde_json::from_value(legacy_payload).unwrap();
    assert!(origin.receive_cross_machine_ticket_report(legacy_report).is_err(),
        "an older completed engineering report without sender facts must be explicitly rejected instead of supplemented from its receipt");
    assert!(!origin.list_structured_tickets(None).into_iter()
        .find(|ticket| ticket.ticket_id == "flow-remote-origin-ticket").unwrap().status.is_terminal(),
        "invalid remote review proof must not settle the originating Ticket");
    assert_eq!(origin.store.replay(&origin.store.journal_path(&origin_task.task_id)).iter()
        .filter(|entry| entry.kind == "task.input")
        .count(), 0,
        "invalid remote review proof must not notify the originating task or CEO");

    let cluster_file = origin_root.join("cluster-state.json");
    let cluster_backup = origin_root.join("cluster-state.flow-remote-final-backup");
    std::fs::rename(&cluster_file, &cluster_backup).unwrap();
    std::fs::create_dir(&cluster_file).unwrap();
    let report: ha_operators::cluster_op::ClusterTicketReport = serde_json::from_value(remote_report.clone()).unwrap();
    assert!(origin.receive_cross_machine_ticket_report(report.clone()).is_err(),
        "cluster receipt persistence failure must remain visible after durable Ticket/task facts");
    let delivery_id = format!("remote-ticket-report:{}", remote_report["idempotencyKey"].as_str().unwrap());
    let first_inputs = origin.store.replay(&origin.store.journal_path(&origin_task.task_id)).into_iter()
        .filter(|event| event.kind == "task.input"
            && event.data.get("deliveryEventId").and_then(Value::as_str)
                == Some(delivery_id.as_str()))
        .count();
    assert_eq!(first_inputs, 1, "first verified report must wake the original task once");
    assert_eq!(origin.list_structured_tickets(None).into_iter()
        .find(|ticket| ticket.ticket_id == "flow-remote-origin-ticket").unwrap().status,
        ha_types::TicketStatus::Resolved);
    std::fs::remove_dir(&cluster_file).unwrap();
    std::fs::rename(&cluster_backup, &cluster_file).unwrap();

    drop(origin);
    let origin = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(origin_root.clone()), provider: Some("fake".into()), ..Default::default()
        })),
        true,
    );
    let replayed = origin.receive_cross_machine_ticket_report(report.clone()).unwrap();
    assert_eq!(replayed["ok"], json!(true), "same completed report must be recoverable after process restart");
    let settled = origin.list_structured_tickets(None).into_iter()
        .find(|ticket| ticket.ticket_id == "flow-remote-origin-ticket").unwrap();
    assert_eq!(settled.status, ha_types::TicketStatus::Resolved);
    assert_eq!(settled.remote_report_idempotency_key.as_deref(), remote_report["idempotencyKey"].as_str());
    assert_eq!(settled.remote_delivery_outcome, Some(ha_types::DeliveryOutcome::VerifiedDelivered));
    let proof = settled.remote_delivery_proof.as_ref().unwrap();
    assert_eq!(proof.task_id, worker.task_id);
    assert_eq!(proof.delivery_version, reviewed_worker.delivery_version);
    assert_eq!(proof.review_report_path, report_path);
    assert!(proof.review_report_bytes >= ha_operators::review_op::MIN_REVIEW_REPORT_BYTES);
    let returned_receipt = report.review_receipt.as_ref().unwrap();
    assert!(settled.review_receipts.iter().any(|receipt| {
        receipt.receipt_id == returned_receipt.receipt_id
            && receipt.reviewed_task_id == returned_receipt.reviewed_task_id
            && receipt.reviewed_delivery_version == returned_receipt.reviewed_delivery_version
    }), "restart recovery must retain the remote ReviewReceipt bound to its execution Task and delivery version");
    let input_events = origin.store.replay(&origin.store.journal_path(&origin_task.task_id)).into_iter()
        .filter(|event| event.kind == "task.input"
            && event.data.get("deliveryEventId").and_then(Value::as_str)
                == Some(delivery_id.as_str()))
        .count();
    assert_eq!(input_events, 1, "report replay must not wake a second task or session");
    let duplicate = origin.receive_cross_machine_ticket_report(report).unwrap();
    assert!(duplicate["duplicate"].as_bool().unwrap_or(false),
        "duplicate protocol delivery must be consumed as an idempotent replay");
    assert_eq!(origin.store.replay(&origin.store.journal_path(&origin_task.task_id)).iter()
        .filter(|event| event.kind == "task.input"
            && event.data.get("deliveryEventId").and_then(Value::as_str)
                == Some(delivery_id.as_str()))
        .count(), 1);

}
