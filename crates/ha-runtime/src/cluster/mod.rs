//! Owns runtime coordination of cluster leases, peer synchronization, and reports.
//! `lease` handles persisted cluster state and leadership; `sync` handles exchanges.
//! Cluster adapters use `OrchestrationGateway` as the single entry to orchestration;
//! cluster protocol transformations remain in `ha-operators`.
use crate::workspace::write_file_atomic;
use crate::{KernelRuntime, OrchestrationGateway};
use ha_operators::cluster_op::{
    apply_cluster_envelope, apply_ticket_report, drain_outbox_for_peer, enqueue_outbox_item,
    evaluate_lease_timeout, promote_to_active_ceo, record_incoming_ticket_dispatch,
    refresh_peer_liveness, ClusterEnvelope, ClusterEnvelopeKind, ClusterNodeRole, ClusterState,
    ClusterTicketDispatch, ClusterTicketReport, CrossMachineTicketRecord, CrossMachineTicketStatus,
    EnvelopeApplyOutcome, LeaseCheckOutcome, PendingClusterOutboxItem,
    CLUSTER_PROTOCOL_VERSION, CLUSTER_TICKET_DISPATCH_PROTOCOL, CLUSTER_TICKET_REPORT_PROTOCOL,
    DEFAULT_CEO_LEASE_TTL_MS, DEFAULT_HEARTBEAT_INTERVAL_MS,
};
use ha_types::KernelError;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};


mod lease;
mod sync;
pub(crate) use lease::{load_initial_cluster_state, now_epoch_ms};
pub use sync::ProviderErrorReport;
#[cfg(test)]
mod provider_error_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn receive_provider_error_report_routes_to_ceo_and_deduplicates() {
        let dir = std::env::temp_dir().join(format!(
            "ha-prov-err-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, true);

        let report = ProviderErrorReport {
            source_node_id: "homewrt".into(),
            task_id: "task-92276845".into(),
            task_title: "Ticket [tkt-ceo-0001] 网络巡检".into(),
            project_id: Some("proj-d2dc3313".into()),
            agent_key: "proj-d2dc3313:explicit".into(),
            provider_id: "rcc-responses".into(),
            model: "gpt-5.4".into(),
            code: "provider.network".into(),
            message: "error sending request for url (http://127.0.0.1:4444/v1/responses)".into(),
            tried_providers: vec!["rcc-responses".into()],
            ticket_id: Some("tkt-ceo-0001".into()),
            error_sample_path: None,
        };

        let r1 = rt
            .receive_provider_error_report(report.clone())
            .expect("first report should create CEO task");
        assert_eq!(r1["ok"], true);
        assert_eq!(r1["deduplicated"], false);
        let ceo_tid = r1["ceoTaskId"].as_str().expect("ceoTaskId").to_string();
        let ceo_task = rt.get_task(&ceo_tid).expect("CEO task must exist");
        assert_eq!(
            ceo_task.snapshot.agent_key.as_deref(),
            Some(ha_types::DEFAULT_CEO_AGENT_KEY)
        );
        assert!(ceo_task.snapshot.title.contains("homewrt"));
        assert!(ceo_task.snapshot.directive.contains("127.0.0.1:4444"));

        // Second identical report while CEO task is still open must deduplicate.
        let r2 = rt
            .receive_provider_error_report(report)
            .expect("second report should deduplicate");
        assert_eq!(r2["deduplicated"], true);
        assert_eq!(r2["ceoTaskId"], ceo_tid);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
