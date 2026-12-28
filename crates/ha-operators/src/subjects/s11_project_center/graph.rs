use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use std::sync::Arc;
// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};


// ---------------------------------------------------------------------------
// 5. Circuit 3 (`S11ExecutionGraph`):
//    SynthesizeDecompositionAndDepEdges -> ComputeCriticalPathAndAuditOverlay
// ---------------------------------------------------------------------------

/// Compact hot input port (`2` bytes `<= 64` bytes) for `S11ExecutionGraph`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProjectExecutionGraphRequest {
    pub include_full_graph: bool,
    pub boot_check: bool,
}

#[derive(Debug, Clone)]
pub struct RawExecutionGraphEdge {
    pub from: String,
    pub to: String,
    pub is_dependency: bool,
    pub satisfied: bool,
    pub waiting_reason: Option<String>,
    pub dead_target: bool,
}

#[derive(Debug, Clone)]
pub struct SynthesizedExecutionTopology {
    boot_graph: Option<Value>,
    graph_ready: bool,
    raw_edges: Vec<RawExecutionGraphEdge>,
    downstream_count_by_id: HashMap<String, usize>,
    incoming_dep_dead_by_id: HashMap<String, bool>,
    semantic_title_by_id: HashMap<String, String>,
    record_badges_by_id: HashMap<String, Vec<String>>,
    semantic_summary_by_id: HashMap<String, String>,
    semantic_role_by_id: HashMap<String, &'static str>,
    tree_root_by_id: HashMap<String, String>,
    tree_depth_by_id: HashMap<String, usize>,
    tree_indices_by_root: HashMap<String, Vec<usize>>,
    ordered_tree_ids: Vec<String>,
}

impl SynthesizedExecutionTopology {
    fn boot(boot_graph: Option<Value>) -> Self {
        Self {
            boot_graph,
            graph_ready: false,
            raw_edges: Vec::new(),
            downstream_count_by_id: HashMap::new(),
            incoming_dep_dead_by_id: HashMap::new(),
            semantic_title_by_id: HashMap::new(),
            record_badges_by_id: HashMap::new(),
            semantic_summary_by_id: HashMap::new(),
            semantic_role_by_id: HashMap::new(),
            tree_root_by_id: HashMap::new(),
            tree_depth_by_id: HashMap::new(),
            tree_indices_by_root: HashMap::new(),
            ordered_tree_ids: Vec::new(),
        }
    }

    fn skipped() -> Self {
        Self::boot(None)
    }
}

#[derive(Debug, Clone)]
pub struct AdmittedProjectExecutionGraph {
    pub boot_graph: Option<Value>,
    pub graph: Option<Value>,
}

