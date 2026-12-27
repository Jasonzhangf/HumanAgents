use std::sync::Arc;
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

fn cluster_state_table(data_root: &Path) -> ha_store::TypedStateTable<ClusterState> {
    ha_store::TypedStateTable::new(cluster_state_path(data_root))
}

fn node_config_table(data_root: &Path) -> ha_store::TypedStateTable<Value> {
    ha_store::TypedStateTable::new(data_root.join("node.json"))
}

fn env_non_localhost_node_id() -> Option<String> {
    std::env::var("HA_NODE_ID")
        .or_else(|_| std::env::var("HA_NODE_NAME"))
        .ok()
        .map(|s| {
            s.trim()
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '-'
                    }
                })
                .collect::<String>()
        })
        .map(|s| s.trim_matches('-').to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("localhost"))
}

pub(crate) fn load_initial_cluster_state(data_root: &Path) -> ClusterState {
    let now = now_epoch_ms();
    if let Ok(Some(mut parsed)) = cluster_state_table(data_root).read_optional() {
        if parsed.last_ceo_heartbeat_ms == 0 {
            parsed.last_ceo_heartbeat_ms = now;
        }
        let is_generic = parsed.local_node_id.trim().is_empty()
            || parsed.local_node_id.eq_ignore_ascii_case("localhost")
            || parsed.local_node_id == "local-node";
        if is_generic {
            if let Some(env_id) = env_non_localhost_node_id() {
                let prev = parsed.local_node_id.clone();
                parsed.local_node_id = env_id.clone();
                if parsed.active_ceo_node_id.as_deref() == Some(prev.as_str()) {
                    parsed.active_ceo_node_id = Some(env_id);
                }
            }
        }
        return parsed;
    }
    // Fallback to persisted node.json written by `humanagent-rs daemon install`
    if let Ok(Some(v)) = node_config_table(data_root).read_optional() {
            let node_id = v
                .get("nodeId")
                .and_then(|x| x.as_str())
                .unwrap_or("local-node")
                .to_string();
            let account_id = v
                .get("accountId")
                .and_then(|x| x.as_str())
                .map(ToString::to_string);
            let role = ha_operators::runtime_policy_tables::parse_cluster_node_role(
                v.get("role").and_then(|x| x.as_str()),
            );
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
                registry_version: 0,
                node_overrides: BTreeMap::new(),
                manual_nodes: BTreeMap::new(),
                storage_routing: ha_operators::storage_pool_op::StorageRoutingPolicy::default(),
                observer_node_id: None,
            };
    }
    ClusterState {
        local_node_id: "local-node".to_string(),
        account_id: None,
        role: ClusterNodeRole::NodeMaster,
        lease_epoch: 1,
        active_ceo_node_id: None,
        last_ceo_heartbeat_ms: now,
        sync_version: 1,
        peers: BTreeMap::new(),
        remote_tickets: BTreeMap::new(),
        pending_outbox: Vec::new(),
        registry_version: 0,
        node_overrides: BTreeMap::new(),
        manual_nodes: BTreeMap::new(),
        storage_routing: ha_operators::storage_pool_op::StorageRoutingPolicy::default(),
        observer_node_id: None,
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
        cluster_state_table(self.data_root())
            .write(&snap)
            .map_err(|e| KernelError::Io(std::io::Error::other(e)))?;
        // Keep node.json role & leaseEpoch in sync when present so /api/health always reflects live state
        let node_table = node_config_table(self.data_root());
        match node_table.read_optional() {
            Ok(Some(mut v)) => {
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "role".into(),
                        Value::String(
                            ha_operators::runtime_policy_tables::cluster_node_role_wire(snap.role)
                                .to_string(),
                        ),
                    );
                    obj.insert("leaseEpoch".into(), Value::Number(snap.lease_epoch.into()));
                    node_table
                        .write(&v)
                        .map_err(|e| KernelError::Io(std::io::Error::other(e)))?;
                }
            }
            Ok(None) => {}
            Err(e) => return Err(KernelError::Io(std::io::Error::other(e))),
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

    fn node_nicknames_table(&self) -> ha_store::TypedStateTable<BTreeMap<String, String>> {
        ha_store::TypedStateTable::new(self.node_nicknames_path())
    }

    pub fn load_node_nicknames(&self) -> BTreeMap<String, String> {
        self.node_nicknames_table()
            .read_or_default()
            .unwrap_or_default()
    }

    pub fn set_node_nickname(&self, node_id: &str, nickname: &str) -> Result<BTreeMap<String, String>, String> {
        let nid = node_id.trim();
        if nid.is_empty() {
            return Err("nodeId is required".into());
        }
        let clean = nickname.trim();
        self.node_nicknames_table().update(|map| {
            if clean.is_empty() {
                map.remove(nid);
            } else {
                map.insert(nid.to_string(), clean.to_string());
            }
            Ok(map.clone())
        })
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
        let target_key = ha_operators::cluster_op::classify_cluster_target_agent_key(
            ws_or_proj,
            cluster.peers.get(&node_id),
        );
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

        let crate::LocalInfraState {
            local_node_id, account_id, role, lease_epoch, sync_version,
            live_tasks, waiting_tasks, projects,
        } = self.publish_local_infra_state();

        let system_metrics = self.latest_system_metrics();
        let power_mode = Some(self.power_mode_config());
        let throttle = Some(self.current_power_throttle());
        let msg_id = format!("cmsg-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let (lan_endpoint, tailscale_endpoint, udp_candidates) = self.local_network_endpoints();
        let capability_manifest = Some(self.local_capability_manifest());
        let (registry_version, node_overrides, manual_nodes, storage_routing, observer_node_id) = {
            let cluster = self.read_cluster();
            if cluster.role == ClusterNodeRole::ActiveCeo {
                (
                    cluster.registry_version,
                    cluster.node_overrides.clone(),
                    cluster.manual_nodes.clone(),
                    Some(cluster.storage_routing.clone()),
                    cluster.observer_node_id.clone(),
                )
            } else {
                (0, BTreeMap::new(), BTreeMap::new(), None, None)
            }
        };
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
            lan_endpoint,
            tailscale_endpoint,
            udp_candidates,
            daemon_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            live_tasks,
            waiting_tasks,
            open_tickets,
            projects,
            system_metrics,
            power_mode,
            throttle,
            capability_manifest,
            registry_version,
            node_overrides,
            manual_nodes,
            storage_routing,
            observer_node_id,
        }
    }

    /// Builds this daemon node's self-reported `NodeCapabilityManifest`.
    pub fn local_capability_manifest(&self) -> ha_operators::node_registry_op::NodeCapabilityManifest {
        use ha_operators::node_registry_op::*;
        let platform = infer_node_platform(std::env::consts::OS);
        let has_dev_workspace = !self.list_workspaces().workspaces.is_empty();
        let mut services = vec![NodeServiceKind::ZtermExec, NodeServiceKind::FileHub];
        if has_dev_workspace {
            services.push(NodeServiceKind::DevWorkspace);
        }
        let suggested_node_type = Some(infer_default_node_type(
            platform,
            false,
            true,
            has_dev_workspace,
        ));
        NodeCapabilityManifest {
            platform,
            suggested_node_type,
            services,
            agent_tier: AgentTier::Tier2FullAgent,
            storage_spec: None,
            probe_latency_ms: Some(0),
            last_probed_at_ms: Some(now_epoch_ms()),
        }
    }

    /// Returns `Ok(())` when this node is permitted to mutate account-wide node registry
    /// or default storage routing state. Enforces read-only NodeMaster caching while an
    /// Active CEO is designated on another node.
    pub fn check_global_registry_mutable(&self) -> Result<(), String> {
        let cluster = self.read_cluster();
        let is_ceo_self = cluster.role == ClusterNodeRole::ActiveCeo;
        let has_designated_ceo = cluster
            .active_ceo_node_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        match ha_operators::node_registry_op::check_global_registry_mutation_gate(
            is_ceo_self,
            has_designated_ceo,
        ) {
            ha_operators::node_registry_op::GlobalMutationGateDecision::Allow => Ok(()),
            ha_operators::node_registry_op::GlobalMutationGateDecision::Deny { reason } => {
                Err(reason.to_string())
            }
        }
    }

    fn broadcast_registry_updated(self: &Arc<Self>) {
        self.persist_cluster_state();
        let status = self.cluster_status();
        self.broadcast_update("cluster.updated", json!({ "cluster": status }));
        if status.role == ClusterNodeRole::ActiveCeo && tokio::runtime::Handle::try_current().is_ok() {
            let rt = Arc::clone(self);
            tokio::spawn(async move {
                let env = rt.build_local_infra_envelope(ClusterEnvelopeKind::InfraSyncSnapshot, None);
                rt.relay_cluster_envelope_to_peers(&env).await;
            });
        }
    }

    pub fn update_node_override(
        self: &Arc<Self>,
        node_id: &str,
        mut ov: ha_operators::node_registry_op::NodeAdminOverride,
    ) -> Result<ha_operators::node_registry_op::NodeAdminOverride, String> {
        self.check_global_registry_mutable()?;
        let nid = node_id.trim();
        if nid.is_empty() {
            return Err("nodeId is required".into());
        }
        ov.updated_at_ms = Some(now_epoch_ms());
        let saved = self.mutate_cluster(|cluster| {
            cluster.registry_version = cluster.registry_version.saturating_add(1);
            cluster.node_overrides.insert(nid.to_string(), ov.clone());
            ov
        });
        self.broadcast_registry_updated();
        Ok(saved)
    }

    pub fn register_manual_node(
        self: &Arc<Self>,
        entry: ha_operators::node_registry_op::ManualNodeEntry,
    ) -> Result<ha_operators::node_registry_op::ManualNodeEntry, String> {
        self.check_global_registry_mutable()?;
        let nid = entry.node_id.trim().to_string();
        if nid.is_empty() {
            return Err("nodeId is required".into());
        }
        let saved = self.mutate_cluster(|cluster| {
            cluster.registry_version = cluster.registry_version.saturating_add(1);
            cluster.manual_nodes.insert(nid, entry.clone());
            entry
        });
        self.broadcast_registry_updated();
        Ok(saved)
    }

    pub fn archive_node(
        self: &Arc<Self>,
        node_id: &str,
        archived: bool,
    ) -> Result<ha_operators::node_registry_op::NodeAdminOverride, String> {
        self.check_global_registry_mutable()?;
        let nid = node_id.trim();
        if nid.is_empty() {
            return Err("nodeId is required".into());
        }
        let now = now_epoch_ms();
        let saved = self.mutate_cluster(|cluster| {
            cluster.registry_version = cluster.registry_version.saturating_add(1);
            let entry = cluster.node_overrides.entry(nid.to_string()).or_default();
            entry.archived = archived;
            entry.updated_at_ms = Some(now);
            entry.clone()
        });
        self.broadcast_registry_updated();
        Ok(saved)
    }

    pub fn set_default_storage(
        self: &Arc<Self>,
        scope: &str,
        project_id: Option<&str>,
        node_id: Option<&str>,
    ) -> Result<ha_operators::storage_pool_op::StorageRoutingPolicy, String> {
        self.check_global_registry_mutable()?;
        let clean_node = node_id.map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string);
        let policy = self.mutate_cluster(|cluster| {
            cluster.registry_version = cluster.registry_version.saturating_add(1);
            if scope.eq_ignore_ascii_case("project") {
                let pid = project_id.map(str::trim).filter(|s| !s.is_empty())
                    .ok_or_else(|| "projectId is required for project scope".to_string())?;
                if let Some(nid) = clean_node {
                    cluster.storage_routing.project_overrides.insert(pid.to_string(), nid);
                } else {
                    cluster.storage_routing.project_overrides.remove(pid);
                }
            } else {
                cluster.storage_routing.global_default_node_id = clean_node;
            }
            Ok::<_, String>(cluster.storage_routing.clone())
        })?;
        self.broadcast_registry_updated();
        Ok(policy)
    }

    /// Probes a Tier 0 manual node via TCP connect (3s timeout) and optional local mount check,
    /// updating only `Detected` telemetry fields (`last_online`, `last_latency_ms`, `last_probed_at_ms`).
    pub async fn probe_tier0_node(self: &Arc<Self>, node_id: &str) -> Result<Value, String> {
        let nid = node_id.trim().to_string();
        let manual = self
            .read_cluster()
            .manual_nodes
            .get(&nid)
            .cloned()
            .ok_or_else(|| format!("manual node '{nid}' not found"))?;
        let started = std::time::Instant::now();
        let (online, probe_err) = if let (Some(host), Some(port)) =
            (manual.probe_host.as_deref().filter(|s| !s.trim().is_empty()), manual.probe_port)
        {
            let addr = format!("{}:{port}", host.trim());
            match tokio::time::timeout(
                std::time::Duration::from_secs(3),
                tokio::net::TcpStream::connect(&addr),
            )
            .await
            {
                Ok(Ok(_stream)) => (true, None),
                Ok(Err(e)) => (false, Some(e.to_string())),
                Err(_) => (false, Some("tcp_probe_timeout".to_string())),
            }
        } else if let Some(hint) = manual
            .storage_spec
            .as_ref()
            .and_then(|s| s.mount_hint.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            let p = Path::new(hint.trim());
            if p.exists() {
                (true, None)
            } else {
                (false, Some("mount_path_unreachable".to_string()))
            }
        } else {
            (false, Some("missing_probe_endpoint".to_string()))
        };
        let latency_ms = started.elapsed().as_millis() as u64;
        let now = now_epoch_ms();
        self.mutate_cluster(|cluster| {
            if let Some(m) = cluster.manual_nodes.get_mut(&nid) {
                m.last_online = online;
                m.last_latency_ms = online.then_some(latency_ms);
                m.last_probed_at_ms = Some(now);
                m.last_probe_error = probe_err.clone();
            }
        });
        self.persist_cluster_state();
        Ok(json!({
            "ok": true,
            "nodeId": nid,
            "online": online,
            "latencyMs": online.then_some(latency_ms),
            "probedAtMs": now,
            "error": probe_err,
        }))
    }

    pub async fn probe_all_manual_nodes(self: &Arc<Self>) {
        let ids: Vec<String> = self.read_cluster().manual_nodes.keys().cloned().collect();
        for id in ids {
            if let Err(err) = self.probe_tier0_node(&id).await {
                eprintln!("[cluster] manual probe failed for node={id}: {err}");
            }
        }
    }

    /// Promotes this node (`NodeMaster` -> `ActiveCeo`), bumps `leaseEpoch`,
    /// persists `cluster-state.json` + `node.json`, and returns the `CeoHandover` envelope.
    pub fn promote_local_to_active_ceo(self: &Arc<Self>) -> ClusterEnvelope {
        let now = now_epoch_ms();
        self.mutate_cluster(|cluster| {
            promote_to_active_ceo(cluster, now);
        });
        self.persist_cluster_state();
        let env = self.build_local_infra_envelope(ClusterEnvelopeKind::CeoHandover, None);
        self.broadcast_update("cluster.updated", json!({ "cluster": self.cluster_status() }));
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
                self.broadcast_update("cluster.updated", json!({ "cluster": status }));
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

pub(crate) use ha_operators::runtime_policy_tables::{
    evaluate_cluster_lease_tick_with_rules, ClusterLeaseTickAction, ClusterLeaseTickFacts,
    ClusterLeaseTickRule, CLUSTER_LEASE_TICK_TABLE,
};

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

    /// Dispatches a cross-machine Ticket from `ActiveCeo` to a target `NodeMaster` node.
    /// If the target peer is offline or ZTerm delivery fails, the envelope is durably queued in
    /// `pending_outbox` and automatically flushed upon peer reconnection.
    pub(crate) fn spawn_cluster_infra_loop(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let mut last_tier0_probe_ms: u64 = 0;
            loop {
                let profile = rt.power_tier_profile();
                let wait_ms = if profile.tier == ha_operators::system_metrics_op::PowerTier::UltraLowPower {
                    profile.cluster_heartbeat_ms
                } else {
                    let low_power = rt.power_mode_config().enabled;
                    let has_ceo = rt.configured_ceo_url().is_some();
                    if low_power && !has_ceo {
                        60_000
                    } else {
                        DEFAULT_HEARTBEAT_INTERVAL_MS
                    }
                };
                tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
                if let Some(ref ceo_url) = rt.configured_ceo_url() {
                    if let Err(err) = rt.sync_with_ceo_url(ceo_url).await {
                        eprintln!("[ha-runtime][cluster] ceo sync failed: {err}");
                    }
                }
                let now = now_epoch_ms();
                let is_observer = {
                    let c = rt.read_cluster();
                    c.role == ClusterNodeRole::ActiveCeo
                        || c.observer_node_id.as_deref() == Some(c.local_node_id.as_str())
                };
                if is_observer && now.saturating_sub(last_tier0_probe_ms) >= 60_000 {
                    last_tier0_probe_ms = now;
                    rt.probe_all_manual_nodes().await;
                }
                let (action, active_ceo) = match rt.evaluate_local_cluster_lease_tick(now) {
                    Ok(decision) => decision,
                    Err(err) => {
                        eprintln!("[ha-runtime][cluster] lease tick decision table error: {err}");
                        continue;
                    }
                };
                match action {
                    ClusterLeaseTickAction::PromoteLocalToActiveCeo => {
                        // Automatic self-election is disabled; admin must explicitly designate Active CEO.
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

