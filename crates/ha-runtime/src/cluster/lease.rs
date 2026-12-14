use super::*;
pub(crate) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn cluster_state_path(data_root: &Path) -> PathBuf {
    data_root.join("cluster-state.json")
}

pub(crate) fn load_initial_cluster_state(data_root: &Path) -> ClusterState {
    let now = now_epoch_ms();
    if let Ok(raw) = std::fs::read_to_string(cluster_state_path(data_root)) {
        if let Ok(mut parsed) = serde_json::from_str::<ClusterState>(&raw) {
            if parsed.last_ceo_heartbeat_ms == 0 {
                parsed.last_ceo_heartbeat_ms = now;
            }
            return parsed;
        }
    }
    // Fallback to persisted node.json written by `humanagent-rs daemon install`
    if let Ok(raw) = std::fs::read_to_string(data_root.join("node.json")) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            let node_id = v
                .get("nodeId")
                .and_then(|x| x.as_str())
                .unwrap_or("local-node")
                .to_string();
            let account_id = v
                .get("accountId")
                .and_then(|x| x.as_str())
                .map(ToString::to_string);
            let role = match v.get("role").and_then(|x| x.as_str()) {
                Some("local_president") => ClusterNodeRole::LocalPresident,
                _ => ClusterNodeRole::ActiveCeo,
            };
            let lease_epoch = v.get("leaseEpoch").and_then(|x| x.as_u64()).unwrap_or(1).max(1);
            return ClusterState {
                active_ceo_node_id: if role == ClusterNodeRole::ActiveCeo {
                    Some(node_id.clone())
                } else {
                    None
                },
                local_node_id: node_id,
                account_id,
                role,
                lease_epoch,
                last_ceo_heartbeat_ms: now,
                sync_version: 1,
                peers: BTreeMap::new(),
                remote_tickets: BTreeMap::new(),
                pending_outbox: Vec::new(),
            };
        }
    }
    ClusterState {
        local_node_id: "local-node".to_string(),
        account_id: None,
        role: ClusterNodeRole::ActiveCeo,
        lease_epoch: 1,
        active_ceo_node_id: Some("local-node".to_string()),
        last_ceo_heartbeat_ms: now,
        sync_version: 1,
        peers: BTreeMap::new(),
        remote_tickets: BTreeMap::new(),
        pending_outbox: Vec::new(),
    }
}

impl KernelRuntime {
    pub(crate) fn persist_cluster_state(&self) {
        if let Err(e) = self.try_persist_cluster_state() {
            eprintln!("[ha-runtime][cluster] persist failed: {e}");
        }
    }

    pub(crate) fn try_persist_cluster_state(&self) -> Result<(), KernelError> {
        let snap = {
            self.read_cluster().clone()
        };
        let state_path = cluster_state_path(self.data_root());
        ha_store::write_json_document(&state_path, &snap)?;
        // Keep node.json role & leaseEpoch in sync when present so /api/health always reflects live state
        let node_path = self.data_root().join("node.json");
        match ha_store::read_json_document::<Value>(&node_path) {
            Ok(Some(mut v)) => {
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "role".into(),
                        Value::String(match snap.role {
                            ClusterNodeRole::ActiveCeo => "active_ceo".into(),
                            ClusterNodeRole::LocalPresident => "local_president".into(),
                        }),
                    );
                    obj.insert("leaseEpoch".into(), Value::Number(snap.lease_epoch.into()));
                    ha_store::write_json_document(&node_path, &v)?;
                }
            }
            Ok(None) => {}
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    pub fn cluster_status(&self) -> ClusterState {
        let now = now_epoch_ms();
        let mut snapshot = self.read_cluster().clone();
        refresh_peer_liveness(&mut snapshot, now, DEFAULT_CEO_LEASE_TTL_MS);
        snapshot
    }

    pub fn node_nicknames_path(&self) -> PathBuf {
        self.data_root().join("node-nicknames.json")
    }

