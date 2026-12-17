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

fn extract_json_object_reply(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if v.is_object() {
            return Ok(v);
        }
    }
    let unfenced = if let Some(rest) = trimmed.strip_prefix("```") {
        let after_lang = rest
            .find('\n')
            .map(|idx| &rest[idx + 1..])
            .unwrap_or(rest)
            .trim();
        after_lang
            .rfind("```")
            .map(|end| after_lang[..end].trim())
            .unwrap_or(after_lang)
    } else {
        trimmed
    };
    let candidate = unfenced
        .find('{')
        .map(|idx| &unfenced[idx..])
        .unwrap_or(unfenced);
    match serde_json::Deserializer::from_str(candidate)
        .into_iter::<Value>()
        .next()
    {
        Some(Ok(v)) if v.is_object() => Ok(v),
        Some(Ok(_)) => Err("expected JSON object reply with `issue` field".into()),
        Some(Err(err)) => Err(err.to_string()),
        None => Err("empty boot-graph reply".into()),
    }
}

fn parse_issue(raw: &str) -> Result<Option<String>, String> {
    let reply = extract_json_object_reply(raw)?;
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
    use super::parse_issue;

    #[test]
    fn parse_issue_accepts_plain_fenced_and_trailing_prose_json() {
        assert_eq!(parse_issue(r#"{"issue": null}"#).unwrap(), None);
        assert_eq!(
            parse_issue("```json\n{\"issue\": \"任务 T-1 上游死锁\"}\n```").unwrap(),
            Some("任务 T-1 上游死锁".to_string())
        );
        assert_eq!(
            parse_issue("检查结果如下：\n{\"issue\": null}\n以上为只读诊断。").unwrap(),
            None
        );
    }
}

