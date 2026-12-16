//! Typed Subject Chip Registry & Live-Modifiable Permission Policy Overlay.
//!
//! Capabilities in this module:
//! 1. Live export of all S1–S11 `CompositeChip` pipelines (`subjectChips`) via
//!    `export_runtime_dag_tables_json()`, replacing legacy `dag_engine` tables.
//! 2. `RuntimePolicyTableOverride`: structured, fail-closed runtime overlay on top of
//!    `ROLE_SCOPE_AND_TOOL_TABLE` and `APPROVAL_AUTHORITY_TABLE`.

use super::approval_policy_op::{
    export_approval_authority_matrix_json, is_role_workspace_sandbox_unrestricted,
    lookup_approval_policy, lookup_role_scope_and_tool, resolve_role_profile_id,
    should_extend_sandbox_with_write_scope, ApprovalRouteTarget, ApprovalTrigger, RoleProfileId,
    ToolConfigAuthority,
};
use crate::subjects::{
    s1_governance::{s1_policy_governance, s1_workspace_create},
    s10_provider_routing::{s10_provider_failover, s10_provider_select},
    s11_projection::{
        s11_board_projection, s11_bug_view_projection, s11_execution_graph,
        s11_member_dual_status, s11_project_overview,
    },
    s2_archive::{s2_bug_create, s2_bug_dispatch, s2_bug_transition},
    s3_commitment::{s3_ticket_create_admission, s3_ticket_dispatch, s3_ticket_settlement},
    s4_execution::{
        s4_task_close_turn, s4_task_create_admission, s4_task_mutation, s4_task_wakeup,
    },
    s5_turn_verification::{
        s5_review_acceptance, s5_stream_step_route, s5_tool_exec_gate, s5_tool_sandbox_plan,
    },
    s6_escalation_intake::{s6_chat_intake_route, s6_escalation_triage, s6_inbox_intake},
    s7_patrol_telemetry::{s7_patrol_ingest, s7_watchdog_sweep},
    s8_knowledge_design::{s8_design_admission, s8_memory_settlement},
    s9_edge_channels::{s9_cluster_route, s9_qqbot_inbound},
};
use ha_types::{ConsoleAgentRole, SubagentRole};
use pipeline_runtime::{
    ontology::{CompositeChip, Inspection},
    ArcContract, Edge, Graph, IteratorKind, Node, Selector, ValueType,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

// All 11 Subjects (S1..S11) execute through compile-time-validated `#[compile_chips(typed)]`
// pipelines in `crates/ha-operators/src/subjects/`; legacy `dag_engine` runtime tables have been removed.

fn export_subject_chip_json(subject_id: &str, insp: &Inspection) -> Value {
    let mut mermaid = String::from("flowchart TD\n");
    for node in &insp.graph.nodes {
        let in_port = node.inputs.first().map(String::as_str).unwrap_or("");
        let out_port = node.output.id.as_str();
        mermaid.push_str(&format!(
            "    {}[\"{}<br/>{} -> {}\"]\n",
            node.id, node.id, in_port, out_port
        ));
    }
    for edge in &insp.graph.edges {
        mermaid.push_str(&format!(
            "    {} -->|{}| {}\n",
            edge.from, edge.arc_id, edge.to
        ));
    }
    let steps_json: Vec<Value> = insp
        .graph
        .nodes
        .iter()
        .map(|node| {
            let in_port = node.inputs.first().map(String::as_str).unwrap_or("");
            let effect = insp
                .execution
                .iter()
                .find(|s| s.chip == node.id)
                .and_then(|s| s.effect)
                .map(|e| format!("{e:?}"))
                .unwrap_or_else(|| "Pure".to_string());
            json!({
                "name": node.id,
                "inputPort": in_port,
                "outputPort": node.output.id,
                "effect": effect,
            })
        })
        .collect();
    json!({
        "name": insp.graph.id,
        "subject": subject_id,
        "entryPort": insp.graph.inputs.first().map(|a| a.id.as_str()).unwrap_or(""),
        "exitPort": insp.graph.outputs.first().map(String::as_str).unwrap_or(""),
        "steps": steps_json,
        "mermaid": mermaid,
        "graph": serde_json::to_value(&insp.graph).expect("serialize compiler Graph"),
    })
}

fn all_subject_chip_specs() -> Vec<(&'static str, Inspection)> {
    vec![
        ("S1_WORKSPACE_GOVERNANCE", s1_policy_governance().inspect()),
        ("S1_WORKSPACE_GOVERNANCE", s1_workspace_create().inspect()),
        ("S2_ARCHIVE", s2_bug_create().inspect()),
        ("S2_ARCHIVE", s2_bug_transition().inspect()),
        ("S2_ARCHIVE", s2_bug_dispatch().inspect()),
        ("S3_COMMITMENT", s3_ticket_create_admission().inspect()),
        ("S3_COMMITMENT", s3_ticket_dispatch().inspect()),
        ("S3_COMMITMENT", s3_ticket_settlement().inspect()),
        ("S4_EXECUTION", s4_task_create_admission().inspect()),
        ("S4_EXECUTION", s4_task_wakeup().inspect()),
        ("S4_EXECUTION", s4_task_mutation().inspect()),
        ("S4_EXECUTION", s4_task_close_turn().inspect()),
        ("S5_TURN_VERIFICATION", s5_tool_exec_gate().inspect()),
        ("S5_TURN_VERIFICATION", s5_tool_sandbox_plan().inspect()),
        ("S5_TURN_VERIFICATION", s5_stream_step_route().inspect()),
        ("S5_TURN_VERIFICATION", s5_review_acceptance().inspect()),
        ("S6_ESCALATION_INTAKE", s6_escalation_triage().inspect()),
        ("S6_ESCALATION_INTAKE", s6_inbox_intake().inspect()),
        ("S6_ESCALATION_INTAKE", s6_chat_intake_route().inspect()),
        ("S7_PATROL_TELEMETRY", s7_watchdog_sweep().inspect()),
        ("S7_PATROL_TELEMETRY", s7_patrol_ingest().inspect()),
        ("S8_KNOWLEDGE_DESIGN", s8_memory_settlement().inspect()),
        ("S8_KNOWLEDGE_DESIGN", s8_design_admission().inspect()),
        ("S9_EDGE_CHANNELS", s9_qqbot_inbound().inspect()),
        ("S9_EDGE_CHANNELS", s9_cluster_route().inspect()),
        ("S10_PROVIDER_ROUTING", s10_provider_select().inspect()),
        ("S10_PROVIDER_ROUTING", s10_provider_failover().inspect()),
        ("S11_PROJECTION", s11_board_projection().inspect()),
        ("S11_PROJECTION", s11_bug_view_projection().inspect()),
        ("S11_PROJECTION", s11_project_overview().inspect()),
        ("S11_PROJECTION", s11_member_dual_status().inspect()),
        ("S11_PROJECTION", s11_execution_graph().inspect()),
    ]
}

/// Exports the complete S1–S11 `CompositeChip` registry (`subjectChips`).
pub fn export_runtime_dag_tables_json() -> Value {
    let subject_chips: Vec<Value> = all_subject_chip_specs()
        .into_iter()
        .map(|(subject, insp)| export_subject_chip_json(subject, &insp))
        .collect();
    json!({
        "ok": true,
        "engine": "typed_composite_chip_sese_v2",
        "compiler": "appsdk_chip_compiler",
        "tables": [],
        "subjectChips": subject_chips,
    })
}

#[derive(Clone, Copy)]
enum DagpipeGraphSegment {
    /// Compiled `CompositeChip` graph ID from `all_subject_chip_specs()`.
    Chip(&'static str),
    /// Runtime bridge node connecting adjacent compiled chips (input = previous chip output,
    /// output = next chip input).
    RuntimeBridge(&'static str),
}

struct DagpipeGraphSpec {
    subject_id: &'static str,
    file_stem: &'static str,
    segments: &'static [DagpipeGraphSegment],
}

const DAGPIPE_GRAPH_SPECS: &[DagpipeGraphSpec] = &[
    DagpipeGraphSpec {
        subject_id: "S1_WORKSPACE_GOVERNANCE",
        file_stem: "s1-policy-governance",
        segments: &[DagpipeGraphSegment::Chip("S1PolicyGovernance")],
    },
    DagpipeGraphSpec {
        subject_id: "S2_ARCHIVE",
        file_stem: "s2-bug-lifecycle",
        segments: &[
            DagpipeGraphSegment::Chip("S2BugCreate"),
            DagpipeGraphSegment::RuntimeBridge("persist_created_bug"),
            DagpipeGraphSegment::Chip("S2BugDispatch"),
            DagpipeGraphSegment::RuntimeBridge("persist_dispatched_bug"),
            DagpipeGraphSegment::Chip("S2BugTransition"),
        ],
    },
    DagpipeGraphSpec {
        subject_id: "S3_COMMITMENT",
        file_stem: "s3-ticket-delegation",
        segments: &[DagpipeGraphSegment::Chip("S3TicketDispatch")],
    },
    DagpipeGraphSpec {
        subject_id: "S4_EXECUTION",
        file_stem: "s4-task-execution",
        segments: &[
            DagpipeGraphSegment::Chip("S4TaskCreateAdmission"),
            DagpipeGraphSegment::RuntimeBridge("persist_and_enqueue_task"),
            DagpipeGraphSegment::Chip("S4TaskWakeup"),
            DagpipeGraphSegment::RuntimeBridge("apply_task_wakeup"),
            DagpipeGraphSegment::Chip("S4TaskMutation"),
            DagpipeGraphSegment::RuntimeBridge("execute_and_collect_close_facts"),
            DagpipeGraphSegment::Chip("S4TaskCloseTurn"),
        ],
    },
    DagpipeGraphSpec {
        subject_id: "S5_TURN_VERIFICATION",
        file_stem: "s5-turn-verification",
        segments: &[
            DagpipeGraphSegment::Chip("S5StreamStepRoute"),
            DagpipeGraphSegment::RuntimeBridge("dispatch_stream_step_to_tool_gate"),
            DagpipeGraphSegment::Chip("S5ToolExecGate"),
            DagpipeGraphSegment::RuntimeBridge("select_admitted_tool_call"),
            DagpipeGraphSegment::Chip("S5ToolSandboxPlan"),
            DagpipeGraphSegment::RuntimeBridge("execute_tool_batch_and_collect_review"),
            DagpipeGraphSegment::Chip("S5ReviewAcceptance"),
        ],
    },
    DagpipeGraphSpec {
        subject_id: "S6_ESCALATION_INTAKE",
        file_stem: "s6-escalation-intake",
        segments: &[
            DagpipeGraphSegment::Chip("S6EscalationTriage"),
            DagpipeGraphSegment::RuntimeBridge("persist_escalation_and_prepare_inbox"),
            DagpipeGraphSegment::Chip("S6InboxIntake"),
            DagpipeGraphSegment::RuntimeBridge("flush_or_receive_chat_intake"),
            DagpipeGraphSegment::Chip("S6ChatIntakeRoute"),
        ],
    },
    DagpipeGraphSpec {
        subject_id: "S7_PATROL_TELEMETRY",
        file_stem: "s7-patrol-telemetry",
        segments: &[
            DagpipeGraphSegment::Chip("S7WatchdogSweep"),
            DagpipeGraphSegment::RuntimeBridge("execute_watchdog_sweep_and_prepare_patrol_ingest"),
            DagpipeGraphSegment::Chip("S7PatrolIngest"),
        ],
    },
    DagpipeGraphSpec {
        subject_id: "S8_KNOWLEDGE_DESIGN",
        file_stem: "s8-knowledge-design",
        segments: &[
            DagpipeGraphSegment::Chip("S8MemorySettlement"),
            DagpipeGraphSegment::RuntimeBridge("persist_memory_settlement_and_prepare_design"),
            DagpipeGraphSegment::Chip("S8DesignAdmission"),
        ],
    },
    DagpipeGraphSpec {
        subject_id: "S9_EDGE_CHANNELS",
        file_stem: "s9-edge-channels",
        segments: &[
            DagpipeGraphSegment::Chip("S9QqbotInbound"),
            DagpipeGraphSegment::RuntimeBridge("dispatch_inbound_and_prepare_cluster_route"),
            DagpipeGraphSegment::Chip("S9ClusterRoute"),
        ],
    },
    DagpipeGraphSpec {
        subject_id: "S10_PROVIDER_ROUTING",
        file_stem: "s10-provider-routing",
        segments: &[
            DagpipeGraphSegment::Chip("S10ProviderSelect"),
            DagpipeGraphSegment::RuntimeBridge("execute_request_and_detect_failure"),
            DagpipeGraphSegment::Chip("S10ProviderFailover"),
        ],
    },
    DagpipeGraphSpec {
        subject_id: "S11_PROJECTION",
        file_stem: "s11-projection",
        segments: &[
            DagpipeGraphSegment::Chip("S11BoardProjection"),
            DagpipeGraphSegment::RuntimeBridge("project_board_and_prepare_bug_view"),
            DagpipeGraphSegment::Chip("S11BugViewProjection"),
            DagpipeGraphSegment::RuntimeBridge("prepare_project_overview_projection"),
            DagpipeGraphSegment::Chip("S11ProjectOverview"),
            DagpipeGraphSegment::RuntimeBridge("prepare_member_dual_status_projection"),
            DagpipeGraphSegment::Chip("S11MemberDualStatus"),
            DagpipeGraphSegment::RuntimeBridge("prepare_execution_graph_projection"),
            DagpipeGraphSegment::Chip("S11ExecutionGraph"),
        ],
    },
];

/// Canonical `(subject_id, file_stem)` mappings covering every registered S1–S11 subject.
pub const SUBJECT_DAGPIPE_GRAPHS: [(&str, &str); 11] = {
    let mut out = [("", ""); 11];
    let mut i = 0;
    while i < DAGPIPE_GRAPH_SPECS.len() {
        out[i] = (
            DAGPIPE_GRAPH_SPECS[i].subject_id,
            DAGPIPE_GRAPH_SPECS[i].file_stem,
        );
        i += 1;
    }
    out
};

fn pascal_to_snake(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 8);
    for (idx, &ch) in chars.iter().enumerate() {
        if ch.is_ascii_uppercase() {
            let prev_is_lower_or_digit = idx > 0
                && (chars[idx - 1].is_ascii_lowercase() || chars[idx - 1].is_ascii_digit());
            let next_is_lower = chars.get(idx + 1).is_some_and(|c| c.is_ascii_lowercase());
            let prev_is_upper = idx > 0 && chars[idx - 1].is_ascii_uppercase();
            if idx > 0 && (prev_is_lower_or_digit || (prev_is_upper && next_is_lower)) {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn build_dagpipe_node(subject_tag: &str, id: String, in_arc: String, out_arc: String) -> Node {
    let operator = format!("humanagent-{subject_tag}-{}", id.replace('_', "-"));
    Node {
        id,
        operator,
        operator_version: "1".to_string(),
        inputs: vec![in_arc],
        output: ArcContract {
            id: out_arc,
            schema: ValueType::Object,
        },
        input_selector: Selector::default(),
        output_selector: Selector::default(),
        iterator: IteratorKind::Whole,
    }
}

fn find_chip_inspection<'a>(
    specs: &'a [(&'static str, Inspection)],
    subject_id: &str,
    chip_id: &str,
) -> Result<&'a Inspection, String> {
    let (found_subject, insp) = specs
        .iter()
        .find(|(_, insp)| insp.graph.id == chip_id)
        .ok_or_else(|| format!("missing compiled chip `{chip_id}` in all_subject_chip_specs()"))?;
    if *found_subject != subject_id {
        return Err(format!(
            "chip `{chip_id}` belongs to `{found_subject}`, expected `{subject_id}`"
        ));
    }
    Ok(insp)
}

/// Builds a validated `pipeline_runtime::Graph` for `file_stem` directly from
/// `all_subject_chip_specs()` (`Inspection.graph`).
pub fn generate_subject_dagpipe_graph(file_stem: &str) -> Result<Graph, String> {
    let spec = DAGPIPE_GRAPH_SPECS
        .iter()
        .find(|spec| spec.file_stem == file_stem)
        .ok_or_else(|| format!("unknown dagpipe graph file_stem `{file_stem}`"))?;
    let subject_tag = spec
        .file_stem
        .split('-')
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("invalid file_stem `{file_stem}`"))?;
    let all_specs = all_subject_chip_specs();

    let mut nodes = Vec::new();
    for (idx, segment) in spec.segments.iter().enumerate() {
        match segment {
            DagpipeGraphSegment::Chip(chip_id) => {
                let insp = find_chip_inspection(&all_specs, spec.subject_id, chip_id)?;
                for compiled_node in &insp.graph.nodes {
                    let in_arc = compiled_node
                        .inputs
                        .first()
                        .cloned()
                        .ok_or_else(|| format!("compiled node `{}` has no input ARC", compiled_node.id))?;
                    nodes.push(build_dagpipe_node(
                        subject_tag,
                        pascal_to_snake(&compiled_node.id),
                        in_arc,
                        compiled_node.output.id.clone(),
                    ));
                }
            }
            DagpipeGraphSegment::RuntimeBridge(bridge_id) => {
                let prev_chip = match idx.checked_sub(1).and_then(|i| spec.segments.get(i)) {
                    Some(DagpipeGraphSegment::Chip(id)) => {
                        find_chip_inspection(&all_specs, spec.subject_id, id)?
                    }
                    _ => {
                        return Err(format!(
                            "runtime bridge `{bridge_id}` in `{file_stem}` must follow a Chip segment"
                        ))
                    }
                };
                let next_chip = match spec.segments.get(idx + 1) {
                    Some(DagpipeGraphSegment::Chip(id)) => {
                        find_chip_inspection(&all_specs, spec.subject_id, id)?
                    }
                    _ => {
                        return Err(format!(
                            "runtime bridge `{bridge_id}` in `{file_stem}` must precede a Chip segment"
                        ))
                    }
                };
                let in_arc = prev_chip
                    .graph
                    .outputs
                    .first()
                    .cloned()
                    .ok_or_else(|| format!("chip `{}` has no output ARC", prev_chip.graph.id))?;
                let out_arc = next_chip
                    .graph
                    .inputs
                    .first()
                    .map(|arc| arc.id.clone())
                    .ok_or_else(|| format!("chip `{}` has no input ARC", next_chip.graph.id))?;
                nodes.push(build_dagpipe_node(
                    subject_tag,
                    (*bridge_id).to_string(),
                    in_arc,
                    out_arc,
                ));
            }
        }
    }

    let first_input = nodes
        .first()
        .and_then(|n| n.inputs.first())
        .cloned()
        .ok_or_else(|| format!("graph `{file_stem}` produced no input ARC"))?;
    let last_output = nodes
        .last()
        .map(|n| n.output.id.clone())
        .ok_or_else(|| format!("graph `{file_stem}` produced no output ARC"))?;

    let mut edges = Vec::with_capacity(nodes.len().saturating_sub(1));
    for pair in nodes.windows(2) {
        let from = &pair[0];
        let to = &pair[1];
        let next_input = to
            .inputs
            .first()
            .ok_or_else(|| format!("node `{}` missing input ARC", to.id))?;
        if &from.output.id != next_input {
            return Err(format!(
                "ARC mismatch in `{file_stem}` between `{}` (`{}`) and `{}` (`{next_input}`)",
                from.id, from.output.id, to.id
            ));
        }
        edges.push(Edge {
            from: from.id.clone(),
            to: to.id.clone(),
            arc_id: from.output.id.clone(),
        });
    }

    let graph = Graph {
        id: spec.file_stem.to_string(),
        version: "1".to_string(),
        inputs: vec![ArcContract {
            id: first_input,
            schema: ValueType::Object,
        }],
        nodes,
        edges,
        outputs: vec![last_output],
    };
    pipeline_runtime::graph_topology(&graph)
        .map_err(|e| format!("generated graph `{file_stem}` failed SESE topology: {e}"))?;
    Ok(graph)
}

/// Deterministically generates the `docs/dagpipe/graphs/<file_stem>.graph.json` `Value`
/// from the compiled S1–S11 `CompositeChip` registry (`all_subject_chip_specs()`).
pub fn generate_subject_dagpipe_graph_json(file_stem: &str) -> Value {
    let graph = generate_subject_dagpipe_graph(file_stem)
        .unwrap_or_else(|e| panic!("failed to generate dagpipe graph `{file_stem}`: {e}"));
    serde_json::to_value(&graph).expect("serialize generated dagpipe Graph")
}

// ---------------------------------------------------------------------------
// 3. Live-Modifiable Permission & Approval Policy Overlay
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRouteOverrideRule {
    pub role: ConsoleAgentRole,
    pub trigger: ApprovalTrigger,
    pub route: ApprovalRouteTarget,
    pub requires_human: bool,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPolicyOverride {
    /// Project-scoped workspace sandbox exemption overrides per `ConsoleAgentRole`.
    #[serde(default)]
    pub role_sandbox_unrestricted: BTreeMap<String, bool>,
    /// Project-scoped `writeScope` sandbox extension overrides per `RoleProfileId`.
    #[serde(default)]
    pub role_write_scope_extends_sandbox: BTreeMap<String, bool>,
    /// Project-scoped `(role, trigger) -> (route, requires_human)` routing overrides.
    #[serde(default)]
    pub approval_route_overrides: Vec<ApprovalRouteOverrideRule>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub updated_by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyMutationScope<'a> {
    Global,
    Project(&'a str),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimePolicyTableOverride {
    /// Dynamically override workspace sandbox exemption per `ConsoleAgentRole`
    /// (key: `ceo` | `explicit` | `implicit` | `memory` | `patrol` | `auditor`).
    #[serde(default)]
    pub role_sandbox_unrestricted: BTreeMap<String, bool>,
    /// Dynamically override whether `writeScope` extends sandbox per `RoleProfileId`
    /// (key: snake_case `RoleProfileId`, e.g. `worker`, `implicit`, `reviewer`).
    #[serde(default)]
    pub role_write_scope_extends_sandbox: BTreeMap<String, bool>,
    /// Dynamically override `(role, trigger) -> (route, requires_human)` routing entries.
    #[serde(default)]
    pub approval_route_overrides: Vec<ApprovalRouteOverrideRule>,
    /// Per-project dynamic policy overrides managed by each project's Explicit Agent (or CEO).
    #[serde(default)]
    pub project_overrides: BTreeMap<String, ProjectPolicyOverride>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub updated_by: Option<String>,
}

fn role_key(role: ConsoleAgentRole) -> &'static str {
    match role {
        ConsoleAgentRole::Ceo => "ceo",
        ConsoleAgentRole::Explicit => "explicit",
        ConsoleAgentRole::Implicit => "implicit",
        ConsoleAgentRole::Memory => "memory",
        ConsoleAgentRole::Patrol => "patrol",
        ConsoleAgentRole::Auditor => "auditor",
    }
}

fn parse_role_key(key: &str) -> Result<ConsoleAgentRole, String> {
    match key {
        "ceo" => Ok(ConsoleAgentRole::Ceo),
        "explicit" => Ok(ConsoleAgentRole::Explicit),
        "implicit" => Ok(ConsoleAgentRole::Implicit),
        "memory" => Ok(ConsoleAgentRole::Memory),
        "patrol" => Ok(ConsoleAgentRole::Patrol),
        "auditor" => Ok(ConsoleAgentRole::Auditor),
        other => Err(format!("unknown ConsoleAgentRole key `{other}`")),
    }
}

fn profile_key(profile: RoleProfileId) -> String {
    serde_json::to_value(profile)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default()
}

fn parse_profile_key(key: &str) -> Result<RoleProfileId, String> {
    serde_json::from_value(Value::String(key.to_string()))
        .map_err(|_| format!("unknown RoleProfileId key `{key}`"))
}

fn validate_policy_fields(
    scope_label: &str,
    role_sandbox_unrestricted: &BTreeMap<String, bool>,
    role_write_scope_extends_sandbox: &BTreeMap<String, bool>,
    approval_route_overrides: &[ApprovalRouteOverrideRule],
) -> Result<(), String> {
    for key in role_sandbox_unrestricted.keys() {
        parse_role_key(key).map_err(|e| format!("{scope_label}: {e}"))?;
    }
    for key in role_write_scope_extends_sandbox.keys() {
        parse_profile_key(key).map_err(|e| format!("{scope_label}: {e}"))?;
    }
    for (idx, rule) in approval_route_overrides.iter().enumerate() {
        if rule.trigger == ApprovalTrigger::DestructiveCapability
            && rule.route == ApprovalRouteTarget::SelfDecideNoApproval
        {
            return Err(format!(
                "{scope_label}.approvalRouteOverrides[{idx}]: DestructiveCapability cannot be overridden to self_decide_no_approval"
            ));
        }
        if approval_route_overrides[idx + 1..]
            .iter()
            .any(|other| other.role == rule.role && other.trigger == rule.trigger)
        {
            return Err(format!(
                "{scope_label}.approvalRouteOverrides[{idx}]: duplicate override for ({:?}, {:?})",
                rule.role, rule.trigger
            ));
        }
    }
    Ok(())
}

fn validate_worker_write_scope_extension(
    scope_label: &str,
    role_write_scope_extends_sandbox: &BTreeMap<String, bool>,
) -> Result<(), String> {
    let worker_key = profile_key(RoleProfileId::Worker);
    if role_write_scope_extends_sandbox
        .get(&worker_key)
        .copied()
        .unwrap_or(false)
    {
        return Err(format!(
            "{scope_label}.roleWriteScopeExtendsSandbox[worker]: Worker writeScope cannot extend the workspace sandbox"
        ));
    }
    Ok(())
}

/// Fail-closed validation for a single project's dynamic policy override.
pub fn validate_project_policy_override(
    project_id: &str,
    ov: &ProjectPolicyOverride,
) -> Result<(), String> {
    let pid = project_id.trim();
    if pid.is_empty() || pid == ha_types::DEFAULT_GLOBAL_PROJECT_ID {
        return Err(format!("invalid project policy target `{project_id}`"));
    }
    validate_policy_fields(
        &format!("projectOverrides[{pid}]"),
        &ov.role_sandbox_unrestricted,
        &ov.role_write_scope_extends_sandbox,
        &ov.approval_route_overrides,
    )?;
    validate_worker_write_scope_extension(
        &format!("projectOverrides[{pid}]"),
        &ov.role_write_scope_extends_sandbox,
    )
}

/// Scope-bound authority guard driven by `ROLE_SCOPE_AND_TOOL_TABLE`:
/// - `CEO` (`FullGlobalAndProject`): may mutate `Global` and any `Project(pid)`.
/// - `Explicit` (`ProjectLocal` + `can_approve_internal`): may mutate ONLY its own `Project(pid)`.
/// - All other roles: Fail-Closed denied.
pub fn authorize_policy_table_mutation(
    actor_role: ConsoleAgentRole,
    actor_project_id: Option<&str>,
    target_scope: PolicyMutationScope<'_>,
) -> Result<(), String> {
    let profile = resolve_role_profile_id(actor_role, None, false, false);
    let rule = lookup_role_scope_and_tool(profile);
    match rule.tool_config_authority {
        ToolConfigAuthority::FullGlobalAndProject => Ok(()),
        ToolConfigAuthority::ProjectLocal if rule.can_approve_internal => match target_scope {
            PolicyMutationScope::Global => Err(
                "项目显式 Agent 仅可管理本项目的权限策略表，无权修改全局策略表（全局权限归 CEO）"
                    .to_string(),
            ),
            PolicyMutationScope::Project(target_pid) => {
                let target_pid = target_pid.trim();
                let own_pid = actor_project_id.map(str::trim).filter(|s| !s.is_empty());
                if target_pid.is_empty() {
                    return Err("target projectId 不能为空".to_string());
                }
                if own_pid == Some(target_pid) {
                    Ok(())
                } else {
                    Err(format!(
                        "越权拒绝：当前显式 Agent 仅归属项目 `{}`，无权修改项目 `{target_pid}` 的访问权限",
                        own_pid.unwrap_or("<unknown>")
                    ))
                }
            }
        },
        _ => Err(format!(
            "角色 {:?} 无动态修改权限策略表的权限（仅 CEO 可改全局/跨项目，项目显式 Agent 可改本项目）",
            actor_role
        )),
    }
}

/// Fail-closed validation for dynamic runtime policy table updates.
/// Rejects unknown role/profile keys, duplicate `(role, trigger)` overrides, or
/// overriding `DestructiveCapability` to `SelfDecideNoApproval` (hard safety invariant).
pub fn validate_runtime_policy_override(ov: &RuntimePolicyTableOverride) -> Result<(), String> {
    validate_policy_fields(
        "global",
        &ov.role_sandbox_unrestricted,
        &ov.role_write_scope_extends_sandbox,
        &ov.approval_route_overrides,
    )?;
    validate_worker_write_scope_extension("global", &ov.role_write_scope_extends_sandbox)?;
    for (pid, pov) in &ov.project_overrides {
        validate_project_policy_override(pid, pov)?;
    }
    Ok(())
}

fn project_policy<'a>(
    project_id: Option<&str>, overrides: &'a RuntimePolicyTableOverride,
) -> Option<&'a ProjectPolicyOverride> {
    project_id.map(str::trim).filter(|s| !s.is_empty())
        .and_then(|id| overrides.project_overrides.get(id))
}

