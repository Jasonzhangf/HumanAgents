//! Declarative runtime bundle host with lock-free `ArcSwap` hot-reload,
//! immutable version retention (`N=3`), Fail-Closed DAG/table validation,
//! and in-flight Turn epoch pinning.

use crate::util::{
    atomic_write_bytes, atomic_write_ptr, list_subdirs_sorted, log_warn, max_tree_mtime_ms, now_ms,
    read_ptr, validate_safe_id,
};
use arc_swap::ArcSwap;
use mini_config::{
    default_embedded_bundle, DeclarativeBundle, DeclarativeOverlay, PolicyTableOverride,
    ReasoningDagConfig, RolePromptSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::task::JoinHandle;
use tokio::time::{interval, Duration};

pub const DEFAULT_VERSION_RETENTION: usize = 3;

const EMBEDDED_REASONING_GRAPH: &str =
    include_str!("../../../docs/dagpipe/graphs/reasoning_turn.graph.json");
const EMBEDDED_ENTITY_GRAPH: &str =
    include_str!("../../../docs/dagpipe/graphs/entity_lifecycle.graph.json");
const EMBEDDED_PLUGIN_UPGRADE_GRAPH: &str =
    include_str!("../../../docs/dagpipe/graphs/plugin_upgrade.graph.json");
const EMBEDDED_BOOT_RECOVERY_GRAPH: &str =
    include_str!("../../../docs/dagpipe/graphs/boot_recovery.graph.json");

/// Immutable snapshot pinned by each in-flight Turn at entry.
#[derive(Debug, Clone)]
pub struct DeclarativeSnapshot {
    pub version: String,
    pub revision: u64,
    pub source: String,
    pub bundle: DeclarativeBundle,
    pub graphs: BTreeMap<String, Value>,
    pub loaded_at_ms: u64,
    pub previous_version: Option<String>,
}

/// Public status summary returned by `/api/declarative/status`, reload, and rollback endpoints.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeclarativeStatus {
    pub ok: bool,
    pub active_version: String,
    pub lkg_version: Option<String>,
    pub revision: u64,
    pub bundle_id: String,
    pub source: String,
    pub graph_ids: Vec<String>,
    pub policy_override_count: usize,
    pub role_prompt_count: usize,
    pub loaded_at_ms: u64,
    pub retained_versions: Vec<String>,
    pub last_error: Option<String>,
}

/// Outcome of validating a SESE DAG JSON graph.
#[derive(Debug, Clone)]
pub struct ValidatedGraph {
    pub id: String,
    pub version: String,
    pub topo_order: Vec<String>,
}