    pub fn load_node_nicknames(&self) -> BTreeMap<String, String> {
        std::fs::read_to_string(self.node_nicknames_path())
            .ok()
            .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn set_node_nickname(&self, node_id: &str, nickname: &str) -> Result<BTreeMap<String, String>, String> {
        let nid = node_id.trim();
        if nid.is_empty() {
            return Err("nodeId is required".into());
        }
        let mut map = self.load_node_nicknames();
        let clean = nickname.trim();
        if clean.is_empty() {
            map.remove(nid);
        } else {
            map.insert(nid.to_string(), clean.to_string());
        }
        let body = serde_json::to_string_pretty(&map)
            .map_err(|e| format!("failed to serialize node-nicknames.json: {e}"))?;
        write_file_atomic(&self.node_nicknames_path(), &body).map_err(|e| e.to_string())?;
        Ok(map)
    }

    /// Resolves `machine.workspace` / `nickname.workspace` / `machine.ceo` addressing into
    /// `(target_node_id, display_name, target_agent_key_or_workspace_ref)`.
    pub fn resolve_machine_workspace_address(
        &self,
        raw: &str,
    ) -> Option<(String, Option<String>, String)> {
        let trimmed = raw.trim();
        let (machine_part, rest) = trimmed.split_once('.')?;
        let machine_q = machine_part.trim();
        let target_part = rest.trim();
        if machine_q.is_empty() || target_part.is_empty() {
            return None;
        }
        let mq_lower = machine_q.to_ascii_lowercase();
        let nicknames = self.load_node_nicknames();
        let cluster = self.cluster_status();

        // 1. Match by nickname (case-insensitive)
        let mut matched_node_id = nicknames
            .iter()
            .find(|(_, nick)| nick.trim().to_ascii_lowercase() == mq_lower)
            .map(|(nid, _)| nid.clone());

        // 2. Match by cluster peer node_id
        if matched_node_id.is_none() {
            matched_node_id = cluster
                .peers
                .keys()
                .find(|nid| nid.to_ascii_lowercase() == mq_lower)
                .cloned();
        }

        // 3. Do not route as remote if it points to local node
        let node_id = matched_node_id?;
        if node_id == cluster.local_node_id {
            return None;
        }
        let display_name = nicknames.get(&node_id).cloned();

        // Parse second segment (`workspace` or `workspace.role` or `ceo`)
        let (ws_or_proj, _maybe_role) = target_part
            .split_once('.')
            .map(|(a, b)| (a.trim(), Some(b.trim())))
            .unwrap_or((target_part, None));
        let ws_lower = ws_or_proj.to_ascii_lowercase();
        let target_key = if matches!(ws_lower.as_str(), "ceo" | "全局" | "总控") {
            ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
        } else if let Some(peer) = cluster.peers.get(&node_id) {
            if let Some(proj) = peer.projects.iter().find(|p| {
                p.project_id.eq_ignore_ascii_case(ws_or_proj)
                    || p.name.eq_ignore_ascii_case(ws_or_proj)
            }) {
                ha_types::agent_key_for_project(&proj.project_id, ha_types::ConsoleAgentRole::Explicit)
            } else {
                format!("workspace:{ws_or_proj}")
            }
        } else {
            format!("workspace:{ws_or_proj}")
        };
        Some((node_id, display_name, target_key))
    }

    pub fn build_local_infra_envelope(
        &self,
        kind: ClusterEnvelopeKind,
        to_node_id: Option<String>,
    ) -> ClusterEnvelope {
        let now = now_epoch_ms();
        let open_tickets = self
            .list_structured_tickets(None)
            .into_iter()
            .filter(|t| {
                matches!(
                    t.status,
                    ha_types::TicketStatus::Open | ha_types::TicketStatus::InProgress
                )
            })
            .count();

        let crate::gateway::LocalInfraState {
            local_node_id, account_id, role, lease_epoch, sync_version,
            live_tasks, waiting_tasks, projects,
        } = self.publish_local_infra_state();

        let system_metrics = self.latest_system_metrics();
        let power_mode = Some(self.power_mode_config());
        let throttle = Some(self.current_power_throttle());
        let msg_id = format!("cmsg-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        ClusterEnvelope {
            protocol: CLUSTER_PROTOCOL_VERSION.to_string(),
            message_id: msg_id.clone(),
            idempotency_key: format!("{:?}:{local_node_id}:{lease_epoch}:{sync_version}", kind),
            kind,
            from_node_id: local_node_id,
            to_node_id,
            account_id,
            lease_epoch,
            sync_version,
            sent_at_ms: now,
            role: Some(role),
            os: Some(std::env::consts::OS.to_string()),
            arch: Some(std::env::consts::ARCH.to_string()),
            endpoint_url: self.advertised_endpoint(),
            daemon_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            live_tasks,
            waiting_tasks,
            open_tickets,
            projects,
            system_metrics,
            power_mode,
            throttle,
        }
    }

    /// Promotes this node (`LocalPresident` -> `ActiveCeo`), bumps `leaseEpoch`,
    /// persists `cluster-state.json` + `node.json`, and returns the `CeoHandover` envelope.
    pub fn promote_local_to_active_ceo(self: &Arc<Self>) -> ClusterEnvelope {
        let now = now_epoch_ms();
        self.mutate_cluster(|cluster| {
            promote_to_active_ceo(cluster, now);
        });
        self.persist_cluster_state();
        let env = self.build_local_infra_envelope(ClusterEnvelopeKind::CeoHandover, None);
        self.gateway_broadcast("cluster.updated", json!({ "cluster": self.cluster_status() }));
        let rt = Arc::clone(self);
        let env_clone = env.clone();
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::spawn(async move {
                rt.relay_cluster_envelope_to_peers(&env_clone).await;
            });
        }
        env
    }