fn policy_flag(project: Option<&bool>, global: Option<&bool>, baseline: bool) -> bool {
    let layers = [project, global, Some(&baseline)];
    *crate::table_rows::ordered(&layers, |value| value.is_some())
        .copied().flatten().expect("compiled policy baseline")
}

/// Resolves whether a role bypasses workspace path sandbox, applying project override ->
/// global override -> compiled baseline in strict precedence order.
pub fn resolve_effective_role_sandbox_unrestricted_for_project(
    role: ConsoleAgentRole,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    let rk = role_key(role);
    policy_flag(
        project_policy(project_id, overrides).and_then(|p| p.role_sandbox_unrestricted.get(rk)),
        overrides.role_sandbox_unrestricted.get(rk),
        is_role_workspace_sandbox_unrestricted(role),
    )
}

/// Resolves whether a role bypasses workspace path sandbox (global scope).
pub fn resolve_effective_role_sandbox_unrestricted(
    role: ConsoleAgentRole,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    resolve_effective_role_sandbox_unrestricted_for_project(role, None, overrides)
}

/// Resolves whether `writeScope` extends sandbox roots, applying project override ->
/// global override -> compiled baseline in strict precedence order.
pub fn resolve_effective_write_scope_extends_sandbox_for_project(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    let profile = resolve_role_profile_id(role, subagent_role, is_design_agent, false);
    if profile == RoleProfileId::Worker {
        return false;
    }
    let pk = profile_key(profile);
    policy_flag(
        project_policy(project_id, overrides).and_then(|p| p.role_write_scope_extends_sandbox.get(&pk)),
        overrides.role_write_scope_extends_sandbox.get(&pk),
        should_extend_sandbox_with_write_scope(role, subagent_role, is_design_agent),
    )
}