/// Validate a SESE DAGPipe JSON document: required fields, unique node IDs,
/// valid edge endpoints, strict acyclicity (Kahn's algorithm), and single entry/exit.
pub fn validate_dag_json(graph: &Value, label: &str) -> Result<ValidatedGraph, String> {
    let id = graph
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("graph {label} missing non-empty string `id`"))?
        .to_string();
    let version = graph
        .get("version")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("graph {label} missing non-empty string `version`"))?
        .to_string();
    let nodes = graph
        .get("nodes")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| format!("graph {label} must contain non-empty `nodes` array"))?;
    let edges = graph
        .get("edges")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("graph {label} missing `edges` array"))?;
    let outputs = graph
        .get("outputs")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| format!("graph {label} must declare non-empty `outputs`"))?;

    let mut node_ids = BTreeSet::new();
    let mut in_deg: BTreeMap<String, usize> = BTreeMap::new();
    let mut out_deg: BTreeMap<String, usize> = BTreeMap::new();
    let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut produced_outputs = BTreeSet::new();

    for node in nodes {
        let nid = node
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("graph {label} has node without non-empty `id`"))?;
        if !node_ids.insert(nid.to_string()) {
            return Err(format!("graph {label} has duplicate node id `{nid}`"));
        }
        let op = node
            .get("operator")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| format!("graph {label} node `{nid}` missing `operator`"))?;
        if op.contains("..") {
            return Err(format!("graph {label} node `{nid}` has invalid operator `{op}`"));
        }
        in_deg.insert(nid.to_string(), 0);
        out_deg.insert(nid.to_string(), 0);
        adj.insert(nid.to_string(), Vec::new());
        if let Some(out_id) = node
            .get("output")
            .and_then(|o| o.get("id"))
            .and_then(Value::as_str)
        {
            produced_outputs.insert(out_id.to_string());
        }
    }

    for edge in edges {
        let from = edge
            .get("from")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("graph {label} edge missing `from`"))?;
        let to = edge
            .get("to")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("graph {label} edge missing `to`"))?;
        if !node_ids.contains(from) {
            return Err(format!("graph {label} edge references unknown `from` node `{from}`"));
        }
        if !node_ids.contains(to) {
            return Err(format!("graph {label} edge references unknown `to` node `{to}`"));
        }
        if from == to {
            return Err(format!("graph {label} contains self-cycle on node `{from}`"));
        }
        if let Some(list) = adj.get_mut(from) {
            list.push(to.to_string());
        }
        if let Some(d) = in_deg.get_mut(to) {
            *d = d.saturating_add(1);
        }
        if let Some(d) = out_deg.get_mut(from) {
            *d = d.saturating_add(1);
        }
    }

    // SESE check: exactly one entry node (in-degree 0) and one exit node (out-degree 0).
    let entries: Vec<&String> = in_deg
        .iter()
        .filter(|(_, d)| **d == 0)
        .map(|(k, _)| k)
        .collect();
    if entries.len() != 1 {
        return Err(format!(
            "graph {label} violates SESE single-entry invariant: found {} entry nodes",
            entries.len()
        ));
    }
    let exits: Vec<&String> = out_deg
        .iter()
        .filter(|(_, d)| **d == 0)
        .map(|(k, _)| k)
        .collect();
    if exits.len() != 1 {
        return Err(format!(
            "graph {label} violates SESE single-exit invariant: found {} exit nodes",
            exits.len()
        ));
    }

    // Validate graph outputs reference produced node outputs.
    for out in outputs {
        let oid = out
            .as_str()
            .ok_or_else(|| format!("graph {label} output entry must be a string"))?;
        if !produced_outputs.contains(oid) {
            return Err(format!(
                "graph {label} output `{oid}` is not produced by any node"
            ));
        }
    }

    // Kahn topological sort to reject any cycle.
    let mut queue = VecDeque::new();
    for (nid, d) in &in_deg {
        if *d == 0 {
            queue.push_back(nid.clone());
        }
    }
    let mut topo_order = Vec::with_capacity(node_ids.len());
    let mut rem_deg = in_deg;
    while let Some(nid) = queue.pop_front() {
        topo_order.push(nid.clone());
        if let Some(nexts) = adj.get(&nid) {
            for next in nexts {
                if let Some(d) = rem_deg.get_mut(next) {
                    *d = d.saturating_sub(1);
                    if *d == 0 {
                        queue.push_back(next.clone());
                    }
                }
            }
        }
    }
    if topo_order.len() != node_ids.len() {
        return Err(format!(
            "graph {label} contains a cycle (sorted {}/{} nodes)",
            topo_order.len(),
            node_ids.len()
        ));
    }

    Ok(ValidatedGraph {
        id,
        version,
        topo_order,
    })
}