fn synthesize_boot_check(
    ctx: &ProjectCenterReadContext,
    topo: &IndexedProjectTopology,
) -> Result<SynthesizedExecutionTopology, String> {
    mux::mux2_lazy(
        topo.active_root_indices.is_empty(),
        (),
        |_| Ok(SynthesizedExecutionTopology::boot(None)),
        |_| {
            let graphs: Vec<Value> = topo
                .active_root_indices
                .iter()
                .map(|&ridx| {
                    let root = &ctx.tasks[ridx];
                    let nodes: Vec<Value> = collect_subtree_ids_from_map(
                        &root.snapshot.task_id,
                        &topo.index_by_id,
                        &topo.children_by_parent,
                    )
                    .into_iter()
                    .filter(|id| {
                        topo.index_by_id
                            .get(id)
                            .is_some_and(|&nidx| is_unfinished_task(&ctx.tasks[nidx].snapshot))
                    })
                    .map(|id| {
                        let nidx = topo.index_by_id[&id];
                        let pt = &ctx.tasks[nidx];
                        let s = &pt.snapshot;
                        let cf = &topo.computed[&id];
                        let waits: BTreeMap<&str, Vec<&str>> = s
                            .depends_on
                            .iter()
                            .filter_map(|dep| {
                                let (satisfied, reason) =
                                    topo.dep_edges_meta.get(&(dep.clone(), id.clone()))?;
                                logic::not(*satisfied)
                                    .then(|| (reason.as_deref().unwrap_or_default(), dep.as_str()))
                            })
                            .fold(BTreeMap::new(), |mut acc, (reason, dep)| {
                                acc.entry(reason).or_default().push(dep);
                                acc
                            });
                        let dependencies: Vec<Value> = waits
                            .into_iter()
                            .map(|(reason, ids)| {
                                json!({
                                    "reason": reason,
                                    "count": ids.len(),
                                    "examples": ids.iter().take(4).collect::<Vec<_>>(),
                                })
                            })
                            .collect();
                        let approval = s.pending_approval.as_ref().map(|a| {
                            json!({
                                "approver": a.current_approver,
                                "requiresHuman": a.requires_human,
                                "live": pt.approver_live,
                                "paused": pt.approver_paused,
                            })
                        });
                        let parent_status = s
                            .parent_task_id
                            .as_deref()
                            .and_then(|p| topo.index_by_id.get(p))
                            .map(|&pidx| ctx.tasks[pidx].snapshot.status);
                        json!({
                            "taskId": id,
                            "title": s.title.chars().take(72).collect::<String>(),
                            "parentTaskId": s.parent_task_id,
                            "parentStatus": parent_status,
                            "owner": s.current_owner,
                            "role": shared_task_card_summary(s).role_label,
                            "status": s.status,
                            "stage": s.stage,
                            "active": pt.runtime_status == AgentRuntimeStatus::Busy,
                            "paused": pt.inference_paused,
                            "businessStatus": cf.business_status,
                            "runtimeStatus": cf.runtime_status,
                            "dependencyCount": s.depends_on.len(),
                            "unmetDependencies": dependencies,
                            "waitingOnTimer": pt.waiting_on_timer,
                            "waitingOnManagedExec": pt.waiting_on_managed_exec,
                            "runningManagedExecCount": pt.running_managed_exec_count,
                            "pendingAsk": s.pending_ask.is_some(),
                            "approval": approval,
                            "deadProducer": cf.dead_producer,
                            "recoveryOwner": cf.recovery_owner,
                            "resumeCheckpointId": s.resume_checkpoint_id,
                        })
                    })
                    .collect();
                    let leader = topo
                        .leader_by_root
                        .get(&root.snapshot.task_id)
                        .map(|(l, _)| l.clone())
                        .unwrap_or_else(|| ctx.default_explicit.clone());
                    json!({
                        "rootTaskId": root.snapshot.task_id,
                        "rootStatus": root.snapshot.status,
                        "leader": leader,
                        "nodes": nodes,
                    })
                })
                .collect();
            Ok(SynthesizedExecutionTopology::boot(Some(json!({
                "projectId": ctx.project_id,
                "projectName": ctx.project_name,
                "graphs": graphs,
            }))))
        },
    )
}