/// Resolves whether `writeScope` extends sandbox roots (global scope).
pub fn resolve_effective_write_scope_extends_sandbox(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    resolve_effective_write_scope_extends_sandbox_for_project(
        role,
        subagent_role,
        is_design_agent,
        None,
        overrides,
    )
}

/// Resolves `(ApprovalRouteTarget, requires_human)` for `(role, trigger)`, applying project override ->
/// global override -> compiled baseline.
pub fn resolve_effective_approval_route_for_project(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> (ApprovalRouteTarget, bool) {
    let project = project_policy(project_id, overrides);
    let lookup = |rules: &[ApprovalRouteOverrideRule]| {
        appsdk_table_engine::find_rule(rules, |r| r.role == role && r.trigger == trigger)
            .map(|row| row.map(|r| (r.route, r.requires_human)))
    };
    let layers = [
        lookup(project.map_or(&[], |p| p.approval_route_overrides.as_slice())),
        lookup(&overrides.approval_route_overrides),
        Ok(lookup_approval_policy(role, trigger).map(|r| (r.route, r.requires_human))),
    ];
    crate::table_rows::ordered(&layers, |layer| !matches!(layer, Ok(None)))
        .and_then(|layer| layer.ok().flatten())
        .unwrap_or((ApprovalRouteTarget::Forbidden, false))
}

/// Resolves `(ApprovalRouteTarget, requires_human)` for `(role, trigger)` (global scope).
pub fn resolve_effective_approval_route(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
    overrides: &RuntimePolicyTableOverride,
) -> (ApprovalRouteTarget, bool) {
    resolve_effective_approval_route_for_project(role, trigger, None, overrides)
}

/// Exports the combined compiled baseline + live runtime policy overrides.
pub fn export_effective_policy_table_json(overrides: &RuntimePolicyTableOverride) -> Value {
    json!({
        "ok": true,
        "baseline": export_approval_authority_matrix_json(),
        "runtimeOverrides": overrides,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_executable_dags_pass_sese_validation() {
        for (_subject, insp) in all_subject_chip_specs() {
            pipeline_runtime::graph_topology(&insp.graph)
                .unwrap_or_else(|e| panic!("subject chip {} topology failed: {e}", insp.graph.id));
        }

        let exported = export_runtime_dag_tables_json();
        assert_eq!(exported["engine"], "typed_composite_chip_sese_v2");
        assert_eq!(exported["compiler"], "appsdk_chip_compiler");
        assert_eq!(exported["tables"].as_array().map(|a| a.len()), Some(0));
        assert_eq!(
            exported["subjectChips"].as_array().map(|a| a.len()),
            Some(32)
        );
    }

    #[test]
    fn subject_dagpipe_graph_json_files_match_compiler_output_with_zero_drift() {
        let registered_subjects: std::collections::BTreeSet<&str> = all_subject_chip_specs()
            .into_iter()
            .map(|(subject, _)| subject)
            .collect();
        let mapped_subjects: std::collections::BTreeSet<&str> = SUBJECT_DAGPIPE_GRAPHS
            .iter()
            .map(|(subject, _)| *subject)
            .collect();
        assert_eq!(
            mapped_subjects, registered_subjects,
            "SUBJECT_DAGPIPE_GRAPHS must cover every registered subject in all_subject_chip_specs()"
        );

        let graphs_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root")
            .join("docs/dagpipe/graphs");

        for (_subject_id, file_stem) in SUBJECT_DAGPIPE_GRAPHS {
            let graph_path = graphs_dir.join(format!("{file_stem}.graph.json"));
            let raw = std::fs::read_to_string(&graph_path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", graph_path.display()));
            let disk_value: Value = serde_json::from_str(&raw)
                .unwrap_or_else(|e| panic!("invalid JSON in {}: {e}", graph_path.display()));
            let compiler_value = generate_subject_dagpipe_graph_json(file_stem);
            assert_eq!(
                disk_value, compiler_value,
                "zero-drift mismatch between {} and compiler output",
                graph_path.display()
            );
            let mut expected_text = serde_json::to_string_pretty(&compiler_value).unwrap();
            expected_text.push('\n');
            assert_eq!(
                raw, expected_text,
                "formatting drift between {} and export_dagpipe_graphs output",
                graph_path.display()
            );

            let parsed: Graph = serde_json::from_value(disk_value)
                .unwrap_or_else(|e| panic!("{} does not match Graph schema: {e}", graph_path.display()));
            pipeline_runtime::graph_topology(&parsed).unwrap_or_else(|e| {
                panic!("{} failed SESE topology validation: {e}", graph_path.display())
            });

            // Cross-check binding and semantic node alignment.
            let binding_path = graphs_dir.join(format!("{file_stem}.graph.binding.json"));
            let binding: Value = serde_json::from_str(
                &std::fs::read_to_string(&binding_path)
                    .unwrap_or_else(|e| panic!("failed to read {}: {e}", binding_path.display())),
            )
            .unwrap();
            assert_eq!(binding["graph"], parsed.id);
            let semantic_path = graphs_dir.join(format!("{file_stem}.graph.semantic.json"));
            let semantic: Value = serde_json::from_str(
                &std::fs::read_to_string(&semantic_path)
                    .unwrap_or_else(|e| panic!("failed to read {}: {e}", semantic_path.display())),
            )
            .unwrap();
            assert_eq!(semantic["graph"], parsed.id);
            for node in &parsed.nodes {
                assert!(
                    binding["nodes"][&node.id]["ownerPath"].is_string(),
                    "{file_stem} node `{}` missing ownerPath in binding.json",
                    node.id
                );
                assert!(
                    semantic["labels"][&node.id].is_string(),
                    "{file_stem} node `{}` missing label in semantic.json",
                    node.id
                );
            }
        }
    }

    #[test]
    fn runtime_policy_override_dynamically_updates_sandbox_and_rejects_unsafe_rules() {
        let mut ov = RuntimePolicyTableOverride::default();
        assert!(!resolve_effective_role_sandbox_unrestricted(
            ConsoleAgentRole::Implicit,
            &ov
        ));
        ov.role_sandbox_unrestricted
            .insert("implicit".to_string(), true);
        validate_runtime_policy_override(&ov).expect("valid role override must pass");
        assert!(resolve_effective_role_sandbox_unrestricted(
            ConsoleAgentRole::Implicit,
            &ov
        ));
        let local = ov.project_overrides.entry("local".into()).or_default();
        local.role_sandbox_unrestricted.insert("implicit".into(), false);
        assert!(!resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit, Some("local"), &ov,
        ));
        assert!(resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit, Some("other"), &ov,
        ));

        // Unknown role must fail closed.
        let mut bad_role = RuntimePolicyTableOverride::default();
        bad_role
            .role_sandbox_unrestricted
            .insert("nonexistent_role".to_string(), true);
        assert!(validate_runtime_policy_override(&bad_role).is_err());

        // DestructiveCapability cannot be bypassed via runtime override.
        let bad_destructive = RuntimePolicyTableOverride {
            approval_route_overrides: vec![ApprovalRouteOverrideRule {
                role: ConsoleAgentRole::Implicit,
                trigger: ApprovalTrigger::DestructiveCapability,
                route: ApprovalRouteTarget::SelfDecideNoApproval,
                requires_human: false,
                rationale: "attempt bypass".to_string(),
            }],
            ..Default::default()
        };
        assert!(validate_runtime_policy_override(&bad_destructive).is_err());
    }

    #[test]
    fn worker_write_scope_override_cannot_extend_sandbox_globally_or_per_project() {
        let worker_profile = resolve_role_profile_id(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false,
            false,
        );
        let worker_key = profile_key(worker_profile);

        let mut global_override = RuntimePolicyTableOverride::default();
        global_override
            .role_write_scope_extends_sandbox
            .insert(worker_key.clone(), true);
        assert!(validate_runtime_policy_override(&global_override).is_err());
        assert!(!resolve_effective_write_scope_extends_sandbox_for_project(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false,
            Some("p1"),
            &global_override,
        ));

        let mut project_override = RuntimePolicyTableOverride::default();
        let mut project_policy = ProjectPolicyOverride::default();
        project_policy
            .role_write_scope_extends_sandbox
            .insert(worker_key, true);
        assert!(validate_project_policy_override("p1", &project_policy).is_err());
        project_override
            .project_overrides
            .insert("p1".into(), project_policy);
        assert!(!resolve_effective_write_scope_extends_sandbox_for_project(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false,
            Some("p1"),
            &project_override,
        ));
    }

    #[test]
    fn scope_bound_policy_mutation_authority_enforces_ceo_global_and_explicit_own_project() {
        // CEO has Global + any project authority
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Ceo,
            Some("global"),
            PolicyMutationScope::Global,
        )
        .is_ok());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Ceo,
            Some("global"),
            PolicyMutationScope::Project("mac-wechat-auto"),
        )
        .is_ok());

        // Project Explicit Agent can ONLY manage its own project
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Project("mac-wechat-auto"),
        )
        .is_ok());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Global,
        )
        .is_err());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Project("humanagent"),
        )
        .is_err());

        // Implicit / Patrol / Memory / Auditor cannot mutate policy tables
        for denied_role in [
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Patrol,
            ConsoleAgentRole::Memory,
            ConsoleAgentRole::Auditor,
        ] {
            assert!(authorize_policy_table_mutation(
                denied_role,
                Some("mac-wechat-auto"),
                PolicyMutationScope::Project("mac-wechat-auto"),
            )
            .is_err());
        }

        // Project override takes precedence over global override for that project only
        let mut ov = RuntimePolicyTableOverride::default();
        ov.role_sandbox_unrestricted
            .insert("implicit".to_string(), false);
        let mut proj_ov = ProjectPolicyOverride::default();
        proj_ov
            .role_sandbox_unrestricted
            .insert("implicit".to_string(), true);
        ov.project_overrides
            .insert("mac-wechat-auto".to_string(), proj_ov);
        assert!(resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit,
            Some("mac-wechat-auto"),
            &ov
        ));
        assert!(!resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit,
            Some("other-project"),
            &ov
        ));
    }
}