    /// Receives an incoming `ha.infra.sync.v1` cluster envelope (from ZTerm relay or HTTP API),
    /// enforces `leaseEpoch` fencing, updates peer project/task state, and demotes on higher epoch.
    /// Also triggers automatic outbox reconciliation if queued messages exist for this reconnected peer.
    pub fn receive_cluster_envelope(self: &Arc<Self>, env: ClusterEnvelope) -> Result<Value, KernelError> {
        let now = now_epoch_ms();
        let peer_id = env.from_node_id.clone();
        let outcome = self.mutate_cluster(|cluster| apply_cluster_envelope(cluster, &env, now));
        match outcome {
            EnvelopeApplyOutcome::RejectedStaleEpoch {
                current_epoch,
                incoming_epoch,
            } => Err(KernelError::Invalid(format!(
                "stale_epoch: incoming leaseEpoch {incoming_epoch} < current leaseEpoch {current_epoch}"
            ))),
            EnvelopeApplyOutcome::IgnoredSelf => Ok(json!({ "ok": true, "ignored": "self" })),
            EnvelopeApplyOutcome::Accepted {
                demoted_to_president,
            } => {
                self.persist_cluster_state();
                let status = self.cluster_status();
                let has_outbox = status
                    .pending_outbox
                    .iter()
                    .any(|item| item.target_node_id == peer_id);
                if has_outbox && tokio::runtime::Handle::try_current().is_ok() {
                    let rt = Arc::clone(self);
                    let pid = peer_id.clone();
                    tokio::spawn(async move {
                        rt.flush_cluster_outbox_for_peer(&pid).await;
                    });
                }
                self.gateway_broadcast("cluster.updated", json!({ "cluster": status }));
                Ok(json!({
                    "ok": true,
                    "accepted": true,
                    "demotedToPresident": demoted_to_president,
                    "role": status.role,
                    "leaseEpoch": status.lease_epoch,
                    "activeCeoNodeId": status.active_ceo_node_id,
                }))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClusterLeaseTickAction {
    PromoteLocalToActiveCeo,
    BroadcastCeoHeartbeat,
    SendInfraSyncToActiveCeo,
    Noop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClusterLeaseTickFacts {
    pub role: ClusterNodeRole,
    pub lease_should_elect: bool,
    pub has_configured_ceo_url: bool,
    pub has_active_ceo_node: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClusterLeaseTickRule {
    pub role: ClusterNodeRole,
    pub lease_should_elect: Option<bool>,
    pub has_configured_ceo_url: Option<bool>,
    pub has_active_ceo_node: Option<bool>,
    pub action: ClusterLeaseTickAction,
}

// @table:decisions object=ClusterLeaseTick module=cluster-lease
pub(crate) const CLUSTER_LEASE_TICK_TABLE: &[ClusterLeaseTickRule] = &[
    ClusterLeaseTickRule {
        role: ClusterNodeRole::ActiveCeo,
        lease_should_elect: None,
        has_configured_ceo_url: None,
        has_active_ceo_node: None,
        action: ClusterLeaseTickAction::BroadcastCeoHeartbeat,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(true),
        has_configured_ceo_url: Some(false),
        has_active_ceo_node: None,
        action: ClusterLeaseTickAction::PromoteLocalToActiveCeo,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(true),
        has_configured_ceo_url: Some(true),
        has_active_ceo_node: Some(true),
        action: ClusterLeaseTickAction::SendInfraSyncToActiveCeo,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(true),
        has_configured_ceo_url: Some(true),
        has_active_ceo_node: Some(false),
        action: ClusterLeaseTickAction::Noop,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(false),
        has_configured_ceo_url: None,
        has_active_ceo_node: Some(true),
        action: ClusterLeaseTickAction::SendInfraSyncToActiveCeo,
    },
    ClusterLeaseTickRule {
        role: ClusterNodeRole::LocalPresident,
        lease_should_elect: Some(false),
        has_configured_ceo_url: None,
        has_active_ceo_node: Some(false),
        action: ClusterLeaseTickAction::Noop,
    },
];

pub(crate) fn evaluate_cluster_lease_tick_with_rules(
    rules: &[ClusterLeaseTickRule],
    facts: ClusterLeaseTickFacts,
) -> Result<ClusterLeaseTickAction, &'static str> {
    appsdk_table_engine::find_rule(rules, |rule| {
        rule.role == facts.role
            && rule
                .lease_should_elect
                .is_none_or(|expected| expected == facts.lease_should_elect)
            && rule
                .has_configured_ceo_url
                .is_none_or(|expected| expected == facts.has_configured_ceo_url)
            && rule
                .has_active_ceo_node
                .is_none_or(|expected| expected == facts.has_active_ceo_node)
    })?
    .map(|rule| rule.action)
    .ok_or("TABLE_NO_MATCH")
}

#[cfg(test)]
pub(crate) fn evaluate_cluster_lease_tick(
    facts: ClusterLeaseTickFacts,
) -> Result<ClusterLeaseTickAction, &'static str> {
    evaluate_cluster_lease_tick_with_rules(CLUSTER_LEASE_TICK_TABLE, facts)
}

impl KernelRuntime {
    pub(crate) fn evaluate_local_cluster_lease_tick_with_rules(
        &self,
        now_ms: u64,
        rules: &[ClusterLeaseTickRule],
    ) -> Result<(ClusterLeaseTickAction, Option<String>), &'static str> {
        let has_configured_ceo_url = self.configured_ceo_url().is_some();
        let (facts, active_ceo) = self.mutate_cluster(|cluster| {
            refresh_peer_liveness(cluster, now_ms, DEFAULT_CEO_LEASE_TTL_MS);
            let lease_should_elect = matches!(
                evaluate_lease_timeout(cluster, now_ms, DEFAULT_CEO_LEASE_TTL_MS),
                LeaseCheckOutcome::ShouldElect { .. }
            );
            let active_ceo = cluster.active_ceo_node_id.clone();
            (
                ClusterLeaseTickFacts {
                    role: cluster.role,
                    lease_should_elect,
                    has_configured_ceo_url,
                    has_active_ceo_node: active_ceo.is_some(),
                },
                active_ceo,
            )
        });
        let action = evaluate_cluster_lease_tick_with_rules(rules, facts)?;
        Ok((action, active_ceo))
    }

    pub(crate) fn evaluate_local_cluster_lease_tick(
        &self,
        now_ms: u64,
    ) -> Result<(ClusterLeaseTickAction, Option<String>), &'static str> {
        self.evaluate_local_cluster_lease_tick_with_rules(now_ms, CLUSTER_LEASE_TICK_TABLE)
    }

    /// Dispatches a cross-machine Ticket from `ActiveCeo` to a target `LocalPresident` node.
    /// If the target peer is offline or ZTerm delivery fails, the envelope is durably queued in
    /// `pending_outbox` and automatically flushed upon peer reconnection.
    pub(crate) fn spawn_cluster_infra_loop(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(
                DEFAULT_HEARTBEAT_INTERVAL_MS,
            ));
            loop {
                interval.tick().await;
                if let Some(ref ceo_url) = rt.configured_ceo_url() {
                    if let Err(err) = rt.sync_with_ceo_url(ceo_url).await {
                        eprintln!("[ha-runtime][cluster] ceo sync failed: {err}");
                    }
                }
                let now = now_epoch_ms();
                let (action, active_ceo) = match rt.evaluate_local_cluster_lease_tick(now) {
                    Ok(decision) => decision,
                    Err(err) => {
                        eprintln!("[ha-runtime][cluster] lease tick decision table error: {err}");
                        continue;
                    }
                };
                match action {
                    ClusterLeaseTickAction::PromoteLocalToActiveCeo => {
                        let _env = rt.promote_local_to_active_ceo();
                    }
                    ClusterLeaseTickAction::BroadcastCeoHeartbeat => {
                        let hb = rt.build_local_infra_envelope(ClusterEnvelopeKind::CeoHeartbeat, None);
                        rt.relay_cluster_envelope_to_peers(&hb).await;
                    }
                    ClusterLeaseTickAction::SendInfraSyncToActiveCeo => {
                        if let Some(ceo_id) = active_ceo {
                            let snap = rt.build_local_infra_envelope(
                                ClusterEnvelopeKind::InfraSyncSnapshot,
                                Some(ceo_id),
                            );
                            rt.relay_cluster_envelope_to_peers(&snap).await;
                        }
                    }
                    ClusterLeaseTickAction::Noop => {}
                }
            }
        });
    }

    pub fn is_active_ceo_node(&self) -> bool {
        let cluster = self.read_cluster();
        cluster.role == ClusterNodeRole::ActiveCeo
    }

    pub fn local_node_id(&self) -> String {
        let cluster = self.read_cluster();
        cluster.local_node_id.clone()
    }
}