/// Validate a declarative policy table override for conflict / malformed rule rejection.
pub fn validate_policy_override(key: &str, ov: &PolicyTableOverride) -> Result<(), String> {
    if ov.table_id.trim().is_empty() {
        return Err(format!("policy override `{key}` missing non-empty `tableId`"));
    }
    let mut seen_keys = BTreeSet::new();
    for (idx, rule) in ov.rules.iter().enumerate() {
        let Some(obj) = rule.as_object() else {
            return Err(format!(
                "policy override `{}` rule[{idx}] must be a JSON object",
                ov.table_id
            ));
        };
        if let Some(flag) = obj.get("conflict").and_then(Value::as_bool) {
            if flag {
                return Err(format!(
                    "policy override `{}` rule[{idx}] flagged conflicting",
                    ov.table_id
                ));
            }
        }
        // Reject duplicate exact rule identities (e.g. actor+channel+target or id).
        let rule_sig = obj
            .get("id")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| {
                let a = obj.get("actor").and_then(Value::as_str)?;
                let c = obj.get("channel").and_then(Value::as_str)?;
                let t = obj.get("target").and_then(Value::as_str)?;
                Some(format!("{a}|{c}|{t}"))
            })
            .or_else(|| {
                let f = obj.get("from").and_then(Value::as_str)?;
                let on = obj.get("on").and_then(Value::as_str)?;
                Some(format!("{f}|{on}"))
            });
        if let Some(sig) = rule_sig {
            if !seen_keys.insert(sig.clone()) {
                return Err(format!(
                    "policy override `{}` contains duplicate conflicting rule `{sig}`",
                    ov.table_id
                ));
            }
        }
        if let Some(effect) = obj.get("effect").and_then(Value::as_str) {
            if effect != "allow" && effect != "deny" && effect != "ask" {
                return Err(format!(
                    "policy override `{}` rule[{idx}] has invalid effect `{effect}`",
                    ov.table_id
                ));
            }
        }
    }
    Ok(())
}

/// Validate the full bundle (tunables bounds, reasoning DAG config, policy overrides, prompts).
pub fn validate_bundle(
    bundle: &DeclarativeBundle,
    graphs: &BTreeMap<String, Value>,
) -> Result<(), String> {
    if bundle.bundle_id.trim().is_empty() {
        return Err("bundle `bundleId` must not be empty".to_string());
    }
    if bundle.reasoning_dag.compact_threshold_percent == 0
        || bundle.reasoning_dag.compact_threshold_percent > 100
    {
        return Err(format!(
            "reasoningDag.compactThresholdPercent out of range [1,100]: {}",
            bundle.reasoning_dag.compact_threshold_percent
        ));
    }
    if bundle.reasoning_dag.max_output_tokens == 0 {
        return Err("reasoningDag.maxOutputTokens must be > 0".to_string());
    }
    for (k, ov) in &bundle.policy_overrides {
        validate_policy_override(k, ov)?;
    }
    for (role, spec) in &bundle.role_prompts {
        if spec.role.trim().is_empty() || spec.system_prefix.trim().is_empty() {
            return Err(format!("rolePrompts[{role}] missing role or systemPrefix"));
        }
    }
    for (name, graph) in graphs {
        validate_dag_json(graph, name)?;
    }
    if graphs.is_empty() {
        return Err("declarative bundle must contain at least one validated graph".to_string());
    }
    // Delegate bundle + DAG cycle + policy table validation to `mini-operators` L2 chip.
    let mut dag_nodes = Vec::new();
    let mut dag_edges = Vec::new();
    if let Some(g) = graphs.get("reasoning_turn.graph.json") {
        if let Some(nodes) = g.get("nodes").and_then(Value::as_array) {
            for n in nodes {
                if let Some(id) = n.get("id").and_then(Value::as_str) {
                    dag_nodes.push(id.to_string());
                }
            }
        }
        if let Some(edges) = g.get("edges").and_then(Value::as_array) {
            for e in edges {
                if let (Some(from), Some(to)) = (
                    e.get("from").and_then(Value::as_str),
                    e.get("to").and_then(Value::as_str),
                ) {
                    dag_edges.push((from.to_string(), to.to_string()));
                }
            }
        }
    }
    mini_operators::validate_declarative_bundle(bundle, &dag_nodes, &dag_edges)?;
    Ok(())
}