fn synthesize_full_graph(
    ctx: &ProjectCenterReadContext,
    topo: &IndexedProjectTopology,
) -> Result<SynthesizedExecutionTopology, String> {
    let resolve_tree_root_and_depth = |task_id: &str| -> (String, usize) {
        let mut cur = task_id;
        let mut depth = 0usize;
        let mut seen: HashSet<&str> = HashSet::new();
        while seen.insert(cur) {
            let Some(&idx) = topo.index_by_id.get(cur) else {
                break;
            };
            let Some(parent_id) = ctx.tasks[idx]
                .snapshot
                .parent_task_id
                .as_deref()
                .map(str::trim)
                .filter(|p| {
                    !p.is_empty() && topo.index_by_id.contains_key(*p) && !seen.contains(*p)
                })
            else {
                break;
            };
            cur = parent_id;
            depth += 1;
        }
        (cur.to_string(), depth)
    };

    let mut raw_edges: Vec<RawExecutionGraphEdge> = Vec::new();
    let mut downstream_count_by_id: HashMap<String, usize> = HashMap::new();
    let mut incoming_dep_dead_by_id: HashMap<String, bool> = HashMap::new();

    for &idx in &topo.scoped_indices {
        let pt = &ctx.tasks[idx];
        let s = &pt.snapshot;
        let target_dead = topo.computed[&s.task_id].dead_producer;
        let parent_in_scope = s
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty() && topo.scoped_ids.contains(*p));
        parent_in_scope.into_iter().for_each(|parent_id| {
            raw_edges.push(RawExecutionGraphEdge {
                from: parent_id.to_string(),
                to: s.task_id.clone(),
                is_dependency: false,
                satisfied: s.status == TaskStatus::Succeeded,
                waiting_reason: None,
                dead_target: false,
            });
        });
        for dep_id in &s.depends_on {
            let (sat, reason) = topo
                .dep_edges_meta
                .get(&(dep_id.clone(), s.task_id.clone()))
                .cloned()
                .unwrap_or((false, None));
            *downstream_count_by_id.entry(dep_id.clone()).or_insert(0) += 1;
            let dep_req = s
                .dependency_requirements
                .get(dep_id)
                .copied()
                .unwrap_or_default();
            let dep_is_dead = !sat
                && target_dead
                && evaluate_dependency_wait_edge_in_scope(
                    ctx.snaps_by_id.get(dep_id).map(|v| v.as_ref()),
                    dep_req,
                    &ctx.snaps_by_id,
                )
                .map(|p| p.requires_explicit_failure_recovery)
                .unwrap_or(true);
            *incoming_dep_dead_by_id.entry(s.task_id.clone()).or_insert(false) |= dep_is_dead;
            raw_edges.push(RawExecutionGraphEdge {
                from: dep_id.clone(),
                to: s.task_id.clone(),
                is_dependency: true,
                satisfied: sat,
                waiting_reason: reason,
                dead_target: dep_is_dead,
            });
        }
    }

    let mut semantic_title_by_id: HashMap<String, String> = HashMap::new();
    let mut record_badges_by_id: HashMap<String, Vec<String>> = HashMap::new();
    let mut semantic_summary_by_id: HashMap<String, String> = HashMap::new();
    let mut semantic_role_by_id: HashMap<String, &'static str> = HashMap::new();
    let mut tree_root_by_id: HashMap<String, String> = HashMap::new();
    let mut tree_depth_by_id: HashMap<String, usize> = HashMap::new();
    let mut tree_indices_by_root: HashMap<String, Vec<usize>> = HashMap::new();

    for &idx in &topo.scoped_indices {
        let pt = &ctx.tasks[idx];
        let s = &pt.snapshot;
        let cf = &topo.computed[&s.task_id];
        let (tree_root, depth) = resolve_tree_root_and_depth(&s.task_id);
        let ckpt_summary = s.checkpoint.as_ref().map(|c| c.summary.as_str());
        let sem_ctx = crate::subjects::s11_graph_semantic_plan::GraphSemanticAbstractionContext {
            raw_title: &s.title,
            bug_ids: &s.bug_ids,
            waiting_reason: cf.waiting_reason.as_deref(),
            checkpoint_summary: ckpt_summary,
            directive: &s.directive,
            policy: &crate::subjects::s11_graph_semantic_plan::DEFAULT_GRAPH_SEMANTIC_POLICY_TABLE,
        };
        let crate::subjects::s11_graph_semantic_plan::GraphSemanticAbstractionOutput {
            semantic_title: sem_title,
            record_badges: badges,
            semantic_summary: sem_summary,
        } = crate::subjects::s11_graph_semantic_plan::s11_graph_semantic_abstraction_plan()
            .run(&sem_ctx, crate::subjects::s11_graph_semantic_plan::GraphSemanticAbstractionRequest {
                delivery_outcome: s.delivery_outcome,
            })
            .expect("S11GraphSemanticAbstractionPlan is infallible");
        let sem_role = resolve_graph_semantic_role(shared_task_card_summary(s).role_label).unwrap_or("任务执行");

        semantic_title_by_id.insert(s.task_id.clone(), sem_title);
        record_badges_by_id.insert(s.task_id.clone(), badges);
        semantic_summary_by_id.insert(s.task_id.clone(), sem_summary);
        semantic_role_by_id.insert(s.task_id.clone(), sem_role);
        tree_root_by_id.insert(s.task_id.clone(), tree_root.clone());
        tree_depth_by_id.insert(s.task_id.clone(), depth);
        tree_indices_by_root.entry(tree_root).or_default().push(idx);
    }

    let mut seen_trees: HashSet<String> = HashSet::new();
    let mut ordered_tree_ids: Vec<String> = topo
        .root_indices
        .iter()
        .filter_map(|&ridx| {
            let rid = &ctx.tasks[ridx].snapshot.task_id;
            logic::and(
                tree_indices_by_root.contains_key(rid),
                seen_trees.insert(rid.clone()),
            )
            .then(|| rid.clone())
        })
        .collect();
    let mut extra_tree_keys: Vec<String> = tree_indices_by_root
        .keys()
        .filter(|k| !seen_trees.contains(*k))
        .cloned()
        .collect();
    extra_tree_keys.sort();
    extra_tree_keys
        .into_iter()
        .filter(|tid| seen_trees.insert(tid.clone()))
        .for_each(|tid| ordered_tree_ids.push(tid));

    Ok(SynthesizedExecutionTopology {
        boot_graph: None,
        graph_ready: true,
        raw_edges,
        downstream_count_by_id,
        incoming_dep_dead_by_id,
        semantic_title_by_id,
        record_badges_by_id,
        semantic_summary_by_id,
        semantic_role_by_id,
        tree_root_by_id,
        tree_depth_by_id,
        tree_indices_by_root,
        ordered_tree_ids,
    })
}

