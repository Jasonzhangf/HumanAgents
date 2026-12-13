//! Generic Zero-IO Executable SESE DAG Table Engine.
//!
//! Replaces hand-wired multi-step orchestration sequences with compile-time strongly typed
//! `const DagTable<Node, Branch>` tables. The exact same table drives:
//! 1. Static SESE topology validation (single entry, single exit, strictly acyclic, no orphans,
//!    every non-exit node reaches `exit`).
//! 2. Runtime execution wiring (`execute_dag_sync`), where exhaustive `match node` guarantees
//!    every declared node is bound to its unique behavior operator at compile time.
//! 3. Live JSON & Mermaid diagram export (`export_dag_json`, `export_dag_mermaid`), making
//!    diagram-to-code drift structurally impossible.

use serde_json::{json, Value};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagNodeMeta<N: Copy + Eq> {
    pub id: N,
    pub key: &'static str,
    pub label: &'static str,
}

impl<N: Copy + Eq> DagNodeMeta<N> {
    pub const fn new(id: N, key: &'static str, label: &'static str) -> Self {
        Self { id, key, label }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DagEdge<N: Copy + Eq, C: Copy + Eq> {
    pub from: N,
    pub when: C,
    pub to: N,
    pub label: &'static str,
}

impl<N: Copy + Eq, C: Copy + Eq> DagEdge<N, C> {
    pub const fn new(from: N, when: C, to: N, label: &'static str) -> Self {
        Self {
            from,
            when,
            to,
            label,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DagTable<N: Copy + Eq + 'static, C: Copy + Eq + 'static> {
    pub id: &'static str,
    pub title: &'static str,
    pub entry: N,
    pub exit: N,
    pub nodes: &'static [DagNodeMeta<N>],
    pub edges: &'static [DagEdge<N, C>],
}

fn node_index<N: Copy + Eq>(nodes: &[DagNodeMeta<N>], target: N) -> Option<usize> {
    crate::table_rows::position(nodes, |n| n.id == target)
}

/// Fail-closed lookup of the next DAG node for `(current, branch)`.
pub fn dag_next<N, C>(table: &DagTable<N, C>, current: N, cond: C) -> Result<N, String>
where
    N: Copy + Eq + std::fmt::Debug,
    C: Copy + Eq + std::fmt::Debug,
{
    appsdk_table_engine::find_rule(table.edges, |e| e.from == current && e.when == cond)?
        .map(|e| e.to)
        .ok_or_else(|| {
            format!(
                "dag `{}`: unregistered edge ({:?}, {:?})",
                table.id, current, cond
            )
        })
}

/// Validates SESE DAG invariants:
/// 1. Non-empty unique node table containing `entry` and `exit`.
/// 2. Every edge references registered nodes and `(from, when)` keys are unique.
/// 3. `exit` has no outgoing edges.
/// 4. Strictly acyclic (Kahn topological sort visits all nodes).
/// 5. Every node is reachable from `entry` (no orphans) and can reach `exit` (no dead ends).
pub fn validate_dag_table<N, C>(table: &DagTable<N, C>) -> Result<(), String>
where
    N: Copy + Eq + std::fmt::Debug,
    C: Copy + Eq + std::fmt::Debug,
{
    let n = table.nodes.len();
    if n == 0 {
        return Err(format!("dag `{}`: empty node table", table.id));
    }
    for i in 0..n {
        for j in (i + 1)..n {
            if table.nodes[i].id == table.nodes[j].id {
                return Err(format!(
                    "dag `{}`: duplicate node id {:?}",
                    table.id, table.nodes[i].id
                ));
            }
            if table.nodes[i].key == table.nodes[j].key {
                return Err(format!(
                    "dag `{}`: duplicate node key `{}`",
                    table.id, table.nodes[i].key
                ));
            }
        }
    }
    let entry_idx = node_index(table.nodes, table.entry)
        .ok_or_else(|| format!("dag `{}`: entry {:?} not in nodes", table.id, table.entry))?;
    let exit_idx = node_index(table.nodes, table.exit)
        .ok_or_else(|| format!("dag `{}`: exit {:?} not in nodes", table.id, table.exit))?;

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut rev_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_degree: Vec<usize> = vec![0; n];

    for (idx, edge) in table.edges.iter().enumerate() {
        let from_idx = node_index(table.nodes, edge.from).ok_or_else(|| {
            format!(
                "dag `{}` edge[{idx}]: unregistered from-node {:?}",
                table.id, edge.from
            )
        })?;
        let to_idx = node_index(table.nodes, edge.to).ok_or_else(|| {
            format!(
                "dag `{}` edge[{idx}]: unregistered to-node {:?}",
                table.id, edge.to
            )
        })?;
        if from_idx == exit_idx {
            return Err(format!(
                "dag `{}` edge[{idx}]: exit node {:?} must not have outgoing edges",
                table.id, table.exit
            ));
        }
        if table.edges[idx + 1..]
            .iter()
            .any(|other| other.from == edge.from && other.when == edge.when)
        {
            return Err(format!(
                "dag `{}` edge[{idx}]: duplicate (from={:?}, when={:?}) edge",
                table.id, edge.from, edge.when
            ));
        }
        adj[from_idx].push(to_idx);
        rev_adj[to_idx].push(from_idx);
        in_degree[to_idx] += 1;
    }

    // Kahn's algorithm to guarantee strictly acyclic topology.
    let mut queue = VecDeque::new();
    for (idx, &deg) in in_degree.iter().enumerate() {
        if deg == 0 {
            queue.push_back(idx);
        }
    }
    let mut visited_topo = 0usize;
    while let Some(u) = queue.pop_front() {
        visited_topo += 1;
        for &v in &adj[u] {
            in_degree[v] -= 1;
            if in_degree[v] == 0 {
                queue.push_back(v);
            }
        }
    }
    if visited_topo != n {
        return Err(format!(
            "dag `{}`: cycle detected (topological sort visited {visited_topo}/{n} nodes)",
            table.id
        ));
    }

    // Forward reachability from `entry`.
    let mut from_entry = vec![false; n];
    let mut q = VecDeque::new();
    from_entry[entry_idx] = true;
    q.push_back(entry_idx);
    while let Some(u) = q.pop_front() {
        for &v in &adj[u] {
            if !from_entry[v] {
                from_entry[v] = true;
                q.push_back(v);
            }
        }
    }
    for (idx, reachable) in from_entry.iter().enumerate() {
        if !reachable {
            return Err(format!(
                "dag `{}`: orphan node {:?} is unreachable from entry {:?}",
                table.id, table.nodes[idx].id, table.entry
            ));
        }
    }

    // Backward reachability to `exit`.
    let mut to_exit = vec![false; n];
    to_exit[exit_idx] = true;
    q.push_back(exit_idx);
    while let Some(u) = q.pop_front() {
        for &prev in &rev_adj[u] {
            if !to_exit[prev] {
                to_exit[prev] = true;
                q.push_back(prev);
            }
        }
    }
    for (idx, can_exit) in to_exit.iter().enumerate() {
        if !can_exit {
            return Err(format!(
                "dag `{}`: dead-end node {:?} cannot reach exit {:?}",
                table.id, table.nodes[idx].id, table.exit
            ));
        }
    }

    Ok(())
}

/// Executes a synchronous SESE DAG strictly by following `table.edges`.
///
/// - `run_node(node, ctx)` returns `Ok(Some(branch))` for every non-exit node and `Ok(None)` at
///   `table.exit`.
/// - Returns the exact ordered trace of executed nodes.
/// - Fails closed on any unregistered edge, missing branch on non-exit node, or step overflow.
pub fn execute_dag_sync<N, C, Ctx, E, F>(
    table: &DagTable<N, C>,
    ctx: &mut Ctx,
    mut run_node: F,
) -> Result<Vec<N>, E>
where
    N: Copy + Eq + std::fmt::Debug,
    C: Copy + Eq + std::fmt::Debug,
    F: FnMut(N, &mut Ctx) -> Result<Option<C>, E>,
    E: From<String>,
{
    let mut current = table.entry;
    let mut trace = Vec::with_capacity(table.nodes.len());
    let max_steps = table.nodes.len();

    for _ in 0..max_steps {
        trace.push(current);
        let branch = run_node(current, ctx)?;
        if current == table.exit {
            return Ok(trace);
        }
        let cond = branch.ok_or_else(|| {
            E::from(format!(
                "dag `{}`: non-exit node {:?} returned None branch",
                table.id, current
            ))
        })?;
        current = dag_next(table, current, cond).map_err(E::from)?;
    }

    Err(E::from(format!(
        "dag `{}`: step budget ({max_steps}) exceeded before reaching exit {:?}",
        table.id, table.exit
    )))
}

/// Generates a Mermaid `flowchart TD` directly from the executable DAG table.
pub fn export_dag_mermaid<N, C>(table: &DagTable<N, C>) -> String
where
    N: Copy + Eq,
    C: Copy + Eq,
{
    let mut out = String::from("flowchart TD\n");
    for node in table.nodes {
        let shape = if node.id == table.entry {
            format!("  {}(([\"{}\"]))\n", node.key, node.label)
        } else if node.id == table.exit {
            format!("  {}[[\"{}\"]]\n", node.key, node.label)
        } else {
            format!("  {}[\"{}\"]\n", node.key, node.label)
        };
        out.push_str(&shape);
    }
    for edge in table.edges {
        let from_key = table
            .nodes
            .iter()
            .find(|n| n.id == edge.from)
            .map(|n| n.key)
            .unwrap_or("unknown");
        let to_key = table
            .nodes
            .iter()
            .find(|n| n.id == edge.to)
            .map(|n| n.key)
            .unwrap_or("unknown");
        if edge.label.is_empty() {
            out.push_str(&format!("  {from_key} --> {to_key}\n"));
        } else {
            out.push_str(&format!("  {from_key} -->|\"{}\"| {to_key}\n", edge.label));
        }
    }
    out
}

/// Exports the executable DAG table as structured JSON + Mermaid for live API inspection.
pub fn export_dag_json<N, C>(table: &DagTable<N, C>) -> Value
where
    N: Copy + Eq,
    C: Copy + Eq,
{
    let entry_key = table
        .nodes
        .iter()
        .find(|n| n.id == table.entry)
        .map(|n| n.key)
        .unwrap_or("");
    let exit_key = table
        .nodes
        .iter()
        .find(|n| n.id == table.exit)
        .map(|n| n.key)
        .unwrap_or("");
    let nodes: Vec<Value> = table
        .nodes
        .iter()
        .map(|n| {
            json!({
                "key": n.key,
                "label": n.label,
                "isEntry": n.id == table.entry,
                "isExit": n.id == table.exit,
            })
        })
        .collect();
    let edges: Vec<Value> = table
        .edges
        .iter()
        .map(|e| {
            let from_key = table
                .nodes
                .iter()
                .find(|n| n.id == e.from)
                .map(|n| n.key)
                .unwrap_or("");
            let to_key = table
                .nodes
                .iter()
                .find(|n| n.id == e.to)
                .map(|n| n.key)
                .unwrap_or("");
            json!({
                "from": from_key,
                "to": to_key,
                "label": e.label,
            })
        })
        .collect();

    json!({
        "id": table.id,
        "title": table.title,
        "entry": entry_key,
        "exit": exit_key,
        "nodeCount": table.nodes.len(),
        "edgeCount": table.edges.len(),
        "nodes": nodes,
        "edges": edges,
        "mermaid": export_dag_mermaid(table),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum SampleNode {
        Start,
        Check,
        Work,
        End,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum SampleCond {
        Next,
        Allow,
        Deny,
    }

    const SAMPLE_DAG: DagTable<SampleNode, SampleCond> = DagTable {
        id: "sample_dag",
        title: "Sample SESE DAG",
        entry: SampleNode::Start,
        exit: SampleNode::End,
        nodes: &[
            DagNodeMeta::new(SampleNode::Start, "start", "开始"),
            DagNodeMeta::new(SampleNode::Check, "check", "校验"),
            DagNodeMeta::new(SampleNode::Work, "work", "执行"),
            DagNodeMeta::new(SampleNode::End, "end", "收敛结束"),
        ],
        edges: &[
            DagEdge::new(SampleNode::Start, SampleCond::Next, SampleNode::Check, "进入校验"),
            DagEdge::new(SampleNode::Check, SampleCond::Allow, SampleNode::Work, "放行"),
            DagEdge::new(SampleNode::Check, SampleCond::Deny, SampleNode::End, "拒绝"),
            DagEdge::new(SampleNode::Work, SampleCond::Next, SampleNode::End, "完成"),
        ],
    };

    #[test]
    fn valid_sese_dag_validates_executes_and_exports_mermaid() {
        validate_dag_table(&SAMPLE_DAG).expect("valid SESE DAG must pass");

        let mut allow = true;
        let trace = execute_dag_sync(&SAMPLE_DAG, &mut allow, |node, ok| {
            Ok::<_, String>(match node {
                SampleNode::Start => Some(SampleCond::Next),
                SampleNode::Check => Some(if *ok {
                    SampleCond::Allow
                } else {
                    SampleCond::Deny
                }),
                SampleNode::Work => Some(SampleCond::Next),
                SampleNode::End => None,
            })
        })
        .expect("allow path must succeed");
        assert_eq!(
            trace,
            vec![
                SampleNode::Start,
                SampleNode::Check,
                SampleNode::Work,
                SampleNode::End
            ]
        );

        let mut deny = false;
        let deny_trace = execute_dag_sync(&SAMPLE_DAG, &mut deny, |node, ok| {
            Ok::<_, String>(match node {
                SampleNode::Start => Some(SampleCond::Next),
                SampleNode::Check => Some(if *ok {
                    SampleCond::Allow
                } else {
                    SampleCond::Deny
                }),
                SampleNode::Work => Some(SampleCond::Next),
                SampleNode::End => None,
            })
        })
        .expect("deny path must succeed");
        assert_eq!(
            deny_trace,
            vec![SampleNode::Start, SampleNode::Check, SampleNode::End]
        );

        let mermaid = export_dag_mermaid(&SAMPLE_DAG);
        assert!(mermaid.contains("flowchart TD"));
        assert!(mermaid.contains("check -->|\"放行\"| work"));
    }

    #[test]
    fn cyclic_dag_is_rejected_fail_closed() {
        const CYCLIC: DagTable<SampleNode, SampleCond> = DagTable {
            id: "cyclic",
            title: "Cyclic",
            entry: SampleNode::Start,
            exit: SampleNode::End,
            nodes: &[
                DagNodeMeta::new(SampleNode::Start, "start", "开始"),
                DagNodeMeta::new(SampleNode::Check, "check", "校验"),
                DagNodeMeta::new(SampleNode::End, "end", "结束"),
            ],
            edges: &[
                DagEdge::new(SampleNode::Start, SampleCond::Next, SampleNode::Check, ""),
                DagEdge::new(SampleNode::Check, SampleCond::Allow, SampleNode::Start, "loop"),
                DagEdge::new(SampleNode::Check, SampleCond::Deny, SampleNode::End, ""),
            ],
        };
        let err = validate_dag_table(&CYCLIC).expect_err("cycle must be rejected");
        assert!(err.contains("cycle detected"), "unexpected err: {err}");
    }
}