fn load_embedded_graphs() -> Result<BTreeMap<String, Value>, String> {
    let mut map = BTreeMap::new();
    for (name, raw) in [
        ("reasoning_turn.graph.json", EMBEDDED_REASONING_GRAPH),
        ("entity_lifecycle.graph.json", EMBEDDED_ENTITY_GRAPH),
        ("plugin_upgrade.graph.json", EMBEDDED_PLUGIN_UPGRADE_GRAPH),
        ("boot_recovery.graph.json", EMBEDDED_BOOT_RECOVERY_GRAPH),
    ] {
        let val: Value =
            serde_json::from_str(raw).map_err(|e| format!("parse embedded {name} failed: {e}"))?;
        validate_dag_json(&val, name)?;
        map.insert(name.to_string(), val);
    }
    Ok(map)
}

/// Lock-free declarative bundle host with immutable version history and atomic rollback.
pub struct DeclarativeHost {
    data_root: PathBuf,
    declarative_dir: PathBuf,
    versions_dir: PathBuf,
    active: ArcSwap<DeclarativeSnapshot>,
    last_error: std::sync::Mutex<Option<String>>,
    max_versions: usize,
}

impl DeclarativeHost {
    /// Boot the host from embedded defaults and optionally overlay `<data_root>/declarative/`.
    pub fn boot(data_root: PathBuf) -> Result<Arc<Self>, String> {
        let declarative_dir = data_root.join("declarative");
        let versions_dir = declarative_dir.join("versions");
        let embedded_graphs = load_embedded_graphs()?;
        let embedded_bundle = default_embedded_bundle();
        let initial = DeclarativeSnapshot {
            version: "embedded-v1".to_string(),
            revision: embedded_bundle.revision,
            source: "embedded".to_string(),
            bundle: embedded_bundle,
            graphs: embedded_graphs,
            loaded_at_ms: now_ms(),
            previous_version: None,
        };
        let host = Arc::new(Self {
            data_root,
            declarative_dir,
            versions_dir,
            active: ArcSwap::from_pointee(initial),
            last_error: std::sync::Mutex::new(None),
            max_versions: DEFAULT_VERSION_RETENTION,
        });

        // If a persisted active pointer exists and is valid, load it; otherwise overlay disk dir if present.
        if let Ok(Some(active_ver)) = read_ptr(&host.declarative_dir.join("active.ptr")) {
            let ver_dir = host.versions_dir.join(&active_ver);
            if ver_dir.is_dir() {
                if let Err(err) = host.activate_from_dir(&ver_dir, &active_ver, "persisted", false) {
                    log_warn("declarative boot persisted active fallback", &err);
                    host.set_last_error(Some(err));
                }
            }
        } else if host.has_overlay_files() {
            if let Err(err) = host.reload() {
                log_warn("declarative boot overlay rejected (keeping embedded)", &err);
                host.set_last_error(Some(err));
            }
        }

        Ok(host)
    }

    pub fn declarative_dir(&self) -> &Path {
        &self.declarative_dir
    }

    /// Acquire the current immutable snapshot for epoch pinning at Turn entry.
    pub fn snapshot(&self) -> Arc<DeclarativeSnapshot> {
        self.active.load_full()
    }

    fn has_overlay_files(&self) -> bool {
        let overlay = self.declarative_dir.join("overlay.json");
        let policies = self.declarative_dir.join("policies.json");
        let prompts = self.declarative_dir.join("prompts.json");
        let dag = self.declarative_dir.join("reasoning_dag.json");
        let graphs_dir = self.declarative_dir.join("graphs");
        overlay.is_file()
            || policies.is_file()
            || prompts.is_file()
            || dag.is_file()
            || graphs_dir.is_dir()
    }

    fn set_last_error(&self, err: Option<String>) {
        if let Ok(mut guard) = self.last_error.lock() {
            *guard = err;
        }
    }