fn synthesize_decomposition_and_dep_edges(
    ctx: &ProjectCenterReadContext,
    req: ProjectExecutionGraphRequest,
) -> Result<SynthesizedExecutionTopology, String> {
    let topo = ctx.indexed_topology();
    mux::mux2_lazy(
        req.boot_check,
        (),
        |_| synthesize_boot_check(ctx, topo),
        |_| {
            mux::mux2_lazy(
                req.include_full_graph,
                (),
                |_| synthesize_full_graph(ctx, topo),
                |_| Ok(SynthesizedExecutionTopology::skipped()),
            )
        },
    )
}

fn compute_critical_path_and_audit_overlay(
    ctx: &ProjectCenterReadContext,
    synth: SynthesizedExecutionTopology,
) -> Result<AdmittedProjectExecutionGraph, String> {
    let SynthesizedExecutionTopology {
        boot_graph,
        graph_ready,
        raw_edges,
        downstream_count_by_id,
        incoming_dep_dead_by_id,
        semantic_title_by_id,
        record_badges_by_id,
        semantic_summary_by_id,
        semantic_role_by_id,
        tree_root_by_id,
        tree_depth_by_id,
        tree_indices_by_root,
        ordered_tree_ids,
    } = synth;

    mux::mux2_lazy(
        graph_ready,
        (),
        |_| compute_ready_graph(
            ctx,
            raw_edges,
            downstream_count_by_id,
            incoming_dep_dead_by_id,
            semantic_title_by_id,
            record_badges_by_id,
            semantic_summary_by_id,
            semantic_role_by_id,
            tree_root_by_id,
            tree_depth_by_id,
            tree_indices_by_root,
            ordered_tree_ids,
        ),
        |_| Ok(AdmittedProjectExecutionGraph {
            boot_graph,
            graph: None,
        }),
    )
}

