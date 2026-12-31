// @evolution:slow-bedrock
//! Boot recovery, startup restart-storm gate, and ticket-holder wakeup helpers.

use std::sync::Arc;
use super::*;

/// Returns `true` when a persisted `live-turn-context.json` from a prior daemon run should be
/// swept on boot (archived tasks, closed tasks, terminal dedicated tasks, and failed/stopped
/// shared main sessions). Active non-terminal tasks (`Waiting`, `ReadyForReview`, `Running`,
/// `Queued`, `Paused`), pending approvals, and idle non-closed `Succeeded` shared main sessions
/// preserve their warm `live-turn-context.json` across planned OTA restarts, aligned with
/// `LIVE_TURN_CONTEXT_RETENTION_TABLE`.
#[doc(hidden)]
pub fn should_sweep_stale_live_turn_context_on_boot(
    snap: &TaskSnapshot,
    _has_unfinished_inbound: bool,
) -> bool {
    let status_row = ha_operators::status_projection_op::classify_task_status(snap.status);
    ha_operators::subjects::s5_turn_settlement::should_sweep_live_turn_context_on_boot(
        ha_operators::subjects::s5_turn_settlement::BootLiveTurnContextSweepInput {
            archived: snap.archived,
            has_pending_approval: snap.pending_approval.is_some(),
            stage_is_closed: snap.stage == Some(TaskStage::Closed),
            is_shared_main: KernelRuntime::is_shared_main_session_task(snap),
            status_is_terminal: status_row.ended_terminally_by_status,
            status_is_succeeded: snap.status == TaskStatus::Succeeded,
        },
    )
}

/// Deterministic per-task poison-pill evaluation outcome (ADR §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PoisonPillDecision {
    Healthy,
    AlreadyQuarantined,
    /// Task-attributable consecutive runtime faults reached the configured threshold.
    QuarantineCrashLoop { strikes: usize },
}

pub(crate) fn format_wakeup_relay_task_id(event_id: &str) -> String {
    const PREFIX: &str = "task-wakeup-";
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let push_hex = |dst: &mut String, bytes: &[u8]| {
        for &b in bytes {
            dst.push(HEX[(b >> 4) as usize] as char);
            dst.push(HEX[(b & 0x0f) as usize] as char);
        }
    };
    let bytes = event_id.as_bytes();
    if bytes.len() <= 64 {
        let mut out = String::with_capacity(PREFIX.len() + bytes.len() * 2);
        out.push_str(PREFIX);
        push_hex(&mut out, bytes);
        return out;
    }
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x9e37_79b9_7f4a_7c15;
    for (idx, &b) in bytes.iter().enumerate() {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 ^= u64::from(b).wrapping_add((idx as u64).wrapping_mul(0x9e37_79b9));
        h2 = h2.rotate_left(13).wrapping_mul(0xff51_afd7_ed55_8ccd);
    }
    let mut out = String::with_capacity(PREFIX.len() + 64 + 1 + 16 + 1 + 16 + 1 + 20);
    out.push_str(PREFIX);
    push_hex(&mut out, &bytes[..32]);
    out.push('-');
    push_hex(&mut out, &h1.to_be_bytes());
    out.push('-');
    push_hex(&mut out, &h2.to_be_bytes());
    out.push('-');
    out.push_str(&bytes.len().to_string());
    out
}