    /// Validate `<data_root>/declarative/` overlay, persist immutable snapshot (`N=3`),
    /// and atomically swap `ArcSwap<DeclarativeSnapshot>`. Fail-Closed on ANY invalid file!
    pub fn reload(&self) -> Result<DeclarativeStatus, String> {
        let current = self.snapshot();
        let (next_bundle, next_graphs) = self.load_overlay_from_dir(&self.declarative_dir)?;
        if let Err(err) = validate_bundle(&next_bundle, &next_graphs) {
            self.set_last_error(Some(err.clone()));
            return Err(err);
        }

        let next_rev = next_bundle.revision.max(current.revision.saturating_add(1));
        let mut final_bundle = next_bundle;
        final_bundle.revision = next_rev;

        let ver = format!("v{next_rev}-{}", now_ms());
        let ver_dir = self.versions_dir.join(&ver);
        self.write_immutable_version(&ver_dir, &final_bundle, &next_graphs)?;

        let prev_ver = current.version.clone();
        // Write lkg.ptr before switching active.ptr so rollback always has a safe target.
        atomic_write_ptr(&self.declarative_dir.join("lkg.ptr"), &prev_ver)?;
        atomic_write_ptr(&self.declarative_dir.join("active.ptr"), &ver)?;

        let next_snap = DeclarativeSnapshot {
            version: ver,
            revision: next_rev,
            source: "declarative_overlay".to_string(),
            bundle: final_bundle,
            graphs: next_graphs,
            loaded_at_ms: now_ms(),
            previous_version: Some(prev_ver),
        };
        self.active.store(Arc::new(next_snap));
        self.set_last_error(None);
        if let Err(err) = self.prune_versions() {
            log_warn("declarative version prune", err);
        }
        Ok(self.status())
    }

    /// Atomically revert to the previous snapshot version (`active -> lkg`).
    pub fn rollback(&self) -> Result<DeclarativeStatus, String> {
        let current = self.snapshot();
        let lkg_ptr = read_ptr(&self.declarative_dir.join("lkg.ptr"))?;
        let target_ver = lkg_ptr
            .or_else(|| current.previous_version.clone())
            .ok_or_else(|| "no previous declarative snapshot available to roll back".to_string())?;
        if target_ver == "embedded-v1" {
            let embedded_graphs = load_embedded_graphs()?;
            let embedded_bundle = default_embedded_bundle();
            atomic_write_ptr(&self.declarative_dir.join("active.ptr"), "embedded-v1")?;
            self.active.store(Arc::new(DeclarativeSnapshot {
                version: "embedded-v1".to_string(),
                revision: embedded_bundle.revision,
                source: "embedded_rollback".to_string(),
                bundle: embedded_bundle,
                graphs: embedded_graphs,
                loaded_at_ms: now_ms(),
                previous_version: Some(current.version.clone()),
            }));
            self.set_last_error(None);
            return Ok(self.status());
        }
        let target_dir = self.versions_dir.join(validate_safe_id(&target_ver, "declarative version")?);
        if !target_dir.is_dir() {
            return Err(format!(
                "declarative LKG version dir missing: {}",
                target_dir.display()
            ));
        }
        self.activate_from_dir(&target_dir, &target_ver, "rollback", true)?;
        Ok(self.status())
    }