#[cfg(test)]
mod lease_tick_table_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn cluster_lease_tick_table_covers_cartesian_product_uniquely_and_rejects_conflicts() {
        for role in [ClusterNodeRole::ActiveCeo, ClusterNodeRole::LocalPresident] {
            for lease_should_elect in [false, true] {
                for has_configured_ceo_url in [false, true] {
                    for has_active_ceo_node in [false, true] {
                        let facts = ClusterLeaseTickFacts {
                            role,
                            lease_should_elect,
                            has_configured_ceo_url,
                            has_active_ceo_node,
                        };
                        let action = evaluate_cluster_lease_tick(facts)
                            .expect("every lease tick fact combination must have a unique rule");
                        if role == ClusterNodeRole::ActiveCeo {
                            assert_eq!(action, ClusterLeaseTickAction::BroadcastCeoHeartbeat);
                        } else if lease_should_elect && !has_configured_ceo_url {
                            assert_eq!(action, ClusterLeaseTickAction::PromoteLocalToActiveCeo);
                        } else if has_active_ceo_node {
                            assert_eq!(action, ClusterLeaseTickAction::SendInfraSyncToActiveCeo);
                        } else {
                            assert_eq!(action, ClusterLeaseTickAction::Noop);
                        }
                    }
                }
            }
        }

