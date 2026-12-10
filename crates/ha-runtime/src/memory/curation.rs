use crate::CreateTrustLevel;
use super::*;
impl KernelRuntime {
    pub fn recent_user_conversation_signals(
        &self,
        project_id: Option<&str>,
        limit: usize,
    ) -> Vec<String> {
        let agent_key = match project_id {
            Some(pid) if !pid.trim().is_empty() && !ha_types::is_global_project(pid) => {
                ha_types::agent_key_for_project(pid, ha_types::ConsoleAgentRole::Explicit)
            }
            _ => DEFAULT_CEO_AGENT_KEY.to_string(),
        };
        let entries = self.read_chat_history(Some(&agent_key));
        let mut msgs: Vec<String> = entries
            .into_iter()
            .filter(|e| e.kind == "chat.message")
            .filter(|e| e.data.get("role").and_then(|v| v.as_str()) == Some("user"))
            .filter_map(|e| {
                let text = e.data.get("content").and_then(|v| v.as_str())?.trim();
                if text.is_empty() {
                    return None;
                }
                let clipped: String = text.chars().take(180).collect();
                Some(format!("- {}", clipped.replace('\n', " ")))
            })
            .collect();
        if msgs.len() > limit {
            msgs = msgs.split_off(msgs.len() - limit);
        }
        msgs
    }