    fn activate_from_dir(
        &self,
        ver_dir: &Path,
        ver: &str,
        source: &str,
        write_ptr: bool,
    ) -> Result<(), String> {
        let bundle_path = ver_dir.join("bundle.json");
        let raw_bundle = fs::read_to_string(&bundle_path)
            .map_err(|e| format!("read {} failed: {e}", bundle_path.display()))?;
        let bundle: DeclarativeBundle = serde_json::from_str(&raw_bundle)
            .map_err(|e| format!("parse {} failed: {e}", bundle_path.display()))?;
        let graphs = read_graphs_dir(&ver_dir.join("graphs"))?;
        validate_bundle(&bundle, &graphs)?;
        let prev = self.snapshot().version.clone();
        if write_ptr {
            atomic_write_ptr(&self.declarative_dir.join("active.ptr"), ver)?;
        }
        self.active.store(Arc::new(DeclarativeSnapshot {
            version: ver.to_string(),
            revision: bundle.revision,
            source: source.to_string(),
            bundle,
            graphs,
            loaded_at_ms: now_ms(),
            previous_version: Some(prev),
        }));
        self.set_last_error(None);
        Ok(())
    }

    fn load_overlay_from_dir(
        &self,
        dir: &Path,
    ) -> Result<(DeclarativeBundle, BTreeMap<String, Value>), String> {
        let mut bundle = default_embedded_bundle();
        let mut graphs = load_embedded_graphs()?;

        let overlay_path = dir.join("overlay.json");
        if overlay_path.is_file() {
            let raw = fs::read_to_string(&overlay_path)
                .map_err(|e| format!("read {} failed: {e}", overlay_path.display()))?;
            let overlay: DeclarativeOverlay = serde_json::from_str(&raw)
                .map_err(|e| format!("invalid overlay.json: {e}"))?;
            bundle = bundle.apply_overlay(overlay);
        }

        let dag_path = dir.join("reasoning_dag.json");
        if dag_path.is_file() {
            let raw = fs::read_to_string(&dag_path)
                .map_err(|e| format!("read {} failed: {e}", dag_path.display()))?;
            let dag_cfg: ReasoningDagConfig = serde_json::from_str(&raw)
                .map_err(|e| format!("invalid reasoning_dag.json: {e}"))?;
            bundle.reasoning_dag = dag_cfg;
        }

        let policies_path = dir.join("policies.json");
        if policies_path.is_file() {
            let raw = fs::read_to_string(&policies_path)
                .map_err(|e| format!("read {} failed: {e}", policies_path.display()))?;
            let parsed: Value = serde_json::from_str(&raw)
                .map_err(|e| format!("invalid policies.json: {e}"))?;
            let map: BTreeMap<String, PolicyTableOverride> = if parsed.is_array() {
                let items: Vec<PolicyTableOverride> = serde_json::from_value(parsed)
                    .map_err(|e| format!("invalid policies.json array: {e}"))?;
                items.into_iter().map(|p| (p.table_id.clone(), p)).collect()
            } else {
                serde_json::from_value(parsed)
                    .map_err(|e| format!("invalid policies.json object: {e}"))?
            };
            for (k, v) in map {
                bundle.policy_overrides.insert(k, v);
            }
        }

        let prompts_path = dir.join("prompts.json");
        if prompts_path.is_file() {
            let raw = fs::read_to_string(&prompts_path)
                .map_err(|e| format!("read {} failed: {e}", prompts_path.display()))?;
            let map: BTreeMap<String, RolePromptSpec> = serde_json::from_str(&raw)
                .map_err(|e| format!("invalid prompts.json: {e}"))?;
            for (k, v) in map {
                bundle.role_prompts.insert(k, v);
            }
        }

        let graphs_dir = dir.join("graphs");
        if graphs_dir.is_dir() {
            let overlay_graphs = read_graphs_dir(&graphs_dir)?;
            for (k, v) in overlay_graphs {
                graphs.insert(k, v);
            }
        }

        Ok((bundle, graphs))
    }