        // Conflict vs no-match must return distinct explicit errors
        let mut conflicting = CLUSTER_LEASE_TICK_TABLE.to_vec();
        conflicting.push(ClusterLeaseTickRule {
            role: ClusterNodeRole::LocalPresident,
            lease_should_elect: Some(true),
            has_configured_ceo_url: Some(false),
            has_active_ceo_node: None,
            action: ClusterLeaseTickAction::Noop,
        });
        let promote_facts = ClusterLeaseTickFacts {
            role: ClusterNodeRole::LocalPresident,
            lease_should_elect: true,
            has_configured_ceo_url: false,
            has_active_ceo_node: true,
        };
        assert_eq!(
            evaluate_cluster_lease_tick_with_rules(&conflicting, promote_facts),
            Err("TABLE_RULE_AMBIGUOUS")
        );
        assert_eq!(
            evaluate_cluster_lease_tick_with_rules(&[], promote_facts),
            Err("TABLE_NO_MATCH")
        );
    }

    #[tokio::test]
    async fn runtime_cluster_lease_promotion_follows_table_for_explicit_ceo_and_offline_role() {
        // Case 1: Explicit ceo_url configured -> LocalPresident with expired/offline CEO does NOT promote
        let dir_explicit = std::env::temp_dir().join(format!(
            "ha-lease-explicit-ceo-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir_explicit).unwrap();
        let cfg_explicit = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir_explicit.clone()),
            provider: Some("fake".into()),
            ceo_url: Some("http://100.64.0.10:10086".into()),
            ..Default::default()
        }));
        let rt_explicit = KernelRuntime::new(cfg_explicit, false);
        rt_explicit.mutate_cluster(|c| {
            c.role = ClusterNodeRole::LocalPresident;
            c.active_ceo_node_id = Some("ceo-node".into());
            c.last_ceo_heartbeat_ms = 1_000;
            c.lease_epoch = 2;
        });
        let expired_now = 1_000 + DEFAULT_CEO_LEASE_TTL_MS + 1_000;
        let (action_explicit, ceo_id) = rt_explicit
            .evaluate_local_cluster_lease_tick(expired_now)
            .expect("explicit ceo_url lease tick");
        assert_eq!(action_explicit, ClusterLeaseTickAction::SendInfraSyncToActiveCeo);
        assert_eq!(ceo_id.as_deref(), Some("ceo-node"));
        assert_eq!(rt_explicit.cluster_status().role, ClusterNodeRole::LocalPresident);

        // Case 2: No explicit ceo_url + LocalPresident with offline/expired CEO -> table directs promotion
        let dir_offline = std::env::temp_dir().join(format!(
            "ha-lease-offline-ceo-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir_offline).unwrap();
        let cfg_offline = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir_offline.clone()),
            provider: Some("fake".into()),
            ceo_url: None,
            ..Default::default()
        }));
        let rt_offline = KernelRuntime::new(cfg_offline, false);
        rt_offline.mutate_cluster(|c| {
            c.role = ClusterNodeRole::LocalPresident;
            c.active_ceo_node_id = Some("offline-ceo".into());
            c.last_ceo_heartbeat_ms = 1_000;
            c.lease_epoch = 2;
        });
        let (action_offline, _) = rt_offline
            .evaluate_local_cluster_lease_tick(expired_now)
            .expect("offline ceo lease tick");
        assert_eq!(action_offline, ClusterLeaseTickAction::PromoteLocalToActiveCeo);

        // Conflict table rejects with TABLE_RULE_AMBIGUOUS and zero promotion writes
        let mut conflicting = CLUSTER_LEASE_TICK_TABLE.to_vec();
        conflicting.push(ClusterLeaseTickRule {
            role: ClusterNodeRole::LocalPresident,
            lease_should_elect: Some(true),
            has_configured_ceo_url: Some(false),
            has_active_ceo_node: None,
            action: ClusterLeaseTickAction::Noop,
        });
        assert_eq!(
            rt_offline.evaluate_local_cluster_lease_tick_with_rules(expired_now, &conflicting),
            Err("TABLE_RULE_AMBIGUOUS")
        );
        assert_eq!(rt_offline.cluster_status().role, ClusterNodeRole::LocalPresident);
        assert_eq!(rt_offline.cluster_status().lease_epoch, 2);

        // Executing the table-approved PromoteLocalToActiveCeo transitions role and bumps epoch
        let env = rt_offline.promote_local_to_active_ceo();
        assert_eq!(env.kind, ClusterEnvelopeKind::CeoHandover);
        assert_eq!(rt_offline.cluster_status().role, ClusterNodeRole::ActiveCeo);
        assert_eq!(rt_offline.cluster_status().lease_epoch, 3);

        // ActiveCeo now selects BroadcastCeoHeartbeat
        let (action_ceo, _) = rt_offline
            .evaluate_local_cluster_lease_tick(expired_now + 100)
            .expect("active ceo tick");
        assert_eq!(action_ceo, ClusterLeaseTickAction::BroadcastCeoHeartbeat);

        let _ = std::fs::remove_dir_all(&dir_explicit);
        let _ = std::fs::remove_dir_all(&dir_offline);
    }
}