    /// Immediately scan all un-reflected user-rejected memory proposals, mark them reflected
    /// (idempotent watermark), and dispatch a `[记忆偏好复盘]` task to the Memory Agent to
    /// abstract the user's rejection/approval features and conversation focus into a
    /// `user_preference` proposal ("memory about the Memory Agent").
    pub fn trigger_rejection_habit_reflection(self: &std::sync::Arc<Self>) -> Option<String> {
        use std::sync::atomic::Ordering;
        let path = self.config.data_root.join("memory").join("pending.jsonl");
        let entries = self.store.replay(&path);
        let mut by_id: std::collections::HashMap<String, MemoryEntry> =
            std::collections::HashMap::new();
        let mut approved_ids: Vec<String> = Vec::new();
        let mut seen_approved: HashSet<String> = HashSet::new();
        let mut reflected_ids: HashSet<String> = HashSet::new();
        let mut unreflected_removed_ids: Vec<String> = Vec::new();
        let mut seen_removed: HashSet<String> = HashSet::new();

        for e in entries {
            match e.kind.as_str() {
                "memory.pending" => {
                    if let Ok(entry) = serde_json::from_value::<MemoryEntry>(Value::Object(
                        e.data.into_iter().collect(),
                    )) {
                        by_id.insert(entry.id.clone(), entry);
                    }
                }
                "memory.approved" => {
                    if let Some(id) = e.data.get("id").and_then(|v| v.as_str()) {
                        if seen_approved.insert(id.to_string()) {
                            approved_ids.push(id.to_string());
                        }
                    }
                }
                "memory.rejection_reflected" => {
                    if let Some(arr) = e.data.get("ids").and_then(|v| v.as_array()) {
                        for id in arr.iter().filter_map(|v| v.as_str()) {
                            reflected_ids.insert(id.to_string());
                        }
                    }
                }
                "memory.removed" => {
                    let tracked = e
                        .data
                        .get("trackReflection")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if tracked {
                        if let Some(id) = e.data.get("id").and_then(|v| v.as_str()) {
                            if seen_removed.insert(id.to_string()) {
                                unreflected_removed_ids.push(id.to_string());
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        let approved_samples: Vec<String> = approved_ids
            .into_iter()
            .rev()
            .filter_map(|id| by_id.get(&id))
            .take(8)
            .enumerate()
            .map(|(idx, e)| {
                let snippet: String = e.content.chars().take(180).collect();
                format!(
                    "{}. [{} | {:?} | 项目:{}] 标题：{}\n   内容摘要：{}",
                    idx + 1,
                    e.id,
                    e.scope,
                    e.project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID),
                    e.title,
                    snippet.replace('\n', " ")
                )
            })
            .collect();

        let batch: Vec<MemoryEntry> = unreflected_removed_ids
            .into_iter()
            .filter(|id| !reflected_ids.contains(id))
            .filter_map(|id| by_id.remove(&id))
            .filter(|e| {
                !e.title.starts_with("用户对记忆 Agent")
                    && !e.title.starts_with("用户记忆筛选偏好")
            })
            .collect();

        if batch.is_empty() {
            return None;
        }

        let batch_ids: Vec<String> = batch.iter().map(|e| e.id.clone()).collect();

        let rejected_samples = batch
            .iter()
            .take(15)
            .enumerate()
            .map(|(idx, e)| {
                let snippet: String = e.content.chars().take(240).collect();
                format!(
                    "{}. [{} | {:?} | 项目:{}] 标题：{}\n   内容摘要：{}",
                    idx + 1,
                    e.id,
                    e.scope,
                    e.project_id.as_deref().unwrap_or(DEFAULT_GLOBAL_PROJECT_ID),
                    e.title,
                    snippet.replace('\n', " ")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let approved_block = if approved_samples.is_empty() {
            "（暂无近期已批准样本）".to_string()
        } else {
            approved_samples.join("\n")
        };

        let mut chat_signals = self.recent_user_conversation_signals(None, 6);
        let first_proj = batch
            .iter()
            .filter_map(|e| e.project_id.as_deref())
            .find(|p| !ha_types::is_global_project(p));
        if let Some(pid) = first_proj {
            chat_signals.extend(self.recent_user_conversation_signals(Some(pid), 6));
        }
        let chat_block = if chat_signals.is_empty() {
            "（暂无近期用户会话样本）".to_string()
        } else {
            chat_signals.join("\n")
        };

        let memory_agent_key = ha_types::agent_key_for_project(
            DEFAULT_GLOBAL_PROJECT_ID,
            ha_types::ConsoleAgentRole::Memory,
        );
        let directive = format!(
            "[记忆偏好复盘 · 用户批准/拒绝特征与会话习惯抽象]\n\n一、本批被用户拒绝的提案（{} 条）：\n{}\n\n二、近期被用户批准的提案对照：\n{}\n\n三、近期用户会话对话信号（观察用户关注什么、不关注什么、经常纠正什么）：\n{}\n\n请作为独立只读的记忆审计 Agent（{}），执行用户习惯复盘：\n1. 对比「被拒绝提案」「已批准提案」与「用户会话高频关注/纠偏」，归纳用户拒绝与批准内容的共同特征、用户在不同项目中重点关注与不关注的内容；\n2. 将这些规律抽象为一条简洁、可执行的「用户对记忆 Agent 的筛选习惯规则」（按“触发场景 + 应当/禁止行为 + 原因”表达），作为用户对记忆 Agent 的长期偏好记忆；\n3. 调用 `memory.propose_approval(scope=\"user_preference\", title=\"用户对记忆 Agent 的筛选习惯：...\", content=\"...\")` 提交给用户审批（若已有完全一致的已审批偏好规则则不重复提交）；\n4. 完成后调用 `turn.end` 输出简洁复盘结论。",
            batch.len(),
            rejected_samples,
            approved_block,
            chat_block,
            memory_agent_key
        );

        let title = format!("[记忆偏好复盘] 复盘 {} 条被拒提案并抽象用户习惯", batch.len());
        if let Err(e) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
            target_agent_key: memory_agent_key.clone(),
            project_id: Some(DEFAULT_GLOBAL_PROJECT_ID.to_string()),
            category: ha_types::InboxCategory::Memory,
            priority: ha_types::InboxPriority::P2,
            title: title.clone(),
            summary: format!("共 {} 条被拒提案待复盘并抽象筛选习惯", batch.len()),
            source: "framework-memory-auditor".into(),
            dedupe_key: Some("memory_rejection_reflection".into()),
            ref_task_id: None,
            ref_ticket_id: None,
        }) {
            eprintln!(
                "[ha-runtime] trigger_rejection_habit_reflection inbox enqueue failed for agent={memory_agent_key} batch={batch_ids:?}: {e}"
            );
            return None;
        }
        // Mark only durably queued work reflected; leave that Inbox item intact on append failure.
        let mut wm = BTreeMap::new();
        wm.insert("ids".into(), json!(batch_ids));
        if let Err(e) = self.store.append(&path, "memory.rejection_reflected", wm) {
            eprintln!(
                "[ha-runtime] trigger_rejection_habit_reflection watermark append failed for agent={memory_agent_key} batch={batch_ids:?} path={}: {e}",
                path.display()
            );
            return None;
        }
        // Cancel the pending debounce only after the durable watermark succeeds.
        self.rejection_reflection_gen.fetch_add(1, Ordering::SeqCst);
        // Memory Agent is strictly single-concurrency: if already busy, leave queued in inbox.
        let memory_busy = {
            let st = self.read_state();
            st.tasks.values().any(|t| {
                !t.archived
                    && t.stage != Some(ha_types::TaskStage::Closed)
                    && t.agent_key.as_deref() == Some(memory_agent_key.as_str())
                    && matches!(
                        Self::effective_task_status_in_state(&st, t),
                        ha_types::TaskStatus::Running
                            | ha_types::TaskStatus::Queued
                            | ha_types::TaskStatus::Created
                    )
            })
        };
        if memory_busy {
            return None;
        }
        let created = match self.create_task(
            crate::TaskCreateInput {
                title,
                directive,
                project_id: Some(DEFAULT_GLOBAL_PROJECT_ID.to_string()),
                parent_task_id: None,
                dispatch_purpose: Some(ha_types::DispatchPurpose {
                    kind: ha_types::DispatchPurposeKind::MemoryAudit,
                    source_task_id: None,
                    target_id: Some("memory_rejection_reflection".into()),
                }),
                initial_owner: Some(memory_agent_key.clone()),
                agent_key: Some(memory_agent_key.clone()),
                task_category: Some(ha_types::TaskCategory::MemoryAudit),
                workspace_cwd: self.find_project_cwd(DEFAULT_GLOBAL_PROJECT_ID),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        ) {
            Ok(created) => created,
            Err(e) => {
                eprintln!(
                    "[ha-runtime] trigger_rejection_habit_reflection create_task failed for agent={memory_agent_key} batch={batch_ids:?}: {e}"
                );
                return None;
            }
        };
        Some(created.snapshot.task_id)
    }

}
