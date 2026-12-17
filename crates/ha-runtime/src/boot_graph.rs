//! One read-only Explicit check per recovered project, outside normal chat intake.
use crate::KernelRuntime;
use ha_operators::context_op::budget::{Action, Budget, Stage};
use ha_operators::context_op::layers::{Layer, Layers, INTAKE_LAYERS};
use ha_types::{ModelMessage, ModelRequest};
use serde_json::Value;
use std::sync::Arc;

impl KernelRuntime {
    /// Called after ordinary recovery or the one accepted restart-storm decision.
    pub async fn check_boot_projects(self: Arc<Self>) {
        if self.config.provider_mode == "fake" {
            return;
        }
        let scanner = Arc::clone(&self);
        let mut projects =
            match tokio::task::spawn_blocking(move || scanner.boot_graph_inputs()).await {
                Ok(inputs) => inputs.into_iter(),
                Err(error) => {
                    eprintln!("[ha-runtime][boot-graph] snapshot: {error}");
                    return;
                }
            };
        let limit = self.effective_max_concurrency();
        let mut checks = tokio::task::JoinSet::new();
        loop {
            while checks.len() < limit {
                let Some((project_id, facts)) = projects.next() else {
                    break;
                };
                let agent = ha_types::default_explicit_agent_for_project(&project_id);
                let runtime = Arc::clone(&self);
                checks.spawn(async move {
                    if let Err(error) = runtime.check_boot_graphs(&agent, facts).await {
                        eprintln!("[ha-runtime][boot-graph] {agent}: {error}");
                    }
                });
            }
            match checks.join_next().await {
                None => return,
                Some(Err(error)) => eprintln!("[ha-runtime][boot-graph] worker: {error}"),
                Some(Ok(())) => {}
            }
        }
    }

    async fn check_boot_graphs(&self, agent: &str, facts: Value) -> Result<(), String> {
        if self.is_agent_paused(agent) || self.is_restarting_freeze() {
            return Ok(());
        }
        let (endpoint, provider, _) = crate::subjects::s10_provider_routing::resolve_live_intake_endpoint_via_chip(self, agent).await?;
        let budget = Budget::new(self.config.context_window_tokens, &endpoint, &[]);
        let mut request = ModelRequest {
            endpoint,
            messages: vec![],
            tools: vec![],
            stream: true,
            cache_key: None,
            session_id: Some(format!("ha-boot-graph-{agent}")),
        };
        let mut issues = Vec::new();
        let mut pending = vec![facts];
        while let Some(batch) = pending.pop() {
            if self.is_agent_paused(agent) || self.is_restarting_freeze() {
                return Ok(());
            }
            request.messages = boot_messages(&batch);
            if budget.decide(Stage::Auxiliary, budget.tokens(&request.messages)) == Action::Reject {
                if let Some(parts) = split_batch(batch) {
                    pending.extend(parts.into_iter().rev());
                } else {
                    eprintln!(
                        "[ha-runtime][boot-graph] {agent}: single node exceeds auxiliary budget"
                    );
                }
                continue;
            }
            let result = self
                .invoke_model_single_turn(&request, &provider, "boot_graph")
                .await
                .map_err(|err| err.to_string())
                .and_then(|(raw, _)| parse_issue(&raw));
            match result {
                Ok(Some(issue)) if !issues.contains(&issue) => issues.push(issue),
                Ok(_) => {}
                Err(err) => eprintln!("[ha-runtime][boot-graph] {agent}: {err}"),
            }
        }
        if !issues.is_empty() && !self.is_agent_paused(agent) && !self.is_restarting_freeze() {
            self.append_chat_with_delivery_id(
                "assistant",
                &issues.join("\n\n"),
                Some(agent),
                None,
                &[],
                None,
            )
            .map_err(|err| err.to_string())?;
        }
        Ok(())
    }
}

pub(crate) fn boot_messages(facts: &Value) -> Vec<ModelMessage> {
    let mut layers = Layers::default();
    layers.put(
        Layer::System,
        ha_config::BOOT_GRAPH_CHECK_PROMPT.into(),
        vec![],
    );
    layers.put(Layer::IntakeReference, facts.to_string(), vec![]);
    layers.compose(INTAKE_LAYERS, vec![])
}

// Prefer whole graphs. Only split a single oversized graph, preserving its
// identity and marking both halves as partial so absent siblings are not faults.
fn split_batch(mut first: Value) -> Option<[Value; 2]> {
    let path = if first["graphs"].as_array()?.len() > 1 {
        "/graphs"
    } else {
        first["graphs"][0]["partial"] = Value::Bool(true);
        "/graphs/0/nodes"
    };
    let mut rows = first.pointer_mut(path)?.take();
    let rows = rows.as_array_mut()?;
    if rows.len() < 2 {
        return None;
    }
    let mut second = first.clone();
    *second.pointer_mut(path)? = Value::Array(rows.split_off(rows.len() / 2));
    *first.pointer_mut(path)? = Value::Array(std::mem::take(rows));
    Some([first, second])
}

fn parse_issue(raw: &str) -> Result<Option<String>, String> {
    let reply: Value = serde_json::from_str(raw).map_err(|err| err.to_string())?;
    match reply.get("issue") {
        Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if !KernelRuntime::strip_zero_width_and_trim(text).is_empty() => {
            Ok(Some(text.clone()))
        }
        _ => Err("expected issue to be null or a non-empty string".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_projects_split_whole_graphs_before_nodes() {
        let budget = Budget::for_window(16_384, 0, &[]);
        let fits = |facts: &Value| {
            budget.decide(Stage::Auxiliary, budget.tokens(&boot_messages(facts))) == Action::Send
        };
        let nodes = (0..144)
            .map(|id| {
                serde_json::json!({
                    "taskId": id, "title": "核".repeat(72), "recoveryOwner": "demo:implicit"
                })
            })
            .collect::<Vec<_>>();
        let facts = serde_json::json!({"projectId": "demo", "graphs": [
            {"rootTaskId":"big","nodes":nodes}, {"rootTaskId":"small","nodes":[{"taskId":256}]}
        ]});
        assert!(!fits(&facts));
        let [big, small] = split_batch(facts).unwrap();
        assert!(fits(&small));
        assert_eq!(small["graphs"][0]["rootTaskId"], "small");
        assert!(!fits(&big));
        let parts = split_batch(big).unwrap();
        let mut observed = vec![];
        for part in parts {
            assert!(fits(&part));
            let graph = &part["graphs"][0];
            assert_eq!(graph["partial"], true);
            assert_eq!(graph["rootTaskId"], "big");
            observed.extend_from_slice(graph["nodes"].as_array().unwrap());
        }
        assert_eq!(observed, nodes);
    }

    #[test]
    fn only_explicit_null_is_a_quiet_boot_check() {
        assert_eq!(parse_issue(r#"{"issue":null}"#).unwrap(), None);
        assert_eq!(
            parse_issue(r#"{"issue":"阻塞"}"#).unwrap().as_deref(),
            Some("阻塞")
        );
        for raw in [
            "{}",
            "null",
            r#"{"issue":false}"#,
            r#"{"issue":" "}"#,
            "invalid",
        ] {
            assert!(parse_issue(raw).is_err());
        }
    }
}