fn compute_ready_graph(
    ctx: &ProjectCenterReadContext,
    raw_edges: Vec<RawExecutionGraphEdge>,
    downstream_count_by_id: HashMap<String, usize>,
    incoming_dep_dead_by_id: HashMap<String, bool>,
    semantic_title_by_id: HashMap<String, String>,
    record_badges_by_id: HashMap<String, Vec<String>>,
    semantic_summary_by_id: HashMap<String, String>,
    semantic_role_by_id: HashMap<String, &'static str>,
    tree_root_by_id: HashMap<String, String>,
    tree_depth_by_id: HashMap<String, usize>,
    tree_indices_by_root: HashMap<String, Vec<usize>>,
    ordered_tree_ids: Vec<String>,
) -> Result<AdmittedProjectExecutionGraph, String> {
    let topo = ctx.indexed_topology();

    let mut critical_nodes_set: HashSet<String> = HashSet::new();
    let mut critical_edges_set: HashSet<String> = HashSet::new();
    let mut bottleneck_nodes_set: HashSet<String> = HashSet::new();
    let mut tree_summaries: Vec<Value> = Vec::with_capacity(ordered_tree_ids.len());

    let mut total_done_nodes = 0usize;
    let mut total_waiting_nodes = 0usize;
    let mut total_dead_nodes = 0usize;
    let mut total_review_nodes = 0usize;
    let mut total_active_nodes = 0usize;
    let mut all_trees_succeeded = !ordered_tree_ids.is_empty();
    let mut active_trees_count = 0usize;
    let mut primary_bottleneck: Option<(u32, String, String, String)> = None;

    for tree_id in &ordered_tree_ids {
        let tree_idxs = &tree_indices_by_root[tree_id];
        let tree_member_set: HashSet<&str> = tree_idxs
            .iter()
            .map(|&i| ctx.tasks[i].snapshot.task_id.as_str())
            .collect();

        let mut crit_nodes: Vec<GraphCriticalNodeInput> = Vec::with_capacity(tree_idxs.len());
        let mut done_nodes = 0usize;
        let mut waiting_nodes = 0usize;
        let mut dead_nodes = 0usize;
        let mut review_nodes = 0usize;
        let mut active_nodes = 0usize;
        let mut tree_all_succeeded = true;

        for &idx in tree_idxs {
            let s = &ctx.tasks[idx].snapshot;
            let cf = &topo.computed[&s.task_id];
            let weight =
                evaluate_graph_critical_node_weight(cf.dead_producer, cf.business_status)
                    .unwrap_or(10);
            let finished = s.stage == Some(TaskStage::Closed)
                || shared_task_lifecycle_flags(s.status).is_terminal;
            crit_nodes.push(GraphCriticalNodeInput {
                task_id: s.task_id.clone(),
                weight,
                finished,
            });
            dead_nodes += usize::from(cf.dead_producer);
            waiting_nodes += usize::from(cmp::eq(
                cf.business_status,
                MemberBusinessStatus::WaitingDependency,
            ));
            review_nodes += usize::from(cmp::eq(
                cf.business_status,
                MemberBusinessStatus::PendingReview,
            ));
            active_nodes += usize::from(is_unfinished_task(s));
            done_nodes += usize::from(cmp::eq(
                cf.business_status,
                MemberBusinessStatus::Completed,
            ));
            tree_all_succeeded &= cmp::eq(s.status, TaskStatus::Succeeded);
        }

        let crit_edges: Vec<GraphCriticalEdgeInput> = raw_edges
            .iter()
            .filter(|e| {
                tree_member_set.contains(e.from.as_str())
                    && tree_member_set.contains(e.to.as_str())
            })
            .map(|e| GraphCriticalEdgeInput {
                from: e.from.clone(),
                to: e.to.clone(),
                is_dependency: e.is_dependency,
            })
            .collect();

        let cp = compute_graph_critical_path(&crit_nodes, &crit_edges);
        for nid in &cp.node_ids {
            critical_nodes_set.insert(nid.clone());
        }
        for ek in &cp.edge_keys {
            critical_edges_set.insert(ek.clone());
        }
        let bottleneck_update = cp.bottleneck_task_id.as_ref().map(|bn_id| {
            bottleneck_nodes_set.insert(bn_id.clone());
            let bn_weight = topo
                .computed
                .get(bn_id)
                .and_then(|cf| {
                    evaluate_graph_critical_node_weight(cf.dead_producer, cf.business_status).ok()
                })
                .unwrap_or(1);
            let bn_title = semantic_title_by_id
                .get(bn_id)
                .cloned()
                .unwrap_or_else(|| bn_id.clone());
            (bn_weight, bn_id.clone(), bn_title)
        });
        let bn_should_replace = bottleneck_update
            .as_ref()
            .is_some_and(|(bn_weight, _, _)| {
                primary_bottleneck
                    .as_ref()
                    .is_none_or(|(best_w, _, _, _)| *bn_weight > *best_w)
            });
        let bn_candidate = bottleneck_update.map(|(w, id, title)| (w, id, title, tree_id.clone()));
        let prev_bottleneck = primary_bottleneck.take();
        primary_bottleneck = mux::mux2_owned(bn_should_replace, bn_candidate, prev_bottleneck);

        let global_dec = evaluate_graph_tree_global_status(GraphTreeGlobalStatusFacts {
            has_dead_nodes: dead_nodes > 0,
            has_waiting_nodes: waiting_nodes > 0,
            has_review_nodes: review_nodes > 0,
            has_active_nodes: active_nodes > 0,
            all_succeeded: tree_all_succeeded,
        })?;

        total_done_nodes += done_nodes;
        total_waiting_nodes += waiting_nodes;
        total_dead_nodes += dead_nodes;
        total_review_nodes += review_nodes;
        total_active_nodes += active_nodes;
        all_trees_succeeded &= tree_all_succeeded;

        let (tree_leader, tree_is_active) = topo
            .leader_by_root
            .get(tree_id)
            .cloned()
            .unwrap_or_else(|| (ctx.default_implicit.clone(), active_nodes > 0));
        active_trees_count += usize::from(tree_is_active);
        let raw_root_title = topo
            .index_by_id
            .get(tree_id)
            .map(|&i| ctx.tasks[i].snapshot.title.clone())
            .unwrap_or_else(|| tree_id.clone());
        let sem_root_title = semantic_title_by_id
            .get(tree_id)
            .cloned()
            .unwrap_or_else(|| raw_root_title.clone());
        let root_badges = record_badges_by_id.get(tree_id).cloned().unwrap_or_default();
        let node_ids_list: Vec<String> = tree_idxs
            .iter()
            .map(|&i| ctx.tasks[i].snapshot.task_id.clone())
            .collect();
        let bottleneck_title = cp
            .bottleneck_task_id
            .as_ref()
            .and_then(|id| semantic_title_by_id.get(id).cloned());

        tree_summaries.push(json!({
            "rootTaskId": tree_id,
            "title": raw_root_title,
            "semanticTitle": sem_root_title,
            "recordBadges": root_badges,
            "leader": tree_leader,
            "isActive": tree_is_active,
            "globalStatus": global_dec.status.as_str(),
            "globalStatusLabel": global_dec.label,
            "globalStatusBadgeCls": global_dec.badge_cls,
            "doneNodes": done_nodes,
            "totalNodes": tree_idxs.len(),
            "waitingNodes": waiting_nodes,
            "deadNodes": dead_nodes,
            "criticalPathNodeIds": cp.node_ids,
            "criticalPathEdgeKeys": cp.edge_keys,
            "bottleneckTaskId": cp.bottleneck_task_id,
            "bottleneckTitle": bottleneck_title,
            "nodeIds": node_ids_list,
        }));
    }

    let graph_edges: Vec<Value> = raw_edges
        .iter()
        .map(|e| {
            let edge_key = format!("{}->{}", e.from, e.to);
            let on_cp = critical_edges_set.contains(&edge_key);
            let visual_kind = evaluate_graph_edge_visual_kind(GraphEdgeVisualFacts {
                is_dependency: e.is_dependency,
                on_critical_path: on_cp,
                dead_producer: e.dead_target,
                satisfied: e.satisfied,
            })
            .unwrap_or_else(|_| {
                mux::mux2_owned(e.is_dependency, "dependency_waiting", "decomposition")
            });
            json!({
                "from": e.from,
                "to": e.to,
                "kind": mux::mux2_owned(e.is_dependency, "dependency", "decomposition"),
                "satisfied": e.satisfied,
                "waitingReason": e.waiting_reason,
                "onCriticalPath": on_cp,
                "visualKind": visual_kind,
            })
        })
        .collect();

    let dead_node_ids_in_scope: Vec<String> = topo
        .scoped_indices
        .iter()
        .filter(|&&i| topo.computed[&ctx.tasks[i].snapshot.task_id].dead_producer)
        .map(|&i| ctx.tasks[i].snapshot.task_id.clone())
        .collect();

    let audit_tasks_map: HashMap<String, Arc<TaskSnapshot>> = ctx
        .tasks
        .iter()
        .map(|pt| (pt.snapshot.task_id.clone(), Arc::new(pt.snapshot.clone())))
        .collect();
    let audit_view = s11_dead_upstream_audit_projection()
        .run(
            &DeadUpstreamAuditProjectionContext {
                tasks: &audit_tasks_map,
                active_ids: &ctx.active_set,
            },
            DeadUpstreamAuditProjectionRequest {
                project_id: ctx.project_id.clone(),
                dead_node_ids: dead_node_ids_in_scope,
            },
        )
        .ok();
    let project_audit_projection: Option<Value> = audit_view
        .as_ref()
        .and_then(|v| v.project_audit.as_ref())
        .map(|p| json!(p));

    // Index incoming/outgoing edges once in $O(E)$ instead of $O(V \cdot E)$ repeated scans.
    let mut in_edges_by_id: HashMap<&str, Vec<&RawExecutionGraphEdge>> = HashMap::new();
    let mut out_edges_by_id: HashMap<&str, Vec<&RawExecutionGraphEdge>> = HashMap::new();
    for edge in &raw_edges {
        in_edges_by_id.entry(edge.to.as_str()).or_default().push(edge);
        out_edges_by_id.entry(edge.from.as_str()).or_default().push(edge);
    }

    let mut graph_nodes: Vec<Value> = Vec::with_capacity(topo.scoped_indices.len());
    for &idx in &topo.scoped_indices {
        let pt = &ctx.tasks[idx];
        let s = &pt.snapshot;
        let tid = s.task_id.as_str();
        let cf = &topo.computed[tid];
        let owner = s
            .current_owner
            .as_deref()
            .or(s.agent_key.as_deref())
            .unwrap_or(&ctx.default_implicit);
        let in_edges = in_edges_by_id.get(tid).map(Vec::as_slice).unwrap_or(&[]);
        let out_edges = out_edges_by_id.get(tid).map(Vec::as_slice).unwrap_or(&[]);
        let on_cp = critical_nodes_set.contains(tid);
        let critical_role = mux::mux2_owned(
            bottleneck_nodes_set.contains(tid),
            "bottleneck",
            mux::mux2_owned(on_cp, "path", "none"),
        );

        let in_socket = evaluate_graph_socket_state(GraphSocketStateFacts {
            has_links: !in_edges.is_empty(),
            on_critical_path: on_cp
                && in_edges
                    .iter()
                    .any(|e| critical_edges_set.contains(&format!("{}->{}", e.from, e.to))),
            has_dead_link: in_edges.iter().any(|e| e.dead_target),
            has_waiting_link: in_edges
                .iter()
                .any(|e| e.is_dependency && !e.satisfied && !e.dead_target),
            has_dependency_link: in_edges.iter().any(|e| e.is_dependency),
        })
        .map(|st| st.as_str())
        .unwrap_or("none");

        let out_socket = evaluate_graph_socket_state(GraphSocketStateFacts {
            has_links: !out_edges.is_empty(),
            on_critical_path: on_cp
                && out_edges
                    .iter()
                    .any(|e| critical_edges_set.contains(&format!("{}->{}", e.from, e.to))),
            has_dead_link: out_edges.iter().any(|e| e.dead_target),
            has_waiting_link: out_edges
                .iter()
                .any(|e| e.is_dependency && !e.satisfied && !e.dead_target),
            has_dependency_link: out_edges.iter().any(|e| e.is_dependency),
        })
        .map(|st| st.as_str())
        .unwrap_or("none");

        let upstream_total = s.depends_on.len();
        let mut upstream_satisfied = 0usize;
        let mut waiting_on_titles: Vec<String> = Vec::new();
        for dep_id in &s.depends_on {
            let sat = topo
                .dep_edges_meta
                .get(&(dep_id.clone(), s.task_id.clone()))
                .is_some_and(|(ok, _)| *ok);
            upstream_satisfied += usize::from(sat);
            waiting_on_titles.extend(logic::not(sat).then(|| {
                semantic_title_by_id
                    .get(dep_id)
                    .cloned()
                    .or_else(|| ctx.snaps_by_id.get(dep_id).map(|ds| ds.title.clone()))
                    .unwrap_or_else(|| dep_id.clone())
            }));
        }
        let has_dead_upstream =
            cf.dead_producer || incoming_dep_dead_by_id.get(tid).copied().unwrap_or(false);
        let local_dep = evaluate_graph_local_dep_status(GraphLocalDepStatusFacts {
            has_upstream: upstream_total > 0,
            has_dead_upstream,
            all_satisfied: upstream_total > 0 && upstream_satisfied == upstream_total,
        })?;

        let parent_in_scope = s
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty() && topo.scoped_ids.contains(*p));

        graph_nodes.push(json!({
            "taskId": s.task_id,
            "title": s.title,
            "semanticTitle": semantic_title_by_id.get(tid).cloned().unwrap_or_else(|| s.title.clone()),
            "semanticRoleLabel": semantic_role_by_id.get(tid).copied().unwrap_or("任务执行"),
            "semanticSummary": semantic_summary_by_id.get(tid).cloned().unwrap_or_default(),
            "recordBadges": record_badges_by_id.get(tid).cloned().unwrap_or_default(),
            "treeRootId": tree_root_by_id.get(tid).cloned().unwrap_or_else(|| s.task_id.clone()),
            "treeDepth": tree_depth_by_id.get(tid).copied().unwrap_or(0),
            "parentTaskId": parent_in_scope,
            "owner": owner,
            "role": shared_task_card_summary(s).role_label,
            "status": s.status,
            "businessStatus": cf.business_status,
            "runtimeStatus": cf.runtime_status,
            "waitingReason": cf.waiting_reason,
            "deadProducer": cf.dead_producer,
            "recoveryOwner": cf.recovery_owner,
            "deadUpstreamAudit": audit_view.as_ref().and_then(|v| v.node_audits.get(tid)).map(|p| json!(p)),
            "deliveryOutcome": s.delivery_outcome,
            "reportPath": cf.report_path,
            "localDepStatus": local_dep.status.as_str(),
            "localDepLabel": local_dep.label,
            "localDepBadgeCls": local_dep.badge_cls,
            "upstreamTotal": upstream_total,
            "upstreamSatisfied": upstream_satisfied,
            "waitingOnTitles": waiting_on_titles,
            "downstreamCount": downstream_count_by_id.get(tid).copied().unwrap_or(0),
            "onCriticalPath": on_cp,
            "criticalRole": critical_role,
            "inSocket": in_socket,
            "outSocket": out_socket,
        }));
    }

    let project_global_dec = evaluate_graph_tree_global_status(GraphTreeGlobalStatusFacts {
        has_dead_nodes: total_dead_nodes > 0,
        has_waiting_nodes: total_waiting_nodes > 0,
        has_review_nodes: total_review_nodes > 0,
        has_active_nodes: total_active_nodes > 0,
        all_succeeded: all_trees_succeeded,
    })?;

    let global_summary = json!({
        "globalStatus": project_global_dec.status.as_str(),
        "globalStatusLabel": project_global_dec.label,
        "globalStatusBadgeCls": project_global_dec.badge_cls,
        "activeTrees": active_trees_count,
        "totalTrees": tree_summaries.len(),
        "doneNodes": total_done_nodes,
        "totalNodes": topo.scoped_indices.len(),
        "waitingNodes": total_waiting_nodes,
        "deadNodes": total_dead_nodes,
        "bottleneckTaskId": primary_bottleneck.as_ref().map(|(_, id, _, _)| id.clone()),
        "bottleneckTitle": primary_bottleneck.as_ref().map(|(_, _, t, _)| t.clone()),
        "bottleneckTreeRootId": primary_bottleneck.as_ref().map(|(_, _, _, r)| r.clone()),
    });

    Ok(AdmittedProjectExecutionGraph {
        boot_graph: None,
        graph: Some(json!({
            "nodes": graph_nodes,
            "edges": graph_edges,
            "leaders": topo.leaders_json,
            "trees": tree_summaries,
            "globalSummary": global_summary,
            "deadUpstreamAudit": project_audit_projection,
        })),
    })
}

pub const CHIP_CHAIN_S11_EXECUTION_GRAPH: ChipChainSpec<2> = ChipChainSpec::new(
    "S11ExecutionGraph",
    "project_execution_graph_request",
    "admitted_project_execution_graph",
    [
        ChipStepSpec::new("SynthesizeDecompositionAndDepEdges", "project_execution_graph_request", "synthesized_execution_topology", Effect::Pure),
        ChipStepSpec::new("ComputeCriticalPathAndAuditOverlay", "synthesized_execution_topology", "admitted_project_execution_graph", Effect::Pure),
    ],
);

/// Compile-time wired S11 Project Center execution DAG, critical-path & dead-upstream audit chip (`S11ExecutionGraph`).

pub fn s11_execution_graph() -> impl CompositeChip<ProjectCenterReadContext, ProjectExecutionGraphRequest, AdmittedProjectExecutionGraph, > {
    Chain2::new(
        &CHIP_CHAIN_S11_EXECUTION_GRAPH,
        synthesize_decomposition_and_dep_edges,
        compute_critical_path_and_audit_overlay,
    )
}