    fn write_immutable_version(
        &self,
        ver_dir: &Path,
        bundle: &DeclarativeBundle,
        graphs: &BTreeMap<String, Value>,
    ) -> Result<(), String> {
        if ver_dir.exists() {
            return Err(format!(
                "immutable declarative version dir already exists: {}",
                ver_dir.display()
            ));
        }
        let graphs_dir = ver_dir.join("graphs");
        fs::create_dir_all(&graphs_dir)
            .map_err(|e| format!("create {} failed: {e}", graphs_dir.display()))?;
        let bundle_bytes = serde_json::to_vec_pretty(bundle)
            .map_err(|e| format!("serialize bundle failed: {e}"))?;
        atomic_write_bytes(&ver_dir.join("bundle.json"), &bundle_bytes)?;
        for (name, val) in graphs {
            let safe = validate_safe_id(name, "graph filename")?;
            let bytes = serde_json::to_vec_pretty(val)
                .map_err(|e| format!("serialize graph {safe} failed: {e}"))?;
            atomic_write_bytes(&graphs_dir.join(safe), &bytes)?;
        }
        let meta = json!({
            "version": ver_dir.file_name().and_then(|s| s.to_str()).unwrap_or(""),
            "revision": bundle.revision,
            "dataRoot": self.data_root.display().to_string(),
            "createdAtMs": now_ms(),
        });
        atomic_write_bytes(
            &ver_dir.join("meta.json"),
            &serde_json::to_vec_pretty(&meta).map_err(|e| e.to_string())?,
        )?;
        Ok(())
    }

    fn prune_versions(&self) -> Result<(), String> {
        let pins = mini_store::read_slot_pins(&self.declarative_dir).map_err(|e| e.to_string())?;
        let pin_refs: Vec<&str> = pins.iter().map(String::as_str).collect();
        mini_store::prune_version_dirs(&self.versions_dir, self.max_versions, &pin_refs)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub fn status(&self) -> DeclarativeStatus {
        let snap = self.snapshot();
        let lkg_version = read_ptr(&self.declarative_dir.join("lkg.ptr"))
            .ok()
            .flatten()
            .or_else(|| snap.previous_version.clone());
        let retained_versions = list_subdirs_sorted(&self.versions_dir).unwrap_or_default();
        let last_error = self
            .last_error
            .lock()
            .ok()
            .and_then(|g| g.clone());
        DeclarativeStatus {
            ok: last_error.is_none(),
            active_version: snap.version.clone(),
            lkg_version,
            revision: snap.revision,
            bundle_id: snap.bundle.bundle_id.clone(),
            source: snap.source.clone(),
            graph_ids: snap.graphs.keys().cloned().collect(),
            policy_override_count: snap.bundle.policy_overrides.len(),
            role_prompt_count: snap.bundle.role_prompts.len(),
            loaded_at_ms: snap.loaded_at_ms,
            retained_versions,
            last_error,
        }
    }

    /// Optional mtime watcher that triggers `reload()` whenever `<data_root>/declarative/` changes.
    pub fn spawn_watcher(self: &Arc<Self>, poll_every: Duration) -> JoinHandle<()> {
        let host = Arc::clone(self);
        tokio::spawn(async move {
            let mut last_seen = max_tree_mtime_ms(host.declarative_dir());
            let mut ticker = interval(poll_every);
            loop {
                ticker.tick().await;
                let cur = max_tree_mtime_ms(host.declarative_dir());
                if cur > last_seen {
                    last_seen = cur;
                    if let Err(err) = host.reload() {
                        log_warn("declarative watcher reload rejected", err);
                    }
                }
            }
        })
    }
}

fn read_graphs_dir(dir: &Path) -> Result<BTreeMap<String, Value>, String> {
    let mut out = BTreeMap::new();
    let rd = fs::read_dir(dir).map_err(|e| format!("read_dir {} failed: {e}", dir.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("read_dir entry {} failed: {e}", dir.display()))?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| format!("non-utf8 graph filename: {}", path.display()))?
            .to_string();
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("read graph {} failed: {e}", path.display()))?;
        let val: Value =
            serde_json::from_str(&raw).map_err(|e| format!("invalid JSON graph {name}: {e}"))?;
        validate_dag_json(&val, &name)?;
        out.insert(name, val);
    }
    Ok(out)
}