pub(crate) fn evaluate_poison_pill_quarantine(
    already_quarantined: bool,
    consecutive_crash_strikes: usize,
    crash_threshold: usize,
) -> PoisonPillDecision {
    if already_quarantined {
        PoisonPillDecision::AlreadyQuarantined
    } else if consecutive_crash_strikes >= crash_threshold {
        PoisonPillDecision::QuarantineCrashLoop {
            strikes: consecutive_crash_strikes,
        }
    } else {
        PoisonPillDecision::Healthy
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PendingWakeupItem {
    pub project_id: Option<String>,
    pub category: ha_types::InboxCategory,
    pub dedupe_key: String,
    pub inbox_title: String,
    pub summary: String,
}

impl From<&ha_operators::fsm::HolderWakeupItem> for PendingWakeupItem {
    fn from(item: &ha_operators::fsm::HolderWakeupItem) -> Self {
        Self { project_id: item.project_id.clone(), category: item.category, dedupe_key: item.dedupe_key.clone(), inbox_title: item.inbox_title.clone(), summary: item.summary.clone(), }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PendingWakeHolder {
    pub holder: String,
    pub project_id: Option<String>,
    pub items: Vec<PendingWakeupItem>,
}

impl From<&ha_operators::fsm::BootWakeHolder> for PendingWakeHolder {
    fn from(wh: &ha_operators::fsm::BootWakeHolder) -> Self {
        Self { holder: wh.holder.clone(), project_id: wh.project_id.clone(), items: wh.items.iter().map(PendingWakeupItem::from).collect(), }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StartupInferenceGateState {
    pub paused: bool,
    #[serde(default)]
    pub deferred: bool,
    pub recent_restarts: usize,
    pub window_minutes: u64,
    pub pending_task_ids: Vec<String>,
    #[serde(default)]
    pub pending_wake_holders: Vec<PendingWakeHolder>,
    pub reason: Option<String>,
    pub triggered_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingQuarantineNotice {
    target: String,
    title: String,
    body: String,
}

impl KernelRuntime {
    /// Returns `true` iff `tid` has a persisted inbound input (`task.input` / `task.created` /
    /// `task.reopened`) strictly AFTER its latest `turn.end` / `task.closed` / `task.completed` /
    /// `task.failed` / `task.stopped`, meaning the turn was cut off mid-flight before finishing.
    pub(crate) fn has_unfinished_inbound_turn(&self, tid: &str) -> bool {
        self.store.has_unfinished_inbound_turn(tid)
    }

    /// Single authoritative ticket-holder wakeup operator shared by boot recovery and runtime
    /// ticket-holder watchdog (zero duplicate wakeup skeletons).
    /// Reopens/inputs the holder's shared main session when idle, or creates a `WakeupRelay` task
    /// if the holder has no shared main session; never interrupts busy or human-waiting sessions.
    pub(crate) fn wake_idle_ticket_holder(
        self: &Arc<Self>,
        holder: &str,
        project_id: Option<&str>,
        reason: &str,
        wakeup_msg: &str,
    ) -> bool {
        self.wake_idle_ticket_holder_for_delivery(holder, project_id, reason, wakeup_msg, None)
    }

    pub(crate) fn wake_idle_ticket_holder_for_delivery(
        self: &Arc<Self>,
        holder: &str,
        project_id: Option<&str>,
        reason: &str,
        wakeup_msg: &str,
        delivery_event_id: Option<&str>,
    ) -> bool {
        let has_event_id = delivery_event_id.is_some_and(|id| !id.trim().is_empty());
        self.wake_idle_ticket_holder_for_delivery_ex(
            holder,
            project_id,
            reason,
            wakeup_msg,
            delivery_event_id,
            has_event_id,
        )
    }

    pub(crate) fn wake_idle_ticket_holder_for_delivery_ex(
        self: &Arc<Self>,
        holder: &str,
        project_id: Option<&str>,
        reason: &str,
        wakeup_msg: &str,
        delivery_event_id: Option<&str>,
        park_on_approval_wait: bool,
    ) -> bool {
        self.wake_idle_ticket_holder_for_delivery_ex_preferred(
            holder,
            project_id,
            reason,
            wakeup_msg,
            delivery_event_id,
            park_on_approval_wait,
            None,
        )
    }

    /// BUG-proj-787818a8-0234: route delegated-peer/ticket outcomes back to the root task
    /// that spawned them instead of whichever shared-session root was updated most recently.
    pub(crate) fn wake_idle_ticket_holder_for_delivery_ex_preferred(
        self: &Arc<Self>,
        holder: &str,
        project_id: Option<&str>,
        reason: &str,
        wakeup_msg: &str,
        delivery_event_id: Option<&str>,
        park_on_approval_wait: bool,
        preferred_task_id: Option<&str>,
    ) -> bool {
        let routed_holder =
            ha_operators::fsm::boot_fsm_op::resolve_wakeup_holder_route(holder, project_id);
        let holder = routed_holder.as_ref();
        let clean_event_id = delivery_event_id
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let (already_busy, main_task) = {
            let st = self.read_scheduler();
            let already_busy = st.active.iter().chain(st.queue.iter()).any(|tid| {
                st.tasks.get(tid).is_some_and(|t| {
                    ha_operators::fsm::effective_runtime_slot(t) == holder
                })
            });
            let qualifies = |t: &ha_types::TaskSnapshot| {
                !t.archived
                    && t.stage != Some(ha_types::TaskStage::Closed)
                    && t.agent_key.as_deref() == Some(holder)
                    && Self::is_shared_main_session_task(t)
            };
            let main_task = preferred_task_id
                .and_then(|tid| st.tasks.get(tid))
                .filter(|t| qualifies(t))
                .map(|t| t.task_id.clone())
                .or_else(|| {
                    st.tasks
                        .values()
                        .filter(|t| qualifies(t))
                        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                        .map(|t| t.task_id.clone())
                });
            (already_busy, main_task)
        };
        if clean_event_id.is_none() && already_busy {
            return false;
        }
        if let Some(mtid) = main_task {
            let has_event_id = clean_event_id.is_some();
            let context = clean_event_id
                .map(|event_id| format!("ticket_holder_delivery({event_id})"))
                .unwrap_or_else(|| format!("ticket_holder_delivery({reason})"));
            return match crate::task_lifecycle::run_delivery_cas_retry(
                self,
                &mut (),
                &mtid,
                &context,
                |_, _| {
                    let req = crate::task_lifecycle::SessionDeliveryRequest {
                        task_id: &mtid,
                        title: "派发任务结果通知",
                        directive: wakeup_msg,
                        formatted_text: (!has_event_id).then_some(wakeup_msg),
                        raw_user_text: has_event_id.then_some(wakeup_msg),
                        ticket_id: None,
                        images: &[],
                        banner_tag: "派发结果回传",
                        reopen_reason: if has_event_id { "派发结果回传" } else { reason },
                        input_source: "ticket_wakeup",
                        delivery_event_id: clean_event_id,
                        wake_mode: crate::task_lifecycle::SessionDeliveryWakeMode::Enqueue {
                            drain_immediately: has_event_id,
                            park_on_approval_wait,
                        },
                    };
                    self.deliver_and_wake_task(req)
                },
                |_| {
                    if let Some(fresh) = self.store.rebuild_task_snapshot(&mtid) {
                        self.write_scheduler()
                            .tasks
                            .insert(mtid.clone(), Arc::new(fresh));
                    }
                },
            ) {
                Ok(res) => has_event_id || res.woke,
                Err(KernelError::CasConflict { .. }) => false,
                Err(error) => {
                    if let Some(event_id) = clean_event_id {
                        eprintln!(
                            "ERROR: failed to persist ticket holder delivery {event_id} for {mtid}: {error}"
                        );
                    } else {
                        eprintln!(
                            "[ha-runtime][boot] failed to deliver/wake {mtid} ({reason}): {error}"
                        );
                    }
                    false
                }
            };
        }
        if already_busy {
            return false;
        }
        if let Some(event_id) = clean_event_id {
            let relay_id = format_wakeup_relay_task_id(event_id);
            if let Some(existing) = self.get_task(&relay_id).map(|task| task.snapshot) {
                if existing.consumed_delivery_ids.iter().any(|id| id == event_id) {
                    return self.enqueue_without_drain(&relay_id).unwrap_or(false);
                }
                eprintln!("ERROR: wakeup relay identity {relay_id} exists with a different delivery event");
                return false;
            }
            let recovered_cwd = project_id.and_then(|pid| self.find_project_cwd(pid));
            return match self.create_task(
                TaskCreateInput {
                    task_id: Some(relay_id.clone()),
                    delivery_event_id: Some(event_id.to_string()),
                    title: format!("持票唤醒推进：{holder}"),
                    directive: wakeup_msg.to_string(),
                    project_id: project_id.map(str::to_string),
                    agent_key: Some(holder.to_string()),
                    workspace_cwd: recovered_cwd,
                    dispatch_purpose: Some(ha_types::DispatchPurpose {
                        kind: ha_types::DispatchPurposeKind::WakeupRelay,
                        source_task_id: None,
                        target_id: Some(reason.to_string()),
                        scope_ids: Vec::new(),
                        memory_review_trigger: None,
                        reconcile_scope: None,
                    }),
                    task_category: Some(ha_types::TaskCategory::WakeupRelay),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            ) {
                Ok(_) => self.enqueue_without_drain(&relay_id).unwrap_or(false),
                Err(error) => {
                    if self.get_task(&relay_id).is_some_and(|task| {
                        task.snapshot.consumed_delivery_ids.iter().any(|id| id == event_id)
                    }) {
                        return self.enqueue_without_drain(&relay_id).unwrap_or(false);
                    }
                    eprintln!("[ha-runtime] {reason} failed to persist wakeup relay {relay_id}: {error}");
                    false
                }
            };
        }
        let recovered_cwd = project_id.and_then(|pid| self.find_project_cwd(pid));
        let created = self.create_task(
            TaskCreateInput {
                title: format!("持票唤醒推进：{holder}"),
                directive: wakeup_msg.to_string(),
                project_id: project_id.map(str::to_string),
                agent_key: Some(holder.to_string()),
                workspace_cwd: recovered_cwd,
                dispatch_purpose: Some(ha_types::DispatchPurpose {
                    kind: ha_types::DispatchPurposeKind::WakeupRelay,
                    source_task_id: None,
                    target_id: Some(reason.to_string()),
                    scope_ids: Vec::new(),
                    memory_review_trigger: None,
                    reconcile_scope: None,
                }),
                task_category: Some(ha_types::TaskCategory::WakeupRelay),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        );
        match created {
            Ok(proj) => self
                .enqueue_without_drain(&proj.snapshot.task_id)
                .unwrap_or(false),
            Err(err) => {
                eprintln!("[ha-runtime] {reason} failed to wake holder {holder}: {err}");
                false
            }
        }
    }

    pub(crate) fn load_and_recover(self: &Arc<Self>, skip_recovery: bool) {
        if !skip_recovery {
            self.replay_pending_quarantine_notices();
        }
        struct LoadedBootTask {
            tid: String,
            snap: TaskSnapshot,
            last_patrol_wakeup: Option<String>,
            last_review_wakeup: Option<(String, String)>,
            has_unfinished_turn: bool,
            is_quarantined: bool,
            pending_atomic_save: Option<crate::PendingAtomicCheckpointSave>,
        }

        let task_ids = self.store.list_task_ids();
        let corruption_reports: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        let load_one = |tid: String| -> Option<LoadedBootTask> {
            let Some((mut snap, last_patrol_wakeup, last_review_wakeup)) =
                self.store.rebuild_task_snapshot_with_wakeups(&tid)
            else {
                let detail = self
                    .store
                    .take_task_journal_corruption(&tid)
                    .unwrap_or_else(|| "snapshot rebuild returned None without journal file".into());
                if !skip_recovery {
                    let task_dir = self.config.data_root.join("tasks").join(&tid);
                    if task_dir.exists() {
                        let orphan_root = self
                            .config
                            .data_root
                            .join("archive")
                            .join("corrupted-orphans");
                        let dest_dir = orphan_root.join(&tid);
                        if let Err(err) = ha_types::atomic_fs::ensure_dir(&orphan_root) {
                            eprintln!(
                                "[ha-runtime][boot_recovery] failed to create orphan archive dir {}: {err}",
                                orphan_root.display()
                            );
                        }
                        if dest_dir.exists() {
                            if let Err(err) =
                                ha_types::atomic_fs::remove_dir_all_if_exists(&dest_dir)
                            {
                                eprintln!(
                                    "[ha-runtime][boot_recovery] failed to clear stale orphan archive {}: {err}",
                                    dest_dir.display()
                                );
                            }
                        }
                        if ha_types::atomic_fs::rename_path(&task_dir, &dest_dir).is_ok() {
                            let tomb = json!({
                                "taskId": tid,
                                "reason": "unrebuildable_journal_orphan",
                                "detail": detail,
                                "archivedAt": chrono::Utc::now().to_rfc3339(),
                            });
                            if let Err(err) = ha_store::write_json_document(
                                &dest_dir.join("tombstone.json"),
                                &tomb,
                            ) {
                                eprintln!(
                                    "[ha-runtime][boot_recovery] failed to write orphan tombstone in {}: {err}",
                                    dest_dir.display()
                                );
                            }
                            self.store.invalidate_path_caches(&self.store.journal_path(&tid));
                        }
                    }
                }
                corruption_reports
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(format!("{tid}: {detail}"));
                eprintln!(
                    "[ha-runtime][boot_recovery] task {tid} could not be rebuilt from journal: {detail}"
                );
                return None;
            };
            if let Some(detail) = self.store.take_task_journal_corruption(&tid) {
                corruption_reports
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(format!("{tid}: degraded journal recovery: {detail}"));
            }
            Self::slim_cold_task_snapshot(&mut snap);
            let is_quarantined = !skip_recovery && self.store.has_task_quarantine(&tid).is_some();
            let has_unfinished_turn = !skip_recovery
                && !is_quarantined
                && !snap.archived
                && snap.stage != Some(TaskStage::Closed)
                && !snap.status.is_terminal()
                && (Self::is_shared_main_session_task(&snap)
                    || snap.status == TaskStatus::Queued
                    || (snap.status == TaskStatus::Waiting && snap.pending_approval.is_none()))
                && self.has_unfinished_inbound_turn(&tid);
            let pending_save_path = self.pending_atomic_checkpoint_save_path(&tid);
            let pending_atomic_save = if pending_save_path.exists() {
                if !snap.archived && !snap.status.is_terminal() && snap.stage != Some(TaskStage::Closed) {
                    match ha_store::read_json_document::<crate::PendingAtomicCheckpointSave>(
                        &pending_save_path,
                    ) {
                        Ok(Some(pending)) => Some(pending),
                        Ok(None) => None,
                        Err(err) => {
                            eprintln!(
                                "[ha-runtime][boot_recovery] failed to load {}: {err}",
                                pending_save_path.display()
                            );
                            None
                        }
                    }
                } else {
                    self.remove_pending_atomic_checkpoint_save_file(&tid);
                    None
                }
            } else {
                None
            };
            Some(LoadedBootTask {
                tid,
                snap,
                last_patrol_wakeup,
                last_review_wakeup,
                has_unfinished_turn,
                is_quarantined,
                pending_atomic_save,
            })
        };

        let mut loaded_tasks: Vec<LoadedBootTask> = if task_ids.len() <= 8 {
            task_ids.into_iter().filter_map(load_one).collect()
        } else {
            let workers = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(8)
                .clamp(4, 16)
                .min(task_ids.len());
            let cursor = std::sync::atomic::AtomicUsize::new(0);
            let slots: Vec<std::sync::Mutex<Option<LoadedBootTask>>> =
                (0..task_ids.len()).map(|_| std::sync::Mutex::new(None)).collect();
            std::thread::scope(|scope| {
                if !skip_recovery {
                    scope.spawn(|| {
                        drop(self.load_ticket_ledger_index());
                    });
                    scope.spawn(|| {
                        drop(self.load_bug_ledger());
                    });
                }
                for _ in 0..workers {
                    scope.spawn(|| loop {
                        let idx = cursor.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if idx >= task_ids.len() {
                            break;
                        }
                        if let Some(loaded) = load_one(task_ids[idx].clone()) {
                            *slots[idx].lock().unwrap_or_else(|e| e.into_inner()) = Some(loaded);
                        }
                    });
                }
            });
            slots
                .into_iter()
                .filter_map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
                .collect()
        };

        // One-time/idempotent migration onto the unique interactive session: move every active
        // interactive root task off legacy `tkt-*` / `sess-*` sessions onto `main`, auto-tag any
        // untagged active root task with a session-unique `goal:X` tag, and archive stale
        // non-main ledger records so old side sessions never surface as active again.
        if !skip_recovery {
            let mut root_indices: Vec<usize> = loaded_tasks
                .iter()
                .enumerate()
                .filter(|(_, item)| {
                    crate::session_task_tags::is_active_interactive_root(&item.snap)
                })
                .map(|(idx, _)| idx)
                .collect();
            root_indices.sort_by(|&a, &b| {
                loaded_tasks[a]
                    .snap
                    .created_at
                    .cmp(&loaded_tasks[b].snap.created_at)
                    .then_with(|| loaded_tasks[a].tid.cmp(&loaded_tasks[b].tid))
            });
            for &idx in &root_indices {
                let item = &mut loaded_tasks[idx];
                let old_sid = ha_types::normalize_session_id(item.snap.session_id.as_deref());
                let target_sid = item
                    .snap
                    .agent_key
                    .as_deref()
                    .map(|ak| self.resolve_external_ingress_session_id(ak))
                    .unwrap_or_else(|| ha_types::DEFAULT_MAIN_SESSION_ID.to_string());
                if old_sid == target_sid {
                    continue;
                }
                let mut data = BTreeMap::new();
                data.insert("sessionId".into(), Value::String(target_sid.clone()));
                match self.store.append(
                    &self.store.journal_path(&item.tid),
                    "task.updated",
                    data,
                ) {
                    Ok(entry) => {
                        item.snap.session_id = Some(target_sid);
                        if !entry.ts.is_empty() {
                            item.snap.updated_at = entry.ts;
                        }
                    }
                    Err(err) => {
                        eprintln!(
                            "[ha-runtime][boot_recovery] migrate task {} session to active session failed: {err}",
                            item.tid
                        );
                    }
                }
            }
            let mut used_by_agent: BTreeMap<String, std::collections::BTreeSet<String>> =
                BTreeMap::new();
            for &idx in &root_indices {
                let snap = &loaded_tasks[idx].snap;
                if let Some(agent_key) = snap.agent_key.as_deref() {
                    let entry = used_by_agent.entry(agent_key.to_string()).or_default();
                    for tag in crate::session_task_tags::task_active_goal_tags(snap) {
                        let body = crate::session_task_tags::normalize_tag_body(&tag);
                        if !body.is_empty() {
                            entry.insert(body);
                        }
                    }
                }
            }
            for &idx in &root_indices {
                let needs_tag = crate::session_task_tags::task_active_goal_tags(
                    &loaded_tasks[idx].snap,
                )
                .is_empty();
                if !needs_tag {
                    continue;
                }
                let Some(agent_key) = loaded_tasks[idx].snap.agent_key.clone() else {
                    continue;
                };
                let used = used_by_agent.entry(agent_key).or_default();
                let tag = crate::session_task_tags::next_goal_tag(used);
                let body = crate::session_task_tags::normalize_tag_body(&tag);
                let item = &mut loaded_tasks[idx];
                let title = item.snap.title.clone();
                let patch_seq = item.snap.active_goal_patch_seq.saturating_add(1);
                match crate::session_task_tags::append_task_goal_tag_patch(
                    &self.store,
                    &item.tid,
                    &tag,
                    &title,
                    patch_seq,
                ) {
                    Ok(entry) => {
                        crate::session_task_tags::apply_goal_patch_to_snapshot(
                            &mut item.snap,
                            &entry,
                            &tag,
                            &title,
                            patch_seq,
                        );
                        used.insert(body);
                    }
                    Err(err) => {
                        eprintln!(
                            "[ha-runtime][boot_recovery] auto-tag task {} failed: {err}",
                            item.tid
                        );
                    }
                }
            }
            self.archive_legacy_interactive_session_records();
        }

        self.hydrate_task_live_stats_from_usage_ledger();

        let corruption_reports = corruption_reports
            .into_inner()
            .unwrap_or_else(|e| e.into_inner());
        if !corruption_reports.is_empty() && !skip_recovery {
            let path = self.config.data_root.join("boot-recovery-anomalies.json");
            let mut existing: Vec<serde_json::Value> = std::fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default();
            let now = chrono::Utc::now().to_rfc3339();
            for report in &corruption_reports {
                eprintln!("[ha-runtime][boot_recovery] journal corruption anomaly: {report}");
                let entry = json!({ "at": now, "reason": "journal_corruption", "detail": report });
                if let Some(prev) = existing.iter_mut().find(|v| {
                    v.get("detail").and_then(Value::as_str) == Some(report.as_str())
                }) {
                    if let Some(obj) = prev.as_object_mut() {
                        let prev_cnt = obj.get("count").and_then(Value::as_u64).unwrap_or(1);
                        obj.insert("at".into(), Value::String(now.clone()));
                        obj.insert("count".into(), Value::from(prev_cnt.saturating_add(1)));
                    }
                } else {
                    existing.push(entry.clone());
                }
                self.broadcast_update("task.state_anomaly", entry);
            }
            if existing.len() > 200 {
                let drop_n = existing.len() - 200;
                existing.drain(..drop_n);
            }
            if let Err(err) = ha_store::write_json_document(&path, &existing) {
                eprintln!("[ha-runtime][boot_recovery] persist boot-recovery-anomalies.json failed: {err}");
            }
        }

        let mut pre_stop_snapshots: Vec<TaskSnapshot> = if skip_recovery {
            Vec::new()
        } else {
            Vec::with_capacity(loaded_tasks.len())
        };
        let mut shared_main_with_unfinished_turn: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        type HydratedBatchItem = (
            String,
            TaskSnapshot,
            Option<String>,
            Option<(String, String)>,
            bool,
            Option<crate::PendingAtomicCheckpointSave>,
        );
        let is_planned_restart = if skip_recovery {
            false
        } else {
            crate::pause_control::consume_planned_restart_marker(&self.config.data_root, 600)
        };
        let storage_boot_tunables = self.bedrock_tunables().storage_and_boot;
        let poison_pill_crash_threshold = storage_boot_tunables.poison_pill_crash_threshold as usize;
        let startup_storm_window_secs = storage_boot_tunables.startup_storm_window_secs as i64;
        let startup_storm_threshold = storage_boot_tunables.startup_storm_threshold;

        let mut ckpt_mismatch_count: usize = 0;
        let mut ckpt_mismatch_samples: Vec<String> = Vec::new();
        let mut hydrated_batch: Vec<HydratedBatchItem> = Vec::with_capacity(loaded_tasks.len());
        let mut quarantined_task_ids: std::collections::HashSet<String> =
            std::collections::HashSet::new();

        for mut item in loaded_tasks {
            if !skip_recovery && item.is_quarantined {
                quarantined_task_ids.insert(item.tid.clone());
                if self.has_live_turn_context(&item.tid) {
                    self.clear_live_turn_context(&item.tid);
                }
                // Keep quarantined snapshots visible to boot topology planning so dependent
                // child tasks are not misclassified as parent-missing orphans.
                pre_stop_snapshots.push(item.snap.clone());
                hydrated_batch.push((
                    item.tid,
                    item.snap,
                    item.last_patrol_wakeup,
                    item.last_review_wakeup,
                    false,
                    None,
                ));
                continue;
            }
            if !skip_recovery
                && self.has_live_turn_context(&item.tid)
                && should_sweep_stale_live_turn_context_on_boot(
                    &item.snap,
                    item.has_unfinished_turn,
                )
            {
                self.clear_live_turn_context(&item.tid);
            }
            let is_unsettled_review = !skip_recovery
                && !item.snap.archived
                && item.snap.stage != Some(TaskStage::Closed)
                && item.snap.status == TaskStatus::ReadyForReview;
            if item.has_unfinished_turn {
                shared_main_with_unfinished_turn.insert(item.tid.clone());
            }
            let is_session_task = item.snap.session_id.as_deref().is_some_and(|s| !s.trim().is_empty())
                && item.snap.subagent_role.is_none()
                && item.snap.parent_task_id.is_none();
            if !skip_recovery && !item.snap.archived && is_session_task {
                if let Some(pid) = item.snap.project_id.clone() {
                    if let Some(current_cwd) = self.find_project_cwd(&pid) {
                        if item.snap.workspace_cwd.as_deref() != Some(current_cwd.as_str()) {
                            let mut sm = BTreeMap::new();
                            sm.insert("workspaceCwd".into(), Value::String(current_cwd.clone()));
                            if let Some(old) = item.snap.workspace_cwd.clone() {
                                sm.insert("previousWorkspaceCwd".into(), Value::String(old));
                            }
                            sm.insert(
                                "reason".into(),
                                Value::String("boot_reconcile_project_cwd".into()),
                            );
                            if let Err(err) = self.store.append(
                                &self.store.journal_path(&item.tid),
                                "task.workspace_rebound",
                                sm,
                            ) {
                                eprintln!(
                                    "[ha-runtime][boot] failed to append task.workspace_rebound for {}: {err}",
                                    item.tid
                                );
                            } else {
                                item.snap.workspace_cwd = Some(current_cwd);
                            }
                        }
                    }
                }
            }
            let prev_status_snapshot = item.snap.clone();
            let was_interrupted = !skip_recovery
                && !item.snap.archived
                && item.snap.stage != Some(TaskStage::Closed)
                && item.snap.status == TaskStatus::Running;
            if was_interrupted {
                let mut sm = BTreeMap::new();
                sm.insert(
                    "previousStatus".into(),
                    Value::String(format!("{:?}", item.snap.status)),
                );
                sm.insert("currentStatus".into(), Value::String("Stopped".into()));
                if is_planned_restart {
                    sm.insert(
                        "reason".into(),
                        Value::String("planned_ota_restart".into()),
                    );
                    sm.insert("plannedRestart".into(), Value::Bool(true));
                } else {
                    sm.insert(
                        "reason".into(),
                        Value::String("server_restart_interrupted".into()),
                    );
                }
                if let Err(err) = self.store.append(
                    &self.store.journal_path(&item.tid),
                    "task.startup_self_check",
                    sm,
                ) {
                    eprintln!(
                        "[ha-runtime][boot] failed to append task.startup_self_check for {}: {err}",
                        item.tid
                    );
                }
                // Memory truth on daemon restart: the old process is gone, so no task is
                // running or holding a live lease until explicitly re-enqueued below.
                Self::normalize_boot_interrupted_task_snapshot(&mut item.snap);
            }
            if !skip_recovery {
                // Only a Running task was interrupted by the dead process; Queued/Waiting/
                // ReadyForReview tasks are not crash loops even if historical faults exist.
                if was_interrupted
                    && !prev_status_snapshot.archived
                    && prev_status_snapshot.stage != Some(TaskStage::Closed)
                    && !prev_status_snapshot.status.is_terminal()
                {
                    let consecutive_strikes =
                        self.store.count_consecutive_task_crash_strikes(&item.tid);
                    let decision = evaluate_poison_pill_quarantine(
                        false,
                        consecutive_strikes,
                        poison_pill_crash_threshold,
                    );
                    if let Some(reason) = match decision {
                        PoisonPillDecision::QuarantineCrashLoop { strikes } => Some(format!(
                            "poison_pill_crash_loop: {strikes} consecutive task-attributed runtime faults (threshold {poison_pill_crash_threshold})"
                        )),
                        PoisonPillDecision::Healthy | PoisonPillDecision::AlreadyQuarantined => None,
                    } {
                        let record = ha_types::TaskQuarantineRecord {
                            task_id: item.tid.clone(),
                            reason: reason.clone(),
                            crash_strikes: consecutive_strikes,
                            retry_count: prev_status_snapshot.retry_count,
                            previous_status: format!("{:?}", prev_status_snapshot.status),
                            evidence: format!(
                                "taskId={} project={} title={} owner={} strikes={} retryCount={} turnCount={}",
                                item.tid,
                                prev_status_snapshot.project_id.as_deref().unwrap_or("none"),
                                prev_status_snapshot.title,
                                prev_status_snapshot.current_owner.as_deref().unwrap_or("none"),
                                consecutive_strikes,
                                prev_status_snapshot.retry_count,
                                prev_status_snapshot.turn_count,
                            ),
                            quarantined_at: chrono::Utc::now().to_rfc3339(),
                        };
                        if let Err(err) = self.store.append_task_quarantine(&item.tid, &record) {
                            eprintln!(
                                "[ha-runtime][boot_recovery] failed to persist task.quarantined for {}: {err}",
                                item.tid
                            );
                        } else {
                            quarantined_task_ids.insert(item.tid.clone());
                            ha_operators::fsm::task_fsm_op::mark_task_quarantined_failed(&mut item.snap);
                            item.snap.error = Some(ha_types::TaskErrorInfo {
                                code: "poison_pill_quarantined".into(),
                                message: reason.clone(),
                                retryable: false,
                                recovery_class: Some(ha_types::ErrorRecoveryClass::TerminalLogic),
                            });
                            shared_main_with_unfinished_turn.remove(&item.tid);
                            self.broadcast_update(
                                "task.state_anomaly",
                                json!({
                                    "taskId": item.tid,
                                    "reason": "poison_pill_quarantined",
                                    "message": reason,
                                    "quarantine": record,
                                }),
                            );
                            let notify_targets = self.collect_quarantine_notify_targets(&item.snap);
                            for target in notify_targets {
                                let notice = format!(
                                    "[启动自检·任务已隔离] 任务「{}」（{}）因连续 {} 次任务级运行时故障已被隔离为 failed/closed（原因：{}）。请人工复核后决定是否 reopen/resume。",
                                    item.snap.title, item.tid, consecutive_strikes, reason
                                );
                                if let Err(err) = self.send_agent_comm(
                                    "framework-self-check",
                                    &target,
                                    "任务隔离通知",
                                    &notice,
                                ) {
                                    eprintln!(
                                        "[ha-runtime][boot_recovery] send_agent_comm quarantine notice to {target} failed: {err}"
                                    );
                                    self.enqueue_pending_quarantine_notice(&target, "任务隔离通知", &notice);
                                }
                            }
                            eprintln!(
                                "[ha-runtime][boot_recovery] quarantined poison-pill task={} reason={reason}",
                                item.tid
                            );
                            // Plan sees the post-quarantine terminal snapshot (Failed/Closed),
                            // not the pre-restart Running snapshot, so children are settled.
                            pre_stop_snapshots.push(item.snap.clone());
                            hydrated_batch.push((
                                item.tid,
                                item.snap,
                                item.last_patrol_wakeup,
                                item.last_review_wakeup,
                                false,
                                None,
                            ));
                            continue;
                        }
                    }
                }
                if !prev_status_snapshot.archived
                    && prev_status_snapshot.stage != Some(TaskStage::Closed)
                    && !prev_status_snapshot.status.is_terminal()
                {
                    if let Some(ckpt) = crate::turn_loop::context::active_resumed_checkpoint(&item.snap) {
                        if matches!(
                            ha_types::CheckpointVersionCompat::evaluate(ckpt),
                            ha_types::CheckpointVersionCompat::Mismatch { .. }
                        ) {
                            let first_time = self
                                .logged_checkpoint_mismatches
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert((item.tid.clone(), ckpt.checkpoint_id.clone()));
                            if first_time {
                                ckpt_mismatch_count += 1;
                                if ckpt_mismatch_samples.len() < 3 {
                                    ckpt_mismatch_samples.push(item.tid.clone());
                                }
                            }
                        }
                    }
                }
                pre_stop_snapshots.push(prev_status_snapshot);
            }
            hydrated_batch.push((
                item.tid,
                item.snap,
                item.last_patrol_wakeup,
                item.last_review_wakeup,
                is_unsettled_review,
                item.pending_atomic_save,
            ));
        }

        if ckpt_mismatch_count > 0 {
            eprintln!(
                "[ha-runtime][boot_recovery] checkpoint version mismatch on {ckpt_mismatch_count} task(s) (samples: {}); tool schema will reset on resume",
                ckpt_mismatch_samples.join(", ")
            );
        }

        let mut latest_main_by_agent: std::collections::HashMap<String, (TaskStatus, Option<TaskStage>, String)> =
            std::collections::HashMap::new();
        for (_, snap, _, _, _, _) in &hydrated_batch {
            if !snap.archived && snap.parent_task_id.is_none() && snap.subagent_role.is_none() {
                if let Some(ak) = snap.agent_key.as_deref() {
                    if matches!(
                        ha_types::try_parse_agent_role_from_key(ak),
                        Some(ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit)
                    ) {
                        let replace = latest_main_by_agent
                            .get(ak)
                            .is_none_or(|(_, _, prev_ts)| snap.updated_at >= *prev_ts);
                        if replace {
                            latest_main_by_agent.insert(
                                ak.to_string(),
                                (snap.status, snap.stage, snap.updated_at.clone()),
                            );
                        }
                    }
                }
            }
        }
        let mut cleared_stale_review = false;
        {
            let mut sched = self.write_scheduler();
            let mut patrol = self.write_patrol();
            sched.tasks.reserve(hydrated_batch.len());
            for (
                tid,
                snap,
                last_patrol_wakeup,
                last_review_wakeup,
                is_unsettled_review,
                pending_atomic_save,
            ) in hydrated_batch
            {
                if let Some(last_sig) = last_patrol_wakeup {
                    patrol.patrol_woken_parents.insert(tid.clone(), last_sig);
                }
                let current_sig = format!("review:{}:{}", tid, snap.owner_epoch);
                let rev_prefix = format!("review:{tid}:");
                let owner_key = snap.current_owner.as_deref().unwrap_or("");
                let owner_settled_or_stopped =
                    latest_main_by_agent.get(owner_key).is_some_and(|(m_status, m_stage, m_ts)| {
                        *m_status == TaskStatus::Stopped
                            || ((*m_stage == Some(TaskStage::Closed) || m_status.is_terminal())
                                && *m_ts >= snap.updated_at)
                    });
                let journal_for_current = last_review_wakeup
                    .as_ref()
                    .filter(|(sig, _)| !is_unsettled_review || sig == &current_sig);
                let persisted_marker = patrol.patrol_woken_parents.get(&current_sig).cloned();
                let hydration_action = ha_operators::fsm::evaluate_boot_review_wakeup_hydration(
                    ha_operators::fsm::BootReviewWakeupHydrationFacts {
                        is_unsettled_review: is_unsettled_review && !owner_settled_or_stopped,
                        has_persisted_marker: persisted_marker.is_some(),
                        has_journal_marker: journal_for_current.is_some(),
                    },
                );
                if is_unsettled_review {
                    let before_len = patrol.patrol_woken_parents.len();
                    patrol
                        .patrol_woken_parents
                        .retain(|k, _| !k.starts_with(&rev_prefix) || k == &current_sig);
                    if patrol.patrol_woken_parents.len() != before_len {
                        cleared_stale_review = true;
                    }
                }
                match hydration_action {
                    ha_operators::fsm::BootReviewWakeupHydrationAction::KeepMaxAttemptMarker => {
                        let p = persisted_marker.as_deref().unwrap_or("");
                        let (_, j) = journal_for_current.expect("checked has_journal_marker");
                        let merged = ha_operators::fsm::merge_review_wakeup_markers(p, j);
                        if persisted_marker.as_deref() != Some(merged.as_str()) {
                            patrol.patrol_woken_parents.insert(current_sig, merged);
                            cleared_stale_review = true;
                        }
                    }
                    ha_operators::fsm::BootReviewWakeupHydrationAction::SeedFromJournalMarker => {
                        let (sig, marker) = journal_for_current.expect("checked has_journal_marker");
                        if patrol
                            .patrol_woken_parents
                            .get(sig)
                            .map(String::as_str)
                            != Some(marker.as_str())
                        {
                            patrol
                                .patrol_woken_parents
                                .insert(sig.clone(), marker.clone());
                            cleared_stale_review = true;
                        }
                    }
                    ha_operators::fsm::BootReviewWakeupHydrationAction::SeedFromPersistedMarker
                    | ha_operators::fsm::BootReviewWakeupHydrationAction::ClearOrNone => {}
                }
                if let Some(pending) = pending_atomic_save {
                    sched
                        .pending_atomic_checkpoint_saves
                        .insert(tid.clone(), Arc::new(pending));
                }
                sched.tasks.insert(tid, Arc::new(snap));
            }
        }

        if cleared_stale_review {
            self.persist_watchdog_woken_state();
        }
        if skip_recovery {
            return;
        }

        // Restore pre-restart managed async exec jobs before planning orphan/waiting recovery:
        // any job still `Running` died with the old daemon process group and becomes
        // `InterruptedByRestart` so its task receives a clean wake instead of stray Waiting alerts.
        let pending_managed_exec_tids = self.restore_managed_exec_jobs_on_boot();

        // Collect all tasks currently holding a persisted built-in timer so Boot Recovery does not
        // misclassify timer-waiting or managed-exec-waiting tasks as orphan/dying Waiting tasks.
        let mut pending_timer_task_ids: std::collections::HashSet<String> = self
            .read_exec_pool()
            .pending_timers
            .values()
            .filter_map(|tmr| tmr.task_id.clone())
            .collect();
        pending_timer_task_ids.extend(pending_managed_exec_tids);
        match self.pending_timers_table().read_or_default() {
            Ok(items) => {
                for rec in items {
                    if let Some(tid) = rec.task_id {
                        pending_timer_task_ids.insert(tid);
                    }
                }
            }
            Err(err) => {
                eprintln!("[ha-runtime][boot_recovery] read pending-timers failed: {err}");
            }
        }

        // Single-Entry Single-Exit (SESE) Boot Recovery Plan:
        // Compute the deterministic Execution-Authority Conservation plan via pure operator
        // `ha_operators::fsm::resolve_boot_recovery_plan`:
        let (paused_projects, paused_agents): (
            std::collections::HashSet<String>,
            std::collections::HashSet<String>,
        ) = {
            let st = self.read_scheduler();
            (
                st.inference_pause
                    .paused_projects
                    .keys()
                    .cloned()
                    .collect(),
                st.inference_pause.paused_agents.keys().cloned().collect(),
            )
        };
        let paused_task_ids = self.reconcile_pause_state_against_tasks();
        let persisted_tickets_idx = self.load_ticket_ledger_index();
        use ha_operators::subjects::s7_boot_recovery_plan::{
            s7_boot_recovery_plan, BootRecoveryContext, BootRecoveryPlanRequest,
        };
        use pipeline_runtime::ontology::CompositeChip;
        let boot_ctx = BootRecoveryContext {
            tasks: &pre_stop_snapshots,
            tickets: &persisted_tickets_idx.all,
            shared_main_with_unfinished_turn: &shared_main_with_unfinished_turn,
            pending_timer_task_ids: &pending_timer_task_ids,
            paused_projects: &paused_projects,
            paused_agents: &paused_agents,
            paused_task_ids: &paused_task_ids,
        };
        let mut plan = *s7_boot_recovery_plan()
            .run(
                &boot_ctx,
                BootRecoveryPlanRequest {
                    recovery_enabled: !skip_recovery,
                },
            )
            .expect("S7_BOOT_RECOVERY_PLAN must plan boot recovery")
            .0
            .expect("boot recovery is enabled when invoked");

        // Persisted startup gate (paused or user-deferred) must survive daemon restarts:
        // tasks retained in the gate are never auto-resumed until explicitly released.
        let persisted_gate = if skip_recovery {
            None
        } else {
            Self::read_persisted_startup_gate(&self.config.data_root)
                .filter(|g| g.paused || g.deferred || !g.pending_task_ids.is_empty())
        };
        if let Some(gate) = persisted_gate.as_ref() {
            let blocked: std::collections::HashSet<&str> =
                gate.pending_task_ids.iter().map(String::as_str).collect();
            plan.resume_tasks
                .retain(|r| !blocked.contains(r.task_id.as_str()));
        }

        // Prune dead pre-spawned and orphan/parentless child tasks leaf-first on boot.
        if !plan.prune_orphan_children.is_empty() {
            let mut remaining: Vec<String> = plan.prune_orphan_children.clone();
            let max_passes = remaining.len();
            for _ in 0..max_passes {
                let mut next = Vec::new();
                let mut progressed = false;
                for tid in remaining {
                    // Quarantined tasks are terminal dead-letter records, never silently pruned.
                    if quarantined_task_ids.contains(&tid) {
                        continue;
                    }
                    // Inspect persisted WAL status (hitting hot snapshot_cache) rather than the
                    // boot-normalized in-memory `Stopped` snapshot so interrupted `Running`
                    // children of a quarantined parent receive a durable `task.failed` WAL event.
                    let snap = self.store.rebuild_task_snapshot(&tid);
                    let was_unsettled = snap.as_ref().is_some_and(|s| {
                        !s.archived
                            && s.stage != Some(TaskStage::Closed)
                            && !s.status.is_terminal()
                    });
                    if was_unsettled {
                        let parent_id = snap.as_ref().and_then(|s| s.parent_task_id.clone());
                        let reason = match parent_id.as_deref() {
                            Some(pid) if quarantined_task_ids.contains(pid) => {
                                "parent_quarantined"
                            }
                            Some(pid) => match self.store.rebuild_task_snapshot(pid) {
                                Some(parent) if parent.archived => "parent_archived",
                                Some(_) => "parent_not_resumable",
                                None => "parent_missing",
                            },
                            None => "orphan_task_pruned",
                        };
                        let message = format!(
                            "task pruned during boot recovery because {reason}; parent={}",
                            parent_id.as_deref().unwrap_or("none")
                        );
                        let mut fm = BTreeMap::new();
                        fm.insert(
                            "code".into(),
                            Value::String("orphan_parent_unavailable".into()),
                        );
                        fm.insert("message".into(), Value::String(message.clone()));
                        fm.insert("retryable".into(), Value::Bool(false));
                        fm.insert(
                            "recoveryClass".into(),
                            Value::String("terminal_logic".into()),
                        );
                        fm.insert("reason".into(), Value::String(reason.into()));
                        if let Some(pid) = parent_id.as_deref() {
                            fm.insert("parentTaskId".into(), Value::String(pid.into()));
                        }
                        let jpath = self.store.journal_path(&tid);
                        if let Err(err) = self.store.append(&jpath, "task.failed", fm) {
                            eprintln!(
                                "[ha-runtime][boot_recovery] failed to persist prune terminal event for {tid}: {err}"
                            );
                            next.push(tid);
                            continue;
                        }
                        if let Some(snap) = snap.as_ref() {
                            let targets = self.collect_quarantine_notify_targets(snap);
                            for target in targets {
                                let notice = format!(
                                    "[启动自检·子任务已终止] 子任务「{}」（{}）因父任务不可继续（{}）已在启动恢复中终止为 failed/closed。",
                                    snap.title, tid, reason
                                );
                                if let Err(err) = self.send_agent_comm(
                                    "framework-self-check",
                                    &target,
                                    "子任务终止通知",
                                    &notice,
                                ) {
                                    eprintln!(
                                        "[ha-runtime][boot_recovery] prune notice to {target} failed: {err}"
                                    );
                                    self.enqueue_pending_quarantine_notice(
                                        &target,
                                        "子任务终止通知",
                                        &notice,
                                    );
                                }
                            }
                            self.broadcast_update(
                                "task.state_anomaly",
                                json!({
                                    "taskId": tid,
                                    "reason": reason,
                                    "message": message,
                                    "currentStatus": "failed",
                                }),
                            );
                        }
                        if let Some(fresh) = self.store.rebuild_task_snapshot(&tid) {
                            let mut sched = self.write_scheduler();
                            sched.tasks.insert(tid.clone(), Arc::new(fresh));
                        }
                        self.bump_tasks_version();
                        // Keep the terminal failed task + WAL as an audit trail and refresh the
                        // in-memory snapshot immediately so APIs/projections reflect Failed/Closed.
                        continue;
                    }
                    if self.remove_task_entry(&tid) {
                        progressed = true;
                    } else {
                        next.push(tid);
                    }
                }
                remaining = next;
                if !progressed || remaining.is_empty() {
                    break;
                }
            }
        }

        // Dynamic Runtime Topology Enumeration & Re-Attachment BEFORE queue drain & reconciliation.
        let resuming_ids: std::collections::HashSet<String> = plan
            .resume_tasks
            .iter()
            .map(|r| r.task_id.clone())
            .collect();
        drop(self.rehydrate_runtime_topology(&resuming_ids));

        // Planned OTA Restart vs Crash-Loop Storm Gate (marker consumed once before task hydration):
        let has_boot_work = !plan.resume_tasks.is_empty() || !plan.wake_holders.is_empty();
        // Planned OTA restarts or idle/no-work startups must not accumulate storm history.
        let recent_restarts = if is_planned_restart || !has_boot_work {
            0
        } else {
            self.record_and_count_recent_startups(startup_storm_window_secs)
        };
        let storm_gate_decision = ha_operators::fsm::boot_fsm_op::evaluate_startup_storm_gate(
            is_planned_restart,
            recent_restarts,
            startup_storm_threshold,
            has_boot_work,
        );
        if storm_gate_decision
            == ha_operators::fsm::boot_fsm_op::StartupStormGateDecision::TriggerGatePause
        {
            let pending_ids: Vec<String> = plan
                .resume_tasks
                .iter()
                .map(|r| r.task_id.clone())
                .collect();
            let reason = format!(
                "检测到 {} 分钟内连续非计划重启 {} 次，为防止崩溃循环造成无效推理，已暂停自动推理（待恢复任务 {} 个，待唤醒持票节点 {} 个）。请确认是否继续推理？",
                startup_storm_window_secs / 60,
                recent_restarts,
                pending_ids.len(),
                plan.wake_holders.len()
            );
            let pending_wake_holders: Vec<PendingWakeHolder> = plan
                .wake_holders
                .iter()
                .map(PendingWakeHolder::from)
                .collect();
            let gate_state = StartupInferenceGateState {
                    paused: true,
                    deferred: false,
                    recent_restarts,
                    window_minutes: (startup_storm_window_secs / 60) as u64,
                    pending_task_ids: pending_ids,
                    pending_wake_holders,
                    reason: Some(reason),
                    triggered_at: Some(chrono::Utc::now().to_rfc3339()),
                };
                {
                    let mut st = self.write_scheduler();
                    st.startup_inference_gate = gate_state.clone();
                }
                self.persist_startup_inference_gate(&gate_state);
        } else if let Some(prev_gate) = persisted_gate {
            let mut pending_ids = prev_gate.pending_task_ids.clone();
            for r in &plan.resume_tasks {
                if !pending_ids.iter().any(|id| id == &r.task_id) {
                    pending_ids.push(r.task_id.clone());
                }
            }
            let mut pending_wake_holders = prev_gate.pending_wake_holders.clone();
            for wh in &plan.wake_holders {
                let converted = PendingWakeHolder::from(wh);
                if !pending_wake_holders
                    .iter()
                    .any(|existing| existing.holder == converted.holder)
                {
                    pending_wake_holders.push(converted);
                }
            }
            let gate_state = StartupInferenceGateState {
                paused: prev_gate.paused,
                deferred: prev_gate.deferred || !prev_gate.paused,
                recent_restarts: prev_gate.recent_restarts.max(recent_restarts),
                window_minutes: prev_gate.window_minutes,
                pending_task_ids: pending_ids,
                pending_wake_holders,
                reason: prev_gate.reason.or_else(|| {
                    Some("startup inference gate deferred by human decision".into())
                }),
                triggered_at: prev_gate.triggered_at,
            };
            {
                let mut st = self.write_scheduler();
                st.startup_inference_gate = gate_state.clone();
            }
            self.persist_startup_inference_gate(&gate_state);
        } else {
            let mut enqueued_any = false;
            // Phase 1: Enqueue all in-place resumed tasks BEFORE draining so DAG `depends_on`
            // edges between recovered tasks never observe a sibling as `Stopped`.
            for r in &plan.resume_tasks {
                let notice = format!(
                    "[启动自检·唤醒当前责任人] 任务「{}」（{}）重启前持久化状态为 {:?}，当前责任人为 {}（尚未交回或关闭）。框架已自动唤醒当前责任人继续处理并交回结果。",
                    r.title, r.task_id, r.prev_status, r.holder
                );
                if let Err(err) = self.send_agent_comm(
                    "framework-self-check",
                    &r.holder,
                    "启动自检：唤醒当前责任人",
                    &notice,
                ) {
                    eprintln!("[ha-runtime][boot_recovery] send_agent_comm to {} failed: {err}", r.holder);
                }
                if let Some(ref creator) = r.creator_id {
                    if creator != &r.holder {
                        if let Err(err) = self.send_agent_comm(
                            "framework-self-check",
                            creator,
                            "启动自检：已唤醒执行责任人",
                            &notice,
                        ) {
                            eprintln!("[ha-runtime][boot_recovery] send_agent_comm to {creator} failed: {err}");
                        }
                    }
                }
                self.broadcast_update(
                    "task.state_anomaly",
                    json!({
                        "taskId": r.task_id,
                        "currentOwner": r.holder,
                        "previousStatus": format!("{:?}", r.prev_status),
                        "currentStatus": "queued",
                        "reason": "server_restart_wake_current_owner",
                    }),
                );
                if self.enqueue_without_drain(&r.task_id).unwrap_or(false) {
                    enqueued_any = true;
                }
            }

            // Phase 2: ReadyForReview Handoff & Dying-Waiting Inspection Recovery.
            // Strictly at most ONE merged wakeup per holder agent (Zero-Storm Guarantee).
            let wake_holders: Vec<PendingWakeHolder> = plan
                .wake_holders
                .iter()
                .map(PendingWakeHolder::from)
                .collect();
            if self.execute_boot_wake_holders(&wake_holders) {
                enqueued_any = true;
            }

            // Phase 3: Flush restart-interrupted managed exec notices, then single unified queue drain.
            if self.flush_recovered_managed_exec_deliveries(false) {
                enqueued_any = true;
            }
            if enqueued_any {
                self.drain_queue();
            }
        }
        // Single-Owner Boot Reconciliation:
        drop(self.reconcile_global_ticket_and_bug_states());
        let _reclaimed = self.reclaim_stale_claimed_inbox_items();
    }

    pub(crate) fn collect_quarantine_notify_targets(&self, snap: &ha_types::TaskSnapshot) -> Vec<String> {
        let mut targets: Vec<String> = Vec::new();
        let mut push_unique = |candidate: Option<&str>| {
            if let Some(target) = candidate.map(str::trim).filter(|t| !t.is_empty()) {
                if !targets.iter().any(|t| t == target) {
                    targets.push(target.to_string());
                }
            }
        };
        push_unique(snap.current_owner.as_deref());
        push_unique(snap.creator_id.as_deref());
        if let Some(parent_id) = snap.parent_task_id.as_deref() {
            let parent_snap = self
                .read_scheduler()
                .tasks
                .get(parent_id)
                .map(|s| s.as_ref().clone())
                .or_else(|| self.store.rebuild_task_snapshot(parent_id));
            if let Some(parent) = parent_snap {
                push_unique(parent.current_owner.as_deref());
                push_unique(parent.creator_id.as_deref());
            }
        }
        if let Some(project_id) = snap.project_id.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            push_unique(Some(&format!("{project_id}:explicit")));
        }
        targets
    }

    pub(crate) fn enqueue_pending_quarantine_notice(&self, target: &str, title: &str, body: &str) {
        let path = self.config.data_root.join("quarantine-notices.json");
        let mut pending: Vec<PendingQuarantineNotice> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        pending.push(PendingQuarantineNotice {
            target: target.to_string(),
            title: title.to_string(),
            body: body.to_string(),
        });
        if let Err(err) = ha_store::write_json_document(&path, &pending) {
            eprintln!("[ha-runtime][boot_recovery] persist quarantine-notices.json failed: {err}");
        }
    }

    fn replay_pending_quarantine_notices(&self) {
        let path = self.config.data_root.join("quarantine-notices.json");
        let pending: Vec<PendingQuarantineNotice> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        if pending.is_empty() {
            return;
        }
        let mut remaining = Vec::new();
        for notice in pending {
            if let Err(err) = self.send_agent_comm(
                "framework-self-check",
                &notice.target,
                &notice.title,
                &notice.body,
            ) {
                eprintln!(
                    "[ha-runtime][boot_recovery] replay quarantine notice to {} failed: {err}",
                    notice.target
                );
                remaining.push(notice);
            }
        }
        if remaining.is_empty() {
            if let Err(err) = ha_store::remove_file_if_exists(&path) {
                eprintln!("[ha-runtime][boot_recovery] remove quarantine-notices.json failed: {err}");
            }
        } else if let Err(err) = ha_store::write_json_document(&path, &remaining) {
            eprintln!("[ha-runtime][boot_recovery] rewrite quarantine-notices.json failed: {err}");
        }
    }

    fn read_persisted_startup_gate(data_root: &std::path::Path) -> Option<StartupInferenceGateState> {
        let path = data_root.join("startup-inference-gate.json");
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<StartupInferenceGateState>(&raw).ok())
    }

    fn persist_startup_inference_gate(&self, gate: &StartupInferenceGateState) {
        let path = self.config.data_root.join("startup-inference-gate.json");
        let blocking = gate.paused || gate.deferred || !gate.pending_task_ids.is_empty();
        if blocking {
            if let Err(err) = ha_store::write_json_document(&path, gate) {
                eprintln!("[ha-runtime] persist startup-inference-gate.json failed: {err}");
            }
        } else if let Err(err) = ha_store::remove_file_if_exists(&path) {
            eprintln!("[ha-runtime] remove startup-inference-gate.json failed: {err}");
        }
    }

    fn record_and_count_recent_startups(&self, window_secs: i64) -> usize {
        let path = self.config.data_root.join("startup-history.json");
        let now = chrono::Utc::now().timestamp();
        let mut timestamps: Vec<i64> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<i64>>(&raw).ok())
            .unwrap_or_default();
        timestamps.retain(|ts| now - *ts <= window_secs);
        timestamps.push(now);
        if let Err(e) = ha_store::write_json_document(&path, &timestamps) {
            eprintln!("[ha-runtime] persist startup-history.json failed: {e}");
        }
        timestamps.len()
    }

    pub fn get_startup_inference_gate(&self) -> StartupInferenceGateState {
        self.read_scheduler()
            .startup_inference_gate
            .clone()
    }

    fn execute_boot_wake_holders(
        self: &Arc<Self>,
        wake_holders: &[PendingWakeHolder],
    ) -> bool {
        let mut enqueued_any = false;
        for wh in wake_holders {
            let mut active_items: Vec<(&PendingWakeupItem, Option<&str>, Option<&str>)> =
                Vec::with_capacity(wh.items.len());
            for item in &wh.items {
                let (ref_task_id, ref_ticket_id) =
                    ha_operators::fsm::extract_inbox_ref_ids_from_dedupe_key(Some(&item.dedupe_key));
                if let Some(ref_tid) = ref_task_id {
                    if self.store.has_task_quarantine(ref_tid).is_some() {
                        continue;
                    }
                }
                active_items.push((item, ref_task_id, ref_ticket_id));
            }
            if active_items.is_empty() {
                continue;
            }
            let mut lines = Vec::with_capacity(active_items.len() + 2);
            lines.push(format!(
                "[重启恢复·未结案交接与待核查任务] 服务已完成重启，你名下仍有 {} 项未结案交接或卡滞事项等待处理：",
                active_items.len()
            ));
            for (idx, (item, ref_task_id, ref_ticket_id)) in active_items.iter().enumerate() {
                if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                    target_agent_key: wh.holder.clone(),
                    project_id: item.project_id.clone().or_else(|| wh.project_id.clone()),
                    category: item.category,
                    priority: ha_types::InboxPriority::P1,
                    title: item.inbox_title.clone(),
                    summary: item.summary.clone(),
                    source: "boot-authority-recovery".into(),
                    dedupe_key: Some(item.dedupe_key.clone()),
                    ref_task_id: ref_task_id.map(str::to_string),
                    ref_ticket_id: ref_ticket_id.map(str::to_string),
                }) {
                    eprintln!(
                        "[ha-runtime][boot] failed to enqueue boot recovery inbox item for {} ({}): {err}",
                        wh.holder, item.dedupe_key
                    );
                }
                lines.push(format!("{}. {} — {}", idx + 1, item.inbox_title, item.summary));
            }
            lines.push("请基于当前持久化状态逐项核查后自主决定：继续执行（task.resume）、正式关闭（task.close）或向用户询问（ask.user）。".to_string());
            let wakeup_msg = lines.join("\n");
            let mut item_keys: Vec<&str> = active_items
                .iter()
                .map(|(i, _, _)| i.dedupe_key.as_str())
                .collect();
            item_keys.sort_unstable();
            item_keys.dedup();
            let boot_delivery_id = format!("boot-recovery:{}:{}", wh.holder, item_keys.join(","));
            if self.wake_idle_ticket_holder_for_delivery(
                &wh.holder,
                wh.project_id.as_deref(),
                "boot_authority_recovery",
                &wakeup_msg,
                Some(&boot_delivery_id),
            ) {
                enqueued_any = true;
            }
        }
        enqueued_any
    }

    /// Resolve the single global startup restart-storm inference gate (works for both headless API & UI modal).
    pub fn resolve_startup_inference_gate(
        self: &Arc<Self>,
        allow_inference: bool,
    ) -> StartupInferenceGateState {
        let (pending_ids, pending_wake_holders) = {
            let mut st = self.write_scheduler();
            if !st.startup_inference_gate.paused
                && !st.startup_inference_gate.deferred
                && st.startup_inference_gate.pending_task_ids.is_empty()
            {
                return st.startup_inference_gate.clone();
            }
            if !allow_inference {
                // Human declined inference for now: retain pending tasks durably so a later
                // resolve(true) (even after another restart) can still resume them.
                st.startup_inference_gate.deferred = true;
                st.startup_inference_gate.paused = false;
                st.startup_inference_gate.reason = st
                    .startup_inference_gate
                    .reason
                    .clone()
                    .or_else(|| Some("startup inference deferred by human decision".into()));
                let deferred_state = st.startup_inference_gate.clone();
                drop(st);
                self.persist_startup_inference_gate(&deferred_state);
                self.broadcast_update("runtime.startup_gate_updated", json!(deferred_state));
                return deferred_state;
            }
            let ids = std::mem::take(&mut st.startup_inference_gate.pending_task_ids);
            let wake_holders = std::mem::take(&mut st.startup_inference_gate.pending_wake_holders);
            st.startup_inference_gate.paused = false;
            st.startup_inference_gate.deferred = false;
            st.startup_inference_gate.reason = None;
            st.startup_inference_gate.triggered_at = None;
            let cleared_state = st.startup_inference_gate.clone();
            drop(st);
            self.persist_startup_inference_gate(&cleared_state);
            (ids, wake_holders)
        };
        let path = self.config.data_root.join("startup-history.json");
        if let Err(e) = ha_store::write_json_document(&path, &vec![chrono::Utc::now().timestamp()]) {
            eprintln!("[ha-runtime] reset startup-history.json failed: {e}");
        }
        if allow_inference {
            let rt = Arc::clone(self);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let mut enqueued_any = false;
                    for tid in pending_ids {
                        if rt.store.has_task_quarantine(&tid).is_some() {
                            continue;
                        }
                        match rt.enqueue_without_drain(&tid) {
                            Ok(true) => enqueued_any = true,
                            Ok(false) => {}
                            Err(err) => {
                                eprintln!(
                                    "[ha-runtime][boot] failed to enqueue pending task {tid} after startup gate release: {err}"
                                );
                            }
                        }
                    }
                    if rt.execute_boot_wake_holders(&pending_wake_holders) {
                        enqueued_any = true;
                    }
                    if rt.flush_recovered_managed_exec_deliveries(false) {
                        enqueued_any = true;
                    }
                    if enqueued_any {
                        rt.drain_queue();
                    }
                    rt.check_boot_projects().await;
                });
            } else {
                let mut enqueued_any = false;
                for tid in pending_ids {
                    if self.store.has_task_quarantine(&tid).is_some() {
                        continue;
                    }
                    match self.enqueue_without_drain(&tid) {
                        Ok(true) => enqueued_any = true,
                        Ok(false) => {}
                        Err(err) => {
                            eprintln!(
                                "[ha-runtime][boot] failed to enqueue pending task {tid} after startup gate release: {err}"
                            );
                        }
                    }
                }
                if self.execute_boot_wake_holders(&pending_wake_holders) {
                    enqueued_any = true;
                }
                if self.flush_recovered_managed_exec_deliveries(false) {
                    enqueued_any = true;
                }
                if enqueued_any {
                    self.drain_queue();
                }
            }
        }
        let updated = self.get_startup_inference_gate();
        self.broadcast_update("runtime.startup_gate_updated", json!(updated));
        updated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluate_poison_pill_decision_thresholds_and_streak_reset() {
        assert_eq!(
            evaluate_poison_pill_quarantine(false, 2, 3),
            PoisonPillDecision::Healthy
        );
        assert_eq!(
            evaluate_poison_pill_quarantine(false, 3, 3),
            PoisonPillDecision::QuarantineCrashLoop { strikes: 3 }
        );
        assert_eq!(
            evaluate_poison_pill_quarantine(false, 0, 3),
            PoisonPillDecision::Healthy
        );
        assert_eq!(
            evaluate_poison_pill_quarantine(true, 5, 3),
            PoisonPillDecision::AlreadyQuarantined
        );
    }

    #[test]
    fn wakeup_relay_task_id_is_bounded_under_255_bytes_for_many_dedupe_keys() {
        let short_id = format_wakeup_relay_task_id("boot-recovery:proj:t1");
        assert!(short_id.starts_with("task-wakeup-"));
        assert!(short_id.len() < 255);
        assert_eq!(short_id, format_wakeup_relay_task_id("boot-recovery:proj:t1"));

        let many_keys = (0..40)
            .map(|i| format!("boot-item-task-1234567890-{i:02}"))
            .collect::<Vec<_>>()
            .join(",");
        let long_event_id_a = format!("boot-recovery:proj:explicit:{many_keys},tail-a");
        let long_event_id_b = format!("boot-recovery:proj:explicit:{many_keys},tail-b");
        let id_a = format_wakeup_relay_task_id(&long_event_id_a);
        let id_b = format_wakeup_relay_task_id(&long_event_id_b);

        assert!(
            id_a.len() < 255,
            "wakeup relay id len {} must stay well under 255 bytes",
            id_a.len()
        );
        assert_eq!(id_a, format_wakeup_relay_task_id(&long_event_id_a));
        assert_ne!(id_a, id_b, "distinct long dedupe sets must not collide");
    }
}

