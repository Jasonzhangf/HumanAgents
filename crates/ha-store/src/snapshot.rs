// @chip:circuit-pure
// @evolution:slow-bedrock
use crate::JsonlStore;
use ha_types::{
    ApprovalResolution, CheckpointData, DeliveryOutcome, ImageAttachment, JournalEntry,
    PlanStep, PlanStepStatus, SubagentRole, TaskAuthorityRole, TaskErrorInfo, TaskJournalStatusFacts,
    TaskJournalStatusTrigger, TaskParticipant, TaskSnapshot, TaskStage, TaskStatus,
};
use serde::Deserialize;
use pipeline_runtime::operators::mux;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;

fn when(cond: bool, f: impl FnOnce()) {
    mux::mux2_lazy(cond, (), |_| f(), |_| ());
}

fn on_some<T>(value: Option<T>, f: impl FnOnce(T)) {
    mux::mux_opt_lazy(value, f, || ());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OwnedMapJournalKind {
    Checkpoint,
    ReviewReceipt,
}

// @table:protocols id=ha_store.owned_map_journal_kind object=OwnedMapJournalKind module=snapshot direction=inbound protocol=owned-map-journal-kind
const OWNED_MAP_JOURNAL_KIND_TABLE: &[(&str, OwnedMapJournalKind)] = &[
    ("checkpoint", OwnedMapJournalKind::Checkpoint),
    ("review.receipt", OwnedMapJournalKind::ReviewReceipt),
];

/// Applies the shared journal-status decision table to the snapshot.
/// The target status always comes from `ha_types::TASK_JOURNAL_STATUS_TABLE`.
fn apply_journal_status(s: &mut TaskSnapshot, facts: TaskJournalStatusFacts) -> bool {
    let next = ha_types::derive_task_journal_status(facts);
    let changed = next.is_some();
    on_some(next, |next| s.status = next);
    changed
}

#[derive(Default)]
struct LightJournalDataMeta {
    owner_epoch: Option<u64>,
    resume_checkpoint_id: Option<String>,
    last_board_seq: Option<u64>,
    wake_on_board: Option<String>,
}

fn de_lenient_u64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    struct Vis;
    impl<'de> serde::de::Visitor<'de> for Vis {
        type Value = Option<u64>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("any json value")
        }
        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
            Ok(u64::try_from(v).ok())
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    d.deserialize_any(Vis)
}

fn de_lenient_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    struct Vis;
    impl<'de> serde::de::Visitor<'de> for Vis {
        type Value = Option<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("any json value")
        }
        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(v.to_string()))
        }
        fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    d.deserialize_any(Vis)
}

impl<'de> Deserialize<'de> for LightJournalDataMeta {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Helper {
            #[serde(default, deserialize_with = "de_lenient_u64")]
            owner_epoch: Option<u64>,
            #[serde(default, deserialize_with = "de_lenient_string")]
            resume_checkpoint_id: Option<String>,
            #[serde(default, deserialize_with = "de_lenient_u64")]
            last_board_seq: Option<u64>,
            #[serde(default, deserialize_with = "de_lenient_string")]
            wake_on_board: Option<String>,
        }
        let h = Helper::deserialize(deserializer)?;
        Ok(Self {
            owner_epoch: h.owner_epoch,
            resume_checkpoint_id: h.resume_checkpoint_id,
            last_board_seq: h.last_board_seq,
            wake_on_board: h.wake_on_board,
        })
    }
}

#[derive(Deserialize)]
struct LightJournalLine<'a> {
    #[serde(borrow)]
    ts: Cow<'a, str>,
    #[serde(borrow)]
    kind: Cow<'a, str>,
    data: LightJournalDataMeta,
}

#[derive(Clone)]
pub(crate) struct CachedTaskSnapshotAcc {
    pub dev: u64,
    pub ino: u64,
    pub committed_offset: u64,
    pub acc: TaskSnapshotAcc,
}

#[derive(Clone)]
pub(crate) struct TaskSnapshotAcc {
    has_any: bool,
    has_created: bool,
    has_started: bool,
    last_patrol_wakeup: Option<String>,
    last_review_wakeup: Option<(String, String)>,
    participant_map: BTreeMap<String, TaskParticipant>,
    pending_verification_cmds: BTreeMap<String, String>,
    uncheckpointed_delivery_write: bool,
    snap: TaskSnapshot,
}

impl TaskSnapshotAcc {
    fn new(task_id: &str) -> Self {
        Self {
            has_any: false,
            has_created: false,
            has_started: false,
            last_patrol_wakeup: None,
            last_review_wakeup: None,
            participant_map: BTreeMap::new(),
            pending_verification_cmds: BTreeMap::new(),
            uncheckpointed_delivery_write: false,
            snap: TaskSnapshot {
                task_id: task_id.to_string(),
                title: task_id.to_string(),
                directive: String::new(),
                goal_patches: Vec::new(),
                active_goal_patch_seq: 0,
                project_id: None,
                parent_task_id: None,
                origin_task_id: None,
                ticket_id: None,
                bug_ids: Vec::new(),
                canonical_dispatch_kind: None,
                delivery_outcome: None,
                delivery_version: 0,
                requires_manager_acceptance: false,
                accounted_delivery_sources: Vec::new(),
                consumed_delivery_ids: Vec::new(),
                creator_id: None,
                manager_id: None,
                leader_agent_key: None,
                current_owner: None,
                proxy_agent: None,
                owner_epoch: 0,
                stage: None,
                resume_checkpoint_id: None,
                participants: Vec::new(),
                progress_note: None,
                closed_by: None,
                closed_at: None,
                requires_creator_close: false,
                subagent_role: None,
                interactive_mode: None,
                task_kind: None,
                task_category: ha_types::TaskCategory::Standard,
                dispatch_purpose: None,
                provider_id: None,
                model_override: None,
                provider_override_pinned: false,
                depends_on: Vec::new(),
                parent_wake_policy: None,
                dependency_requirements: BTreeMap::new(),
                accepted_delivery_event_id: None,
                accepted_delivery_version: None,
                manager_rejection_reason: None,
                write_scope: Vec::new(),
                enabled_mcp_servers: Vec::new(),
                images: Vec::new(),
                agent_key: None,
                session_id: None,
                workspace_cwd: None,
                status: TaskStatus::Created,
                output: String::new(),
                turn_count: 0,
                retry_count: 0,
                created_at: String::new(),
                updated_at: String::new(),
                checkpoint: None,
                checkpoints: Vec::new(),
                active_checkpoint_id: None,
                branch_epoch: 0,
                parent_branch_epoch: None,
                memory_scanned_at: None,
                memory_audit_source_task_ids: Vec::new(),
                error: None,
                waiting_question: None,
                executor_notice: None,
                pending_ask: None,
                pending_approval: None,
                archived: false,
                plan_steps: Vec::new(),
                review_receipts: Vec::new(),
                approved_extra_paths: Vec::new(),
                last_input_is_human_origin: false,
                last_board_seq: None,
                wake_on_board: None,
                changed_files: Vec::new(),
                latest_verification: None,
                prose_updates: Vec::new(),
            },
        }
    }

    fn apply_common_meta(
        &mut self,
        ts: &str,
        owner_epoch: Option<u64>,
        resume_checkpoint_id: Option<&str>,
        last_board_seq: Option<u64>,
        wake_on_board: Option<&str>,
    ) {
        when(!self.has_any, || {
            self.has_any = true;
            self.snap.created_at = ts.to_string();
        });
        self.snap.updated_at.clear();
        self.snap.updated_at.push_str(ts);
        on_some(
            owner_epoch.filter(|ep| *ep >= self.snap.owner_epoch),
            |ep| self.snap.owner_epoch = ep,
        );
        on_some(
            resume_checkpoint_id.filter(|s| !s.is_empty()),
            |rcid| self.snap.resume_checkpoint_id = Some(rcid.to_string()),
        );
        on_some(last_board_seq, |bseq| {
            self.snap.last_board_seq = Some(
                self.snap
                    .last_board_seq
                    .map_or(bseq, |prev| prev.max(bseq)),
            );
        });
        on_some(
            wake_on_board
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty()),
            |wake_on| self.snap.wake_on_board = Some(wake_on),
        );
    }

    fn apply_light_meta(&mut self, meta: &LightJournalLine<'_>) {
        self.apply_common_meta(
            meta.ts.as_ref(),
            meta.data.owner_epoch,
            meta.data.resume_checkpoint_id.as_deref(),
            meta.data.last_board_seq,
            meta.data.wake_on_board.as_deref(),
        );
    }

    fn apply_entry(&mut self, entry: &JournalEntry) {
        let d = &entry.data;
        self.apply_common_meta(
            &entry.ts,
            d.get("ownerEpoch").and_then(Value::as_u64),
            d.get("resumeCheckpointId").and_then(Value::as_str),
            d.get("lastBoardSeq").and_then(Value::as_u64),
            d.get("wakeOnBoard").and_then(Value::as_str),
        );
        on_some(
            appsdk_table_engine::find_rule(TASK_JOURNAL_REDUCER_TABLE, |r| {
                r.0 == entry.kind.as_str()
            })
            .expect("TASK_JOURNAL_REDUCER_TABLE must be conflict-free"),
            |row| (row.1)(self, entry),
        );
    }

    fn apply_entry_owned(&mut self, mut entry: JournalEntry) {
        let owned_kind = appsdk_table_engine::find_rule(OWNED_MAP_JOURNAL_KIND_TABLE, |r| {
            r.0 == entry.kind.as_str()
        })
        .expect("OWNED_MAP_JOURNAL_KIND_TABLE must be conflict-free")
        .map(|r| r.1);
        let map_kind = owned_kind.is_some();
        when(map_kind, || {
            let d = &entry.data;
            self.apply_common_meta(
                &entry.ts,
                d.get("ownerEpoch").and_then(Value::as_u64),
                d.get("resumeCheckpointId").and_then(Value::as_str),
                d.get("lastBoardSeq").and_then(Value::as_u64),
                d.get("wakeOnBoard").and_then(Value::as_str),
            );
            let data = std::mem::take(&mut entry.data);
            let is_checkpoint = owned_kind == Some(OwnedMapJournalKind::Checkpoint);
            let checkpoint_data = data.clone();
            when(is_checkpoint, || {
                reduce_checkpoint_from_map(self, &entry.ts, checkpoint_data)
            });
            when(!is_checkpoint, || {
                reduce_review_receipt_from_map(self, data)
            });
        });
        when(!map_kind, || self.apply_entry(&entry));
    }

    fn into_output(mut self) -> Option<(TaskSnapshot, Option<String>, Option<(String, String)>)> {
        let Some(()) = (!(!self.has_any || !self.has_created)).then_some(()) else {
            return None;
        };
        let is_terminal =
            self.snap.stage == Some(TaskStage::Closed) || self.snap.status.is_terminal();
        when(is_terminal, || {
            reconcile_snapshot_plan_steps_on_terminal(
                &mut self.snap.plan_steps,
                self.snap.status == TaskStatus::Succeeded,
            );
        });
        self.snap.participants = self.participant_map.into_values().collect();
        Some((self.snap, self.last_patrol_wakeup, self.last_review_wakeup))
    }
}

fn str_field(d: &BTreeMap<String, Value>, k: &str) -> Option<String> {
    d.get(k).and_then(Value::as_str).map(ToString::to_string)
}

fn str_vec_field(d: &BTreeMap<String, Value>, k: &str) -> Option<Vec<String>> {
    d.get(k).and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(|v| v.as_str().map(ToString::to_string))
            .collect()
    })
}

fn merge_unique_bug_ids(dst: &mut Vec<String>, incoming: Vec<String>) {
    for bid in incoming {
        let trimmed = bid.trim();
        when(
            !trimmed.is_empty() && !dst.iter().any(|x| x.eq_ignore_ascii_case(trimmed)),
            || dst.push(trimmed.to_string()),
        );
    }
}

fn record_consumed_delivery_id(list: &mut Vec<String>, raw_id: &str) {
    let clean = raw_id.trim();
    when(!clean.is_empty() && !list.iter().any(|x| x == clean), || {
        list.push(clean.to_string())
    });
}

fn record_accounted_delivery_source(snap: &mut TaskSnapshot, raw_token: &str) -> bool {
    let clean = raw_token.trim();
    let skip = clean.is_empty() || snap.accounted_delivery_sources.iter().any(|x| x == clean);
    mux::mux2_lazy(
        skip,
        (),
        |_| false,
        |_| {
            snap.accounted_delivery_sources.push(clean.to_string());
            snap.delivery_version = snap.delivery_version.saturating_add(1);
            true
        },
    )
}

fn parse_stage(s: &str) -> Option<TaskStage> {
    serde_json::from_value(Value::String(s.to_string())).ok()
}

fn clear_wait_and_approval(snap: &mut TaskSnapshot) {
    snap.waiting_question = None;
    snap.pending_ask = None;
    snap.pending_approval = None;
}

fn reduce_patrol_wakeup(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    on_some(str_field(&entry.data, "signature"), |sig| {
        acc.last_patrol_wakeup = Some(sig)
    });
}

fn reduce_review_wakeup(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    on_some(str_field(&entry.data, "signature"), |sig| {
        let attempt = entry
            .data
            .get("attempt")
            .and_then(|v| v.as_u64())
            .map(|v| v.max(1) as u32)
            .unwrap_or(1);
        let ts = chrono::DateTime::parse_from_rfc3339(&entry.ts)
            .map(|dt| dt.timestamp())
            .unwrap_or(0);
        let marker = format!("woken:{attempt}:{ts}");
        acc.last_review_wakeup = Some((sig, marker));
    });
}

fn reduce_created(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    acc.has_created = true;
    let d = &entry.data;
    let s = &mut acc.snap;
    on_some(str_field(d, "title"), |v| s.title = v);
    on_some(str_field(d, "directive"), |v| s.directive = v);
    on_some(str_field(d, "agentKey"), |v| s.agent_key = Some(v));
    on_some(
        str_field(d, "sessionId").filter(|x| !x.trim().is_empty()),
        |v| s.session_id = Some(v),
    );
    on_some(str_field(d, "workspaceCwd"), |v| s.workspace_cwd = Some(v));
    on_some(str_field(d, "projectId"), |v| s.project_id = Some(v));
    on_some(str_field(d, "parentTaskId"), |v| s.parent_task_id = Some(v));
    on_some(str_field(d, "originTaskId"), |v| s.origin_task_id = Some(v));
    on_some(str_field(d, "ticketId"), |v| s.ticket_id = Some(v));
    on_some(str_vec_field(d, "bugIds"), |arr| {
        merge_unique_bug_ids(&mut s.bug_ids, arr)
    });
    on_some(
        str_field(d, "canonicalDispatchKind").filter(|x| !x.trim().is_empty()),
        |ck| s.canonical_dispatch_kind = Some(ck),
    );
    on_some(str_field(d, "deliveryEventId"), |eid| {
        record_consumed_delivery_id(&mut s.consumed_delivery_ids, &eid)
    });
    on_some(str_field(d, "creatorId"), |v| s.creator_id = Some(v));
    on_some(str_field(d, "managerId"), |v| s.manager_id = Some(v));
    on_some(
        str_field(d, "leaderAgentKey").filter(|x| !x.trim().is_empty()),
        |v| s.leader_agent_key = Some(v),
    );
    let dep_reqs = |d: &BTreeMap<String, Value>| {
        d.get("dependencyRequirements")
            .and_then(Value::as_object)
            .map(|requirements| {
                requirements
                    .iter()
                    .filter_map(|(task_id, raw)| {
                        serde_json::from_value::<ha_types::DependencyRequirement>(raw.clone())
                            .ok()
                            .map(|requirement| (task_id.clone(), requirement))
                    })
                    .collect()
            })
    };
    on_some(dep_reqs(d), |requirements: std::collections::BTreeMap<_, _>| {
        s.dependency_requirements = requirements
    });
    let owner_field = str_field(d, "currentOwner");
    let has_owner_field = owner_field.is_some();
    on_some(owner_field, |v| s.current_owner = Some(v));
    when(!has_owner_field && s.current_owner.is_none(), || {
        s.current_owner = s.agent_key.clone()
    });
    on_some(d.get("requiresCreatorClose").and_then(Value::as_bool), |b| {
        s.requires_creator_close = b
    });
    on_some(
        d.get("subagentRole")
            .and_then(|v| serde_json::from_value::<SubagentRole>(v.clone()).ok()),
        |v| s.subagent_role = Some(v),
    );
    on_some(
        d.get("interactiveMode")
            .and_then(Value::as_str)
            .and_then(ha_types::InteractiveMode::parse_loose),
        |v| s.interactive_mode = Some(v),
    );
    on_some(
        d.get("taskKind")
            .and_then(Value::as_str)
            .and_then(ha_types::TaskKind::parse_loose),
        |tk| s.task_kind = Some(tk),
    );
    let design_fallback = s
        .agent_key
        .as_deref()
        .is_some_and(ha_types::is_design_agent_key)
        || s.manager_id
            .as_deref()
            .is_some_and(ha_types::is_design_agent_key);
    let parsed_category = d
        .get("taskCategory")
        .and_then(Value::as_str)
        .and_then(ha_types::TaskCategory::parse_loose);
    s.task_category = parsed_category.unwrap_or_else(|| {
        mux::mux2(design_fallback, ha_types::TaskCategory::DesignMember, s.task_category)
    });
    on_some(
        d.get("dispatchPurpose")
            .and_then(|v| serde_json::from_value::<ha_types::DispatchPurpose>(v.clone()).ok()),
        |dp| s.dispatch_purpose = Some(dp),
    );
    on_some(
        str_field(d, "providerId").filter(|x| !x.trim().is_empty()),
        |v| s.provider_id = Some(v),
    );
    on_some(
        str_field(d, "modelOverride").filter(|x| !x.trim().is_empty()),
        |v| s.model_override = Some(v),
    );
    on_some(str_vec_field(d, "dependsOn"), |arr| s.depends_on = arr);
    on_some(dep_reqs(d), |requirements: std::collections::BTreeMap<_, _>| {
        s.dependency_requirements = requirements
    });
    on_some(
        d.get("parentWakePolicy")
            .cloned()
            .and_then(|v| serde_json::from_value::<ha_types::ManagedExecWakePolicy>(v).ok()),
        |policy| s.parent_wake_policy = Some(policy),
    );
    on_some(
        d.get("requiresManagerAcceptance").and_then(Value::as_bool),
        |required| s.requires_manager_acceptance = required,
    );
    on_some(str_vec_field(d, "writeScope"), |arr| s.write_scope = arr);
    on_some(str_vec_field(d, "enabledMcpServers"), |arr| {
        let uniq: std::collections::BTreeSet<String> = arr
            .into_iter()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect();
        s.enabled_mcp_servers = uniq.into_iter().collect();
    });
    on_some(d.get("parentBranchEpoch").and_then(Value::as_u64), |pbe| {
        s.parent_branch_epoch = Some(pbe)
    });
    on_some(str_vec_field(d, "memoryAuditSourceTaskIds"), |src_ids| {
        s.memory_audit_source_task_ids = src_ids
    });
    on_some(
        d.get("images")
            .and_then(|v| serde_json::from_value::<Vec<ImageAttachment>>(v.clone()).ok()),
        |parsed| s.images = parsed,
    );
    when(s.owner_epoch == 0, || s.owner_epoch = 1);
    s.stage = str_field(d, "stage")
        .and_then(|x| parse_stage(&x))
        .or(Some(TaskStage::Dispatching));
    apply_journal_status(
        s,
        TaskJournalStatusFacts::new(TaskJournalStatusTrigger::Created, s.status),
    );
    s.last_input_is_human_origin =
        s.creator_id.as_deref() == Some("user") && s.task_category.is_standard();
    on_some(d.get("participants").and_then(Value::as_array), |arr| {
        for p in arr {
            on_some(
                serde_json::from_value::<TaskParticipant>(p.clone()).ok(),
                |parsed| {
                    acc.participant_map
                        .insert(parsed.actor_id.clone(), parsed);
                },
            );
        }
    });
}

fn reduce_reopened(acc: &mut TaskSnapshotAcc, _: &JournalEntry) {
    acc.snap.closed_by = None;
    acc.snap.closed_at = None;
    reduce_resumed(acc);
}

fn reduce_resumed_entry(acc: &mut TaskSnapshotAcc, _: &JournalEntry) {
    reduce_resumed(acc);
}

fn reduce_resumed(acc: &mut TaskSnapshotAcc) {
    let s = &mut acc.snap;
    s.stage = Some(TaskStage::Executing);
    apply_journal_status(
        s,
        TaskJournalStatusFacts::new(TaskJournalStatusTrigger::Resumed, s.status),
    );
    s.proxy_agent = None;
    s.error = None;
    clear_wait_and_approval(s);
    when(s.agent_key.is_some(), || s.current_owner = s.agent_key.clone());
}

fn reduce_updated(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    on_some(
        str_field(d, "title").filter(|x| !x.trim().is_empty()),
        |v| s.title = v,
    );
    on_some(
        str_field(d, "sessionId").filter(|x| !x.trim().is_empty()),
        |v| s.session_id = Some(v),
    );
    on_some(str_field(d, "progressNote"), |v| s.progress_note = Some(v));
    on_some(
        str_field(d, "leaderAgentKey").filter(|x| !x.trim().is_empty()),
        |v| s.leader_agent_key = Some(v),
    );
    when(d.contains_key("interactiveMode"), || {
        s.interactive_mode = d
            .get("interactiveMode")
            .and_then(Value::as_str)
            .and_then(ha_types::InteractiveMode::parse_loose);
    });
    on_some(
        str_field(d, "stage")
            .and_then(|x| parse_stage(&x))
            .filter(|x| *x != TaskStage::Closed),
        |st| s.stage = Some(st),
    );
    on_some(
        str_field(d, "directive").filter(|x| !x.trim().is_empty()),
        |v| s.directive = v,
    );
    when(d.get("ticketId").is_some_and(Value::is_null), || {
        s.ticket_id = None
    });
    on_some(
        str_field(d, "ticketId").filter(|x| !x.trim().is_empty()),
        |v| s.ticket_id = Some(v),
    );
    on_some(str_vec_field(d, "bugIds"), |arr| {
        merge_unique_bug_ids(&mut s.bug_ids, arr)
    });
    on_some(str_vec_field(d, "writeScope"), |arr| s.write_scope = arr);
    on_some(
        str_field(d, "canonicalDispatchKind").filter(|x| !x.trim().is_empty()),
        |ck| s.canonical_dispatch_kind = Some(ck),
    );
    on_some(
        str_field(d, "deliveryOutcome").and_then(|x| DeliveryOutcome::parse_loose(&x)),
        |parsed| s.delivery_outcome = Some(parsed),
    );
    let sources = str_vec_field(d, "accountedDeliverySources");
    let has_sources = sources.is_some();
    on_some(sources, |sources| {
        for tok in sources {
            when(record_accounted_delivery_source(s, &tok), || {
                acc.uncheckpointed_delivery_write |= tok.starts_with("self:write:")
            });
        }
    });
    when(
        !has_sources && d.get("bumpDeliveryVersion").and_then(Value::as_bool) == Some(true),
        || {
            record_accounted_delivery_source(s, &format!("legacy-upd-seq:{}", entry.seq));
        },
    );
    on_some(d.get("deliveryVersion").and_then(Value::as_u64), |ver| {
        when(ver > s.delivery_version, || s.delivery_version = ver);
    });
    on_some(str_vec_field(d, "dependsOn"), |arr| s.depends_on = arr);
    on_some(
        d.get("dependencyRequirements").and_then(Value::as_object),
        |requirements| {
            s.dependency_requirements = requirements
                .iter()
                .filter_map(|(task_id, raw)| {
                    serde_json::from_value::<ha_types::DependencyRequirement>(raw.clone())
                        .ok()
                        .map(|requirement| (task_id.clone(), requirement))
                })
                .collect();
        },
    );
    on_some(
        d.get("requiresManagerAcceptance").and_then(Value::as_bool),
        |required| s.requires_manager_acceptance = required,
    );
    on_some(str_vec_field(d, "enabledMcpServers"), |arr| {
        let uniq: std::collections::BTreeSet<String> = s
            .enabled_mcp_servers
            .iter()
            .cloned()
            .chain(
                arr.into_iter()
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty()),
            )
            .collect();
        s.enabled_mcp_servers = uniq.into_iter().collect();
    });
}

fn reduce_goal_amended(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let s = &mut acc.snap;
    let d = &entry.data;
    let text = str_field(d, "patchText")
        .or_else(|| str_field(d, "text"))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let Some(text) = text else {
        return;
    };
    let delivery_event_id = str_field(d, "deliveryEventId")
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty());
    let duplicate_event = delivery_event_id.as_ref().is_some_and(|did| {
        s.goal_patches
            .iter()
            .any(|p| p.delivery_event_id.as_deref() == Some(did.as_str()))
    });
    let Some(()) = (!duplicate_event).then_some(()) else {
        return;
    };
    let patch_seq = d
        .get("patchSeq")
        .and_then(Value::as_u64)
        .filter(|seq| *seq > 0)
        .unwrap_or_else(|| s.active_goal_patch_seq.saturating_add(1));
    let duplicate_seq = s.goal_patches.iter().any(|p| p.patch_seq == patch_seq);
    let Some(()) = (!duplicate_seq).then_some(()) else {
        return;
    };
    let mode = str_field(d, "mode")
        .map(|m| ha_types::GoalPatchMode::parse_loose(&m))
        .unwrap_or_default();
    let goal_id = str_field(d, "goalId")
        .map(|g| ha_types::normalize_goal_short_tag(&g))
        .filter(|g| !g.is_empty());
    let goal_status = str_field(d, "goalStatus")
        .map(|st| st.trim().to_string())
        .filter(|st| !st.is_empty());
    let linked_task_ids: Vec<String> = str_vec_field(d, "linkedTaskIds")
        .unwrap_or_default()
        .into_iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect();
    s.goal_patches.push(ha_types::GoalPatchEntry {
        patch_seq,
        mode,
        text: text.clone(),
        ts: entry.ts.clone(),
        delivery_event_id,
        goal_id,
        goal_status,
        linked_task_ids,
    });
    s.active_goal_patch_seq = s.active_goal_patch_seq.max(patch_seq);
    let label = mux::mux2(
        mode == ha_types::GoalPatchMode::Replace,
        "目标更新",
        "目标补充",
    );
    s.progress_note = Some(format!(
        "{label} #{patch_seq}：{}",
        text.chars().take(80).collect::<String>()
    ));
    on_some(
        str_field(d, "stage").and_then(|raw| parse_stage(&raw)),
        |st| s.stage = Some(st),
    );
    when(!entry.ts.is_empty(), || s.updated_at = entry.ts.clone());
    // Never overwrite `s.directive` so frozen warm KV-cache prefixes stay byte-identical.
}

fn reduce_handoff(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    on_some(str_field(d, "toOwner"), |to| {
        acc.snap.current_owner = Some(to.clone());
        when(to != "user", || {
            when(
                str_field(d, "stage")
                    .and_then(|raw| parse_stage(&raw))
                    .is_some_and(|st| st == TaskStage::Executing || st == TaskStage::Dispatching),
                || acc.snap.agent_key = Some(to.clone()),
            );
            acc.participant_map
                .entry(to.clone())
                .or_insert_with(|| TaskParticipant {
                    actor_id: to,
                    role: TaskAuthorityRole::Executor,
                    joined_at: entry.ts.clone(),
                });
        });
    });
    let s = &mut acc.snap;
    s.proxy_agent = str_field(d, "proxyAgent");
    on_some(
        str_field(d, "stage").and_then(|x| parse_stage(&x)),
        |st| {
            // Returning ownership does not complete a submitted delivery. The checkpoint's
            // manager-review status is already durable and takes precedence over a generic
            // leaf handoff stage of `closed` until the Manager accepts or rejects it.
            s.stage = Some(mux::mux2(
                s.status == TaskStatus::ReadyForReview && st == TaskStage::Closed,
                TaskStage::ReadyForReview,
                st,
            ));
        },
    );
    on_some(str_field(d, "progressNote"), |v| s.progress_note = Some(v));
    on_some(
        str_field(d, "leaderAgentKey").filter(|x| !x.trim().is_empty()),
        |v| s.leader_agent_key = Some(v),
    );
    let handoff_status_facts = TaskJournalStatusFacts::new(
        TaskJournalStatusTrigger::Handoff,
        s.status,
    )
    .with_stage(s.stage);
    let stage = s.stage;
    let ready = stage == Some(TaskStage::ReadyForReview);
    let blocked_or_wait = matches!(
        stage,
        Some(TaskStage::BlockedEscalated | TaskStage::WaitingUser)
    );
    let running = matches!(
        stage,
        Some(TaskStage::Executing | TaskStage::Dispatching)
    );
    when(ready, || {
        apply_journal_status(s, handoff_status_facts);
        s.waiting_question = None;
        s.pending_ask = None;
    });
    when(blocked_or_wait, || {
        apply_journal_status(s, handoff_status_facts);
    });
    when(running, || {
        s.waiting_question = None;
        s.pending_ask = None;
        apply_journal_status(s, handoff_status_facts);
    });
}

fn reduce_legacy_lease_acquired(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    // Legacy journal compatibility: preserve owner attribution without synthesizing a lease.
    on_some(str_field(&entry.data, "holder"), |h| {
        acc.snap.current_owner = Some(h);
        acc.snap.proxy_agent = None;
    });
}

fn reduce_legacy_lease_released(_acc: &mut TaskSnapshotAcc, _: &JournalEntry) {}

fn reduce_queued(acc: &mut TaskSnapshotAcc, _: &JournalEntry) {
    let s = &mut acc.snap;
    when(
        s.status != TaskStatus::Succeeded && s.stage != Some(TaskStage::Closed),
        || {
            apply_journal_status(
                s,
                TaskJournalStatusFacts::new(TaskJournalStatusTrigger::Queued, s.status),
            );
            when(
                s.stage.is_none() || s.stage == Some(TaskStage::Dispatching),
                || s.stage = Some(TaskStage::Dispatching),
            );
        },
    );
}

fn reduce_started(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    acc.has_started = true;
    let s = &mut acc.snap;
    on_some(str_field(&entry.data, "holder"), |h| {
        s.current_owner = Some(h);
        s.proxy_agent = None;
    });
    s.turn_count = s.turn_count.saturating_add(1);
    apply_journal_status(
        s,
        TaskJournalStatusFacts::new(TaskJournalStatusTrigger::Started, s.status),
    );
    s.stage = Some(TaskStage::Executing);
    s.error = None;
    clear_wait_and_approval(s);
}

fn reduce_model_text(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    on_some(str_field(&entry.data, "text"), |t| {
        acc.snap.output.push_str(&t);
        let trimmed = t.trim();
        when(!trimmed.is_empty(), || {
            const MAX_PROSE_UPDATES: usize = 16;
            const MAX_PROSE_CHARS: usize = 2_000;
            let clipped: String = trimmed.chars().take(MAX_PROSE_CHARS).collect();
            let turn_count = acc.snap.turn_count;
            let should_coalesce = acc
                .snap
                .prose_updates
                .last()
                .is_some_and(|prev| prev.turn_count == turn_count && prev.text == clipped);
            when(!should_coalesce, || {
                when(acc.snap.prose_updates.len() >= MAX_PROSE_UPDATES, || {
                    let overflow = acc.snap.prose_updates.len() + 1 - MAX_PROSE_UPDATES;
                    acc.snap.prose_updates.drain(0..overflow);
                });
                acc.snap.prose_updates.push(ha_types::TaskProseUpdate {
                    seq: entry.seq,
                    ts: entry.ts.clone(),
                    text: clipped,
                    turn_count,
                });
            });
        });
    });
}

fn reduce_retry(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    acc.snap.retry_count = entry
        .data
        .get("attempt")
        .and_then(Value::as_u64)
        .unwrap_or(acc.snap.retry_count + 1);
}

fn reduce_blocked(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    apply_journal_status(
        s,
        TaskJournalStatusFacts::new(TaskJournalStatusTrigger::Blocked, s.status),
    );
    s.stage = Some(TaskStage::BlockedEscalated);
    let directive = str_field(d, "executorDirective").filter(|x| !x.trim().is_empty());
    let has_directive = directive.is_some();
    on_some(directive, |executor_directive| {
        s.waiting_question = Some(executor_directive.clone());
        s.executor_notice = Some(executor_directive);
    });
    when(!has_directive, || {
        s.waiting_question = Some(
            str_field(d, "reason")
                .or_else(|| str_field(d, "question"))
                .unwrap_or_else(|| "任务受阻，等待权限或发起人审批".to_string()),
        );
    });
    on_some(
        d.get("approval")
            .and_then(|v| serde_json::from_value::<ha_types::PendingApproval>(v.clone()).ok()),
        |ap| s.pending_approval = Some(ap),
    );
    s.proxy_agent = str_field(d, "proxyAgent").or_else(|| s.creator_id.clone());
    on_some(s.proxy_agent.clone().filter(|pa| !pa.trim().is_empty()), |pa| {
        s.current_owner = Some(pa)
    });
}

fn reduce_waiting(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    let q_text = str_field(d, "question").unwrap_or_default();
    s.waiting_question = (!q_text.is_empty()).then(|| q_text.clone());
    let opts: Vec<ha_types::AskOption> = d
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.as_str()
                        .or_else(|| item.get("label").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|txt| !txt.is_empty())
                        .map(|txt| ha_types::AskOption {
                            label: txt.to_string(),
                        })
                })
                .collect()
        })
        .unwrap_or_default();
    on_some(
        d.get("approval")
            .and_then(|v| serde_json::from_value::<ha_types::PendingApproval>(v.clone()).ok()),
        |ap| s.pending_approval = Some(ap),
    );
    let asked_by = str_field(d, "askedBy").or_else(|| str_field(d, "proxyAgent"));
    s.proxy_agent = str_field(d, "proxyAgent").or_else(|| s.creator_id.clone());
    let caller_can_wait_user = asked_by.as_deref().is_some_and(|k| {
        matches!(
            ha_types::ConsoleAgentRole::from_agent_key(k),
            ha_types::ConsoleAgentRole::Explicit
                | ha_types::ConsoleAgentRole::Ceo
                | ha_types::ConsoleAgentRole::Patrol
                | ha_types::ConsoleAgentRole::Auditor
                | ha_types::ConsoleAgentRole::TechMaster
        )
    }) && s
        .pending_approval
        .as_ref()
        .map(|ap| ap.requires_human)
        .unwrap_or(true);
    apply_journal_status(
        s,
        TaskJournalStatusFacts::new(TaskJournalStatusTrigger::Waiting, s.status)
            .with_caller_can_wait_user(caller_can_wait_user),
    );
    when(caller_can_wait_user, || {
        s.stage = Some(TaskStage::WaitingUser);
        s.pending_ask = Some(ha_types::PendingAsk {
            question: q_text,
            options: opts,
            asked_by,
            multi_select: d
                .get("multiSelect")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        });
        s.current_owner = Some("user".to_string());
    });
    when(!caller_can_wait_user, || {
        s.stage = Some(TaskStage::BlockedEscalated);
        s.pending_ask = None;
        on_some(
            s.proxy_agent
                .clone()
                .filter(|pa| !pa.trim().is_empty() && pa != "user"),
            |pa| s.current_owner = Some(pa),
        );
    });
}

fn reduce_approval_resolved(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    s.executor_notice = None;
    clear_wait_and_approval(s);
    on_some(str_field(d, "deliveryEventId"), |eid| {
        record_consumed_delivery_id(&mut s.consumed_delivery_ids, &eid)
    });
    let decision = str_field(d, "decision").unwrap_or_default();
    let resolution = ApprovalResolution::parse_wire(&decision);
    let rejected = resolution == Some(ApprovalResolution::Rejected);
    let approved = resolution == Some(ApprovalResolution::Approved);
    when(rejected, || {
        apply_journal_status(
            s,
            TaskJournalStatusFacts::new(TaskJournalStatusTrigger::ApprovalResolved, s.status)
                .with_approval(Some(ApprovalResolution::Rejected)),
        );
        s.stage = Some(TaskStage::Closed);
        s.error = Some(TaskErrorInfo {
            code: "approval_rejected".to_string(),
            message: str_field(d, "note")
                .or_else(|| str_field(d, "reason"))
                .unwrap_or_else(|| "审批被明确拒绝，任务已失败并关闭".to_string()),
            retryable: false,
            recovery_class: Some(ha_types::ErrorRecoveryClass::RequiresUserDecision),
        });
        reconcile_snapshot_plan_steps_on_terminal(&mut s.plan_steps, false);
    });
    when(approved, || {
        apply_journal_status(
            s,
            TaskJournalStatusFacts::new(TaskJournalStatusTrigger::ApprovalResolved, s.status)
                .with_approval(Some(ApprovalResolution::Approved)),
        );
        s.stage = Some(TaskStage::Executing);
        s.proxy_agent = None;
        s.error = None;
        when(s.agent_key.is_some(), || s.current_owner = s.agent_key.clone());
        on_some(d.get("grantedPaths").and_then(Value::as_array), |arr| {
            for p in arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                when(!s.approved_extra_paths.iter().any(|x| x == p), || {
                    s.approved_extra_paths.push(p.to_string())
                });
            }
        });
    });
}

fn reduce_archived(acc: &mut TaskSnapshotAcc, _: &JournalEntry) {
    acc.snap.archived = true;
}

fn reduce_unarchived(acc: &mut TaskSnapshotAcc, _: &JournalEntry) {
    acc.snap.archived = false;
}

fn reduce_plan_updated(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let is_locked_terminal =
        acc.snap.stage == Some(TaskStage::Closed) || acc.snap.status.is_terminal();
    when(!is_locked_terminal, || {
        on_some(
            entry
                .data
                .get("steps")
                .and_then(|v| serde_json::from_value::<Vec<ha_types::PlanStep>>(v.clone()).ok()),
            |parsed| acc.snap.plan_steps = parsed,
        );
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReduceInputWaitAction {
    ClearWaitAndRestoreOwner,
    PreserveHumanWait,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReduceInputWaitFacts {
    pub is_human: bool,
    pub is_waiting_user_stage: bool,
    pub has_pending_approval: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReduceInputWaitRule {
    pub is_human: Option<bool>,
    pub is_waiting_user_stage: Option<bool>,
    pub has_pending_approval: Option<bool>,
    pub action: ReduceInputWaitAction,
}

// @table:decisions object=ReduceInputWait module=snapshot
pub const REDUCE_INPUT_WAIT_TABLE: &[ReduceInputWaitRule] = &[
    ReduceInputWaitRule {
        is_human: Some(true),
        is_waiting_user_stage: None,
        has_pending_approval: None,
        action: ReduceInputWaitAction::ClearWaitAndRestoreOwner,
    },
    ReduceInputWaitRule {
        is_human: Some(false),
        is_waiting_user_stage: Some(false),
        has_pending_approval: Some(false),
        action: ReduceInputWaitAction::ClearWaitAndRestoreOwner,
    },
    ReduceInputWaitRule {
        is_human: Some(false),
        is_waiting_user_stage: Some(true),
        has_pending_approval: None,
        action: ReduceInputWaitAction::PreserveHumanWait,
    },
    ReduceInputWaitRule {
        is_human: Some(false),
        is_waiting_user_stage: Some(false),
        has_pending_approval: Some(true),
        action: ReduceInputWaitAction::PreserveHumanWait,
    },
];

ha_types::impl_rule_match! {
    ReduceInputWaitRule as ReduceInputWaitFacts { opt: [is_human, is_waiting_user_stage, has_pending_approval]; }
}

pub fn evaluate_reduce_input_wait(facts: ReduceInputWaitFacts) -> ReduceInputWaitAction {
    ha_types::table_match::expected(REDUCE_INPUT_WAIT_TABLE, &facts, "REDUCE_INPUT_WAIT_TABLE", |r| r.action)
}

fn reduce_input(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let s = &mut acc.snap;
    on_some(
        str_field(&entry.data, "deliveryEventId")
            .or_else(|| str_field(&entry.data, "correlationKey")),
        |ev_id| record_consumed_delivery_id(&mut s.consumed_delivery_ids, &ev_id),
    );
    let is_human = entry
        .data
        .get("isHumanOrigin")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            let is_steer = entry
                .data
                .get("isSteer")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_answer = entry
                .data
                .get("isAnswer")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            is_steer
                || is_answer
                || str_field(&entry.data, "source")
                    .as_deref()
                    .is_some_and(ha_types::is_human_origin_input_source)
        });
    let wait_action = evaluate_reduce_input_wait(ReduceInputWaitFacts {
        is_human,
        is_waiting_user_stage: s.stage == Some(TaskStage::WaitingUser),
        has_pending_approval: s.pending_approval.is_some(),
    });
    let should_clear = wait_action == ReduceInputWaitAction::ClearWaitAndRestoreOwner;
    s.last_input_is_human_origin = is_human;
    on_some(
        s.directive
            .trim()
            .is_empty()
            .then(|| str_field(&entry.data, "text").filter(|x| !x.trim().is_empty()))
            .flatten(),
        |txt| s.directive = txt,
    );
    when(should_clear, || {
        s.executor_notice = None;
        clear_wait_and_approval(s);
        when(is_human && s.stage == Some(TaskStage::WaitingUser), || {
            s.stage = Some(TaskStage::Executing);
        });
        when(s.current_owner.as_deref() == Some("user"), || {
            s.current_owner = s
                .agent_key
                .clone()
                .or_else(|| s.proxy_agent.clone())
                .or_else(|| s.creator_id.clone());
            s.proxy_agent = None;
        });
    });
}

fn reduce_failed(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    apply_journal_status(
        s,
        TaskJournalStatusFacts::new(TaskJournalStatusTrigger::Failed, s.status),
    );
    let retryable = d.get("retryable").and_then(Value::as_bool).unwrap_or(false);
    when(!retryable, || {
        s.stage = Some(TaskStage::Closed);
    });
    s.error = Some(TaskErrorInfo {
        code: str_field(d, "code").unwrap_or_else(|| entry.kind.clone()),
        message: str_field(d, "message")
            .or_else(|| str_field(d, "error"))
            .unwrap_or_else(|| "unknown error".to_string()),
        retryable,
        recovery_class: d
            .get("recoveryClass")
            .or_else(|| d.get("recovery_class"))
            .and_then(ha_types::parse_error_recovery_class),
    });
    reconcile_snapshot_plan_steps_on_terminal(&mut s.plan_steps, false);
}

#[derive(Clone, Copy)]
struct TerminalPlanStepReconcileRule {
    current: PlanStepStatus,
    task_succeeded: bool,
    next: PlanStepStatus,
}

// @table:decisions object=TerminalPlanStepReconcile module=snapshot
const TERMINAL_PLAN_STEP_RECONCILE_TABLE: &[TerminalPlanStepReconcileRule] = &[
    TerminalPlanStepReconcileRule {
        current: PlanStepStatus::Pending,
        task_succeeded: true,
        next: PlanStepStatus::Done,
    },
    TerminalPlanStepReconcileRule {
        current: PlanStepStatus::InProgress,
        task_succeeded: true,
        next: PlanStepStatus::Done,
    },
    TerminalPlanStepReconcileRule {
        current: PlanStepStatus::Edited,
        task_succeeded: true,
        next: PlanStepStatus::Done,
    },
    TerminalPlanStepReconcileRule {
        current: PlanStepStatus::Pending,
        task_succeeded: false,
        next: PlanStepStatus::Skipped,
    },
    TerminalPlanStepReconcileRule {
        current: PlanStepStatus::InProgress,
        task_succeeded: false,
        next: PlanStepStatus::Skipped,
    },
    TerminalPlanStepReconcileRule {
        current: PlanStepStatus::Edited,
        task_succeeded: false,
        next: PlanStepStatus::Skipped,
    },
];

fn reconcile_snapshot_plan_steps_on_terminal(steps: &mut [PlanStep], task_succeeded: bool) {
    for step in steps {
        on_some(
            appsdk_table_engine::find_rule(TERMINAL_PLAN_STEP_RECONCILE_TABLE, |r| {
                r.current == step.status && r.task_succeeded == task_succeeded
            })
            .expect("unique terminal plan step rule")
            .map(|r| r.next),
            |next| step.status = next,
        );
    }
}

// A checkpoint may yield a live lease, but cannot replace a lifecycle result.
// Closed and failed tasks can still receive their matching result (approval,
// provider error). A stale, contradictory result stays only in the raw journal.
#[derive(Clone, Copy)]
enum CheckpointEffect {
    Yield,
    Evidence,
    Locked,
}

// @table:decisions object=CheckpointEffect module=ha_store
const CHECKPOINT_EFFECTS: &[(TaskStatus, CheckpointEffect, CheckpointEffect)] = &[
    // Current status, explicit stop, other turn results.
    (TaskStatus::Created, CheckpointEffect::Yield, CheckpointEffect::Yield),
    (TaskStatus::Queued, CheckpointEffect::Yield, CheckpointEffect::Yield),
    (TaskStatus::Running, CheckpointEffect::Yield, CheckpointEffect::Yield),
    (TaskStatus::Waiting, CheckpointEffect::Yield, CheckpointEffect::Evidence),
    (TaskStatus::Blocked, CheckpointEffect::Yield, CheckpointEffect::Evidence),
    (TaskStatus::ReadyForReview, CheckpointEffect::Evidence, CheckpointEffect::Evidence),
    (TaskStatus::Succeeded, CheckpointEffect::Locked, CheckpointEffect::Locked),
    (TaskStatus::Failed, CheckpointEffect::Locked, CheckpointEffect::Locked),
    (TaskStatus::Stopped, CheckpointEffect::Locked, CheckpointEffect::Locked),
];

fn checkpoint_effect(s: &TaskSnapshot, result: Option<TaskStatus>) -> CheckpointEffect {
    let Some(result) = result else { return CheckpointEffect::Evidence };
    let Some(()) = (!(s.stage == Some(TaskStage::Closed))).then_some(()) else {
        return CheckpointEffect::Locked;
    };
    let (_, stop, other) = CHECKPOINT_EFFECTS.iter().find(|(status, ..)| *status == s.status)
        .expect("all task statuses have a checkpoint effect");
    mux::mux2(result == TaskStatus::Stopped, *stop, *other)
}

fn reduce_checkpoint(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    reduce_checkpoint_from_map(acc, &entry.ts, entry.data.clone());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointPlaceholderTitleSyncAction {
    KeepCurrentTitle,
    PromoteCheckpointTitle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointPlaceholderTitleSyncFacts {
    pub current_title_is_placeholder: bool,
    pub checkpoint_is_non_rollback: bool,
    pub checkpoint_title_is_clean: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointPlaceholderTitleSyncRule {
    pub current_title_is_placeholder: Option<bool>,
    pub checkpoint_is_non_rollback: Option<bool>,
    pub checkpoint_title_is_clean: Option<bool>,
    pub action: CheckpointPlaceholderTitleSyncAction,
}

// @table:decisions object=CheckpointPlaceholderTitleSync module=snapshot
pub const CHECKPOINT_PLACEHOLDER_TITLE_SYNC_TABLE: &[CheckpointPlaceholderTitleSyncRule] = &[
    CheckpointPlaceholderTitleSyncRule {
        current_title_is_placeholder: Some(true),
        checkpoint_is_non_rollback: Some(true),
        checkpoint_title_is_clean: Some(true),
        action: CheckpointPlaceholderTitleSyncAction::PromoteCheckpointTitle,
    },
    CheckpointPlaceholderTitleSyncRule {
        current_title_is_placeholder: Some(false),
        checkpoint_is_non_rollback: None,
        checkpoint_title_is_clean: None,
        action: CheckpointPlaceholderTitleSyncAction::KeepCurrentTitle,
    },
    CheckpointPlaceholderTitleSyncRule {
        current_title_is_placeholder: Some(true),
        checkpoint_is_non_rollback: Some(false),
        checkpoint_title_is_clean: None,
        action: CheckpointPlaceholderTitleSyncAction::KeepCurrentTitle,
    },
    CheckpointPlaceholderTitleSyncRule {
        current_title_is_placeholder: Some(true),
        checkpoint_is_non_rollback: Some(true),
        checkpoint_title_is_clean: Some(false),
        action: CheckpointPlaceholderTitleSyncAction::KeepCurrentTitle,
    },
];

ha_types::impl_rule_match! {
    CheckpointPlaceholderTitleSyncRule as CheckpointPlaceholderTitleSyncFacts { opt: [current_title_is_placeholder, checkpoint_is_non_rollback, checkpoint_title_is_clean]; }
}

pub fn evaluate_checkpoint_placeholder_title_sync(
    facts: CheckpointPlaceholderTitleSyncFacts,
) -> CheckpointPlaceholderTitleSyncAction {
    ha_types::table_match::expected(CHECKPOINT_PLACEHOLDER_TITLE_SYNC_TABLE, &facts, "CHECKPOINT_PLACEHOLDER_TITLE_SYNC_TABLE", |r| r.action)
}

fn clean_checkpoint_title_candidate(raw: &str) -> Option<String> {
    let collapsed: String = raw
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let stripped = collapsed
        .trim()
        .trim_start_matches(['#', '-', '*', '>', '`', ' ', '•', '·'])
        .trim_end_matches(['`', ' ', '*', '：', ':'])
        .trim()
        .trim_matches(|c: char| {
            matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’' | '「' | '」' | '【' | '】')
        })
        .trim();
    let invalid = stripped.is_empty()
        || stripped == ha_types::PENDING_REQUIREMENT_TITLE
        || stripped == "新任务"
        || stripped == "已完成";
    mux::mux2_lazy(
        invalid,
        (),
        |_| None,
        |_| Some(stripped.chars().take(60).collect()),
    )
}

pub fn resolve_checkpoint_placeholder_title_sync(
    current_title: &str,
    ckpt_outcome: &str,
    ckpt_title: &str,
) -> Option<String> {
    let cur = current_title.trim();
    let current_title_is_placeholder = cur.is_empty() || cur == ha_types::PENDING_REQUIREMENT_TITLE;
    let checkpoint_is_non_rollback = !ckpt_outcome.trim().eq_ignore_ascii_case("rollback");
    let cleaned = clean_checkpoint_title_candidate(ckpt_title);
    let action = evaluate_checkpoint_placeholder_title_sync(CheckpointPlaceholderTitleSyncFacts {
        current_title_is_placeholder,
        checkpoint_is_non_rollback,
        checkpoint_title_is_clean: cleaned.is_some(),
    });
    mux::mux2_lazy(
        action == CheckpointPlaceholderTitleSyncAction::PromoteCheckpointTitle,
        (),
        |_| cleaned,
        |_| None,
    )
}

fn reduce_checkpoint_from_map(
    acc: &mut TaskSnapshotAcc,
    entry_ts: &str,
    d: BTreeMap<String, Value>,
) {
    use ha_types::DeliveryPolicyVersion;
    let s = &mut acc.snap;
    let delivery_outcome_str = str_field(&d, "deliveryOutcome");
    let task_status_override = d
        .get("taskStatus")
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let version = DeliveryPolicyVersion::decode(d.get(DeliveryPolicyVersion::KEY));
    let obj = Value::Object(d.into_iter().collect::<Map<_, _>>());
    let Ok(mut ckpt) = serde_json::from_value::<CheckpointData>(obj) else {
        return;
    };
    let Some(()) = (ckpt.outcome != "rollback").then_some(()) else {
        return;
    };
    let result = serde_json::from_value::<TaskStatus>(Value::String(ckpt.outcome.clone()))
        .ok()
        .filter(|status| status.is_terminal() || *status == TaskStatus::ReadyForReview);
    let effect = checkpoint_effect(s, result);
    let locked_contradiction = matches!(effect, CheckpointEffect::Locked)
        && result != Some(s.status);
    let Some(()) = (!locked_contradiction).then_some(()) else {
        return;
    };
    when(matches!(effect, CheckpointEffect::Yield), || {
        let status = result.expect("yield requires a task result");
        s.status = status;
        s.manager_rejection_reason = None;
        when(status == TaskStatus::ReadyForReview, || {
            s.stage = Some(TaskStage::ReadyForReview)
        });
        on_some(
            delivery_outcome_str
                .as_deref()
                .and_then(DeliveryOutcome::parse_loose),
            |delivery| s.delivery_outcome = Some(delivery),
        );
    });
    // A legacy prefix without starts only has persisted checkpoint ordinals.
    // Once starts exist, old text-based ordinals cannot advance or rewind them.
    let has_started = acc.has_started;
    let current_turn = s.turn_count;
    let max_turn = current_turn.max(ckpt.turn_count);
    mux::mux2_lazy(
        has_started,
        (),
        |_| ckpt.turn_count = current_turn,
        |_| s.turn_count = max_turn,
    );
    when(ckpt.created_at.trim().is_empty(), || {
        ckpt.created_at = entry_ts.to_string()
    });
    when(ckpt.title.trim().is_empty(), || {
        let src = ckpt
            .compressed
            .as_ref()
            .and_then(|c| c.purpose.as_deref())
            .filter(|x| !x.trim().is_empty())
            .unwrap_or(&ckpt.summary)
            .replace('\n', " ");
        let t = src.trim().to_string();
        ckpt.title = mux::mux2_lazy(
            t.chars().count() <= 50,
            (),
            |_| t,
            |_| {
                let mut clipped: String = src.trim().chars().take(49).collect();
                clipped.push('…');
                clipped
            },
        );
    });
    on_some(
        resolve_checkpoint_placeholder_title_sync(&s.title, &ckpt.outcome, &ckpt.title),
        |promoted| s.title = promoted,
    );
    when(ckpt.detail.trim().is_empty(), || {
        ckpt.detail = ckpt
            .compressed
            .as_ref()
            .and_then(|c| c.result.as_deref())
            .filter(|x| !x.trim().is_empty())
            .unwrap_or(&ckpt.summary)
            .to_string();
    });
    on_some(task_status_override, |status| {
        s.status = status;
        s.manager_rejection_reason = None;
        when(status == TaskStatus::ReadyForReview, || {
            s.stage = Some(TaskStage::ReadyForReview)
        });
    });
    when(s.status.is_terminal(), || {
        reconcile_snapshot_plan_steps_on_terminal(
            &mut s.plan_steps,
            s.status == TaskStatus::Succeeded,
        );
    });
    // The policy version travels with the checkpoint that produced the bytes, so replay
    // never guesses which verification rule applied to this entry.
    on_some(
        ckpt.compressed
            .as_ref()
            .map(|c| c.file_changes.as_slice())
            .filter(|changes| !changes.is_empty()),
        |changes| {
            for fc in changes {
                record_changed_file_path(&mut s.changed_files, &fc.path);
            }
            // Same predicate as the write-time registration point, so the whole codebase has one
            // answer to "do these bytes count as a delivery source".
            let has_source = ha_types::file_changes_prove_delivery(changes, version);
            // A write already accounted as `self:write:` must not be counted twice by the
            // checkpoint that consumes it.
            when(has_source && !acc.uncheckpointed_delivery_write, || {
                record_accounted_delivery_source(s, &format!("self:{}", ckpt.checkpoint_id));
            });
            acc.uncheckpointed_delivery_write = false;
        },
    );
    when(ckpt.parent_checkpoint_id.is_none(), || {
        ckpt.parent_checkpoint_id = s.active_checkpoint_id.clone()
    });
    when(ckpt.outcome == "failed", || {
        ckpt.branch_status = ha_types::CheckpointBranchStatus::Abandoned;
        when(
            ckpt.abandoned_reason.is_none() && !ckpt.summary.trim().is_empty(),
            || ckpt.abandoned_reason = Some(ckpt.summary.clone()),
        );
    });
    s.resume_checkpoint_id = Some(ckpt.checkpoint_id.clone());
    when(
        ckpt.branch_status == ha_types::CheckpointBranchStatus::Active,
        || s.active_checkpoint_id = Some(ckpt.checkpoint_id.clone()),
    );
    s.checkpoints.push(ckpt.clone());
    s.checkpoint = Some(ckpt);
}

fn reduce_checkpoint_edited(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let Some(cid) = str_field(d, "checkpointId") else {
        return;
    };
    let new_title = str_field(d, "title");
    let new_summary = str_field(d, "summary");
    let new_detail = str_field(d, "detail");
    let new_tags = str_vec_field(d, "tags").map(|arr| {
        arr.into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
    });
    for ckpt in acc
        .snap
        .checkpoints
        .iter_mut()
        .filter(|ckpt| ckpt.checkpoint_id == cid)
    {
        on_some(new_tags.as_ref(), |tags| ckpt.tags = tags.clone());
        on_some(new_title.as_ref(), |t| {
            ckpt.title = t.chars().take(50).collect()
        });
        on_some(new_summary.as_ref(), |s| {
            ckpt.summary = s.clone();
            on_some(ckpt.compressed.as_mut(), |comp| comp.summary = s.clone());
        });
        on_some(new_detail.as_ref(), |det| {
            ckpt.detail = det.clone();
            on_some(ckpt.compressed.as_mut(), |comp| {
                comp.result = Some(det.clone())
            });
        });
    }
    let updated = acc
        .snap
        .checkpoint
        .as_ref()
        .filter(|cur| cur.checkpoint_id == cid)
        .and_then(|_| {
            acc.snap
                .checkpoints
                .iter()
                .find(|c| c.checkpoint_id == cid)
                .cloned()
        });
    on_some(updated, |updated| {
        on_some(acc.snap.checkpoint.as_mut(), |cur| *cur = updated)
    });
}

fn reduce_checkpoint_rollback(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let cid = str_field(d, "checkpointId").unwrap_or_else(|| format!("rollback-{}", entry.seq));
    let reason = str_field(d, "reason").unwrap_or_else(|| "探索回退".into());
    let summary = str_field(d, "summary").unwrap_or_default();
    let title_src = str_field(d, "purpose")
        .or_else(|| (!summary.trim().is_empty()).then(|| summary.clone()))
        .unwrap_or_else(|| reason.clone());
    let title: String = title_src.trim().chars().take(50).collect();
    let summary_or_reason = mux::mux2_lazy(
        summary.trim().is_empty(),
        (),
        |_| reason.clone(),
        |_| summary.clone(),
    );
    let abandoned_lesson = mux::mux2_lazy(
        acc.snap.checkpoints.is_empty(),
        (),
        |_| reason.clone(),
        |_| title_src.clone(),
    );
    acc.snap.checkpoints.push(CheckpointData {
        checkpoint_id: cid,
        outcome: "rollback".into(),
        title,
        summary: summary_or_reason,
        detail: reason.clone(),
        created_at: entry.ts.clone(),
        turn_count: acc.snap.turn_count,
        parent_checkpoint_id: str_field(d, "parentCheckpointId").or_else(|| acc.snap.active_checkpoint_id.clone()),
        kind: ha_types::CheckpointKind::AgentSave,
        branch_status: ha_types::CheckpointBranchStatus::Abandoned,
        abandoned_reason: Some(reason),
        abandoned_lesson: Some(abandoned_lesson),
        ..Default::default()
    });
}

fn reduce_checkpoint_branched(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    let Some(target_id) = str_field(d, "targetCheckpointId") else {
        return;
    };
    let abandoned_ids = str_vec_field(d, "abandonedIds").unwrap_or_default();
    let reason = str_field(d, "reason").unwrap_or_else(|| "分支回退重试".into());
    let lesson = str_field(d, "lessonLearned").unwrap_or_else(|| reason.clone());
    for ckpt in s
        .checkpoints
        .iter_mut()
        .filter(|ckpt| abandoned_ids.iter().any(|id| id == &ckpt.checkpoint_id))
    {
        ckpt.branch_status = ha_types::CheckpointBranchStatus::Abandoned;
        when(ckpt.abandoned_reason.is_none(), || {
            ckpt.abandoned_reason = Some(reason.clone())
        });
        when(ckpt.abandoned_lesson.is_none(), || {
            ckpt.abandoned_lesson = Some(lesson.clone())
        });
    }
    on_some(
        d.get("abandonedTailFromSeq")
            .and_then(Value::as_u64)
            .zip(d.get("abandonedTailToSeq").and_then(Value::as_u64)),
        |(from_seq, to_seq)| {
            when(abandoned_ids.is_empty(), || {
                let branch_cid = str_field(d, "abandonedBranchCheckpointId")
                    .unwrap_or_else(|| format!("ckpt-abandoned-{}", entry.seq));
                let title_raw = format!("废弃探索：{}", lesson.trim());
                let title: String = title_raw.chars().take(50).collect();
                s.checkpoints.push(CheckpointData {
                    checkpoint_id: branch_cid,
                    outcome: "continued".into(),
                    title,
                    summary: lesson.clone(),
                    detail: format!("{reason} — {lesson}"),
                    created_at: entry.ts.clone(),
                    turn_count: s.turn_count,
                    parent_checkpoint_id: Some(target_id.clone()),
                    kind: ha_types::CheckpointKind::AgentSave,
                    branch_status: ha_types::CheckpointBranchStatus::Abandoned,
                    abandoned_reason: Some(reason),
                    abandoned_lesson: Some(lesson),
                    journal_from_seq: Some(from_seq),
                    journal_to_seq: Some(to_seq),
                    ..Default::default()
                });
            });
        },
    );
    on_some(
        s.checkpoints
            .iter()
            .find(|c| c.checkpoint_id == target_id)
            .cloned(),
        |target_ckpt| {
            s.active_checkpoint_id = Some(target_id.clone());
            s.resume_checkpoint_id = Some(target_id);
            s.checkpoint = Some(target_ckpt);
        },
    );
    // P1 Invariant: NEVER decrement delivery_version or clear changed_files on branch load;
    // force re-verification before final acceptance and fence stale branch children.
    s.latest_verification = None;
    s.branch_epoch = s.branch_epoch.saturating_add(1);
}

fn reduce_task_memory_scanned(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let ts = str_field(&entry.data, "scannedAt").unwrap_or_else(|| entry.ts.clone());
    acc.snap.memory_scanned_at = Some(ts);
}

fn reduce_task_child_changes_merged(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    on_some(str_vec_field(&entry.data, "paths"), |paths| {
        for path in paths {
            record_changed_file_path(&mut acc.snap.changed_files, &path);
        }
    });
}

fn reduce_checkpoint_removed(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let Some(cid) = str_field(&entry.data, "checkpointId") else {
        return;
    };
    let s = &mut acc.snap;
    s.checkpoints.retain(|c| c.checkpoint_id != cid);
    when(
        s.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()) == Some(cid.as_str()),
        || {
            s.checkpoint = s.checkpoints.last().cloned();
            s.resume_checkpoint_id = s.checkpoint.as_ref().map(|c| c.checkpoint_id.clone());
        },
    );
}

/// Pure preview of the snapshot as it will be once `checkpoint` is appended to the journal.
///
/// Runs the exact replay reducer (`reduce_checkpoint_from_map`) so callers that assemble the
/// next turn context before committing cannot disagree with the committed state — notably
/// `active_checkpoint_id`, which decides which handoff the next request carries.
pub fn snapshot_after_checkpoint(base: &TaskSnapshot, checkpoint: &CheckpointData) -> TaskSnapshot {
    let mut acc = TaskSnapshotAcc::new(&base.task_id);
    acc.has_any = true;
    acc.has_created = true;
    acc.has_started = true;
    acc.snap = base.clone();
    let Ok(Value::Object(map)) = serde_json::to_value(checkpoint) else {
        return base.clone();
    };
    reduce_checkpoint_from_map(&mut acc, &checkpoint.created_at, map.into_iter().collect());
    acc.snap
}

fn reduce_closed(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    on_some(
        str_field(d, "deliveryOutcome").and_then(|x| DeliveryOutcome::parse_loose(&x)),
        |parsed| s.delivery_outcome = Some(parsed),
    );
    let trigger = ha_types::closed_task_journal_trigger(str_field(d, "outcome").as_deref());
    apply_journal_status(s, TaskJournalStatusFacts::new(trigger, s.status));
    s.stage = Some(TaskStage::Closed);
    s.closed_by = str_field(d, "closedBy").or_else(|| s.creator_id.clone());
    s.closed_at = Some(entry.ts.clone());
    on_some(s.closed_by.clone(), |cb| s.current_owner = Some(cb));
    s.proxy_agent = None;
    s.waiting_question = None;
    s.pending_ask = None;
    reconcile_snapshot_plan_steps_on_terminal(&mut s.plan_steps, s.status == TaskStatus::Succeeded);
}

fn reduce_stopped(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    apply_journal_status(
        s,
        TaskJournalStatusFacts::new(TaskJournalStatusTrigger::Stopped, s.status),
    );
    s.stage = Some(TaskStage::Closed);
    s.closed_by = str_field(d, "closedBy").or_else(|| s.creator_id.clone());
    s.closed_at = Some(entry.ts.clone());
    s.proxy_agent = None;
    s.error = None;
    clear_wait_and_approval(s);
    reconcile_snapshot_plan_steps_on_terminal(&mut s.plan_steps, false);
}

fn reduce_steered(acc: &mut TaskSnapshotAcc, _: &JournalEntry) {
    let s = &mut acc.snap;
    let facts = TaskJournalStatusFacts::new(TaskJournalStatusTrigger::Steered, s.status)
        .with_stage(s.stage);
    let changed = apply_journal_status(s, facts);
    when(changed, || {
        s.stage = Some(TaskStage::Executing);
        s.error = None;
        s.proxy_agent = None;
        clear_wait_and_approval(s);
    });
}

fn reduce_metadata_only(_: &mut TaskSnapshotAcc, _: &JournalEntry) {}

/// Returns true when a persisted task journal event kind has an explicit reducer row.
/// Used by cross-crate contract tests to prevent FSM event kinds from drifting away from
/// the snapshot fold table (e.g. a stop transition that is written but never folded).
pub fn has_task_journal_reducer(kind: &str) -> bool {
    appsdk_table_engine::find_rule(TASK_JOURNAL_REDUCER_TABLE, |row| row.0 == kind)
        .expect("TASK_JOURNAL_REDUCER_TABLE must be conflict-free")
        .is_some()
}

fn reduce_review_receipt(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    reduce_review_receipt_from_map(acc, entry.data.clone());
}

fn record_changed_file_path(list: &mut Vec<String>, raw_path: &str) {
    let norm = ha_types::normalize_review_path(raw_path);
    when(!norm.is_empty() && !list.iter().any(|p| p == &norm), || {
        list.push(norm)
    });
}

fn reduce_tool_call(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let name = d.get("name").and_then(Value::as_str).unwrap_or("");
    let shell_call = ha_types::is_shell_verification_tool_wire(name);
    let Some(()) = shell_call.then_some(()) else {
        return;
    };
    let args = d.get("arguments");
    let raw_cmd = args
        .and_then(|a| {
            a.get("cmd")
                .or_else(|| a.get("command"))
                .or_else(|| a.get("script"))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            d.get("shellTool")
                .and_then(|s| s.get("rawCommand").or_else(|| s.get("command")))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    let purpose = args
        .and_then(|a| a.get("purpose").and_then(Value::as_str))
        .unwrap_or("");
    let verification = ha_types::command_looks_like_verification(raw_cmd)
        || ha_types::command_looks_like_verification(purpose);
    when(verification, || {
        on_some(d.get("callId").and_then(Value::as_str), |call_id| {
            let label = mux::mux2_lazy(
                !raw_cmd.trim().is_empty(),
                (),
                |_| raw_cmd.trim().to_string(),
                |_| purpose.trim().to_string(),
            );
            acc.pending_verification_cmds
                .insert(call_id.to_string(), label);
        });
    });
}

fn reduce_tool_result(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let name = d.get("name").and_then(Value::as_str).unwrap_or("");
    let ok = d.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let mut has_file_changes = false;
    on_some(
        d.get("semantic")
            .and_then(|s| s.get("file_changes").or_else(|| s.get("fileChanges")))
            .and_then(Value::as_array),
        |arr| {
            for item in arr {
                on_some(item.get("path").and_then(Value::as_str), |p| {
                    has_file_changes = true;
                    record_changed_file_path(&mut acc.snap.changed_files, p);
                });
            }
        },
    );
    on_some(d.get("fileChange"), |fc| {
        has_file_changes = true;
        on_some(fc.get("path").and_then(Value::as_str), |p| {
            record_changed_file_path(&mut acc.snap.changed_files, p);
        });
    });
    let edited = has_file_changes || (ok && ha_types::is_file_mutation_tool_wire(name));
    when(edited, || acc.snap.latest_verification = None);
    on_some(d.get("callId").and_then(Value::as_str), |call_id| {
        on_some(acc.pending_verification_cmds.remove(call_id), |cmd| {
            let status = mux::mux2(ok, "通过", "失败");
            let preview: String = cmd.chars().take(180).collect();
            acc.snap.latest_verification = Some((ok, format!("{status}: {preview}")));
        });
    });
}

fn reduce_review_receipt_from_map(acc: &mut TaskSnapshotAcc, data: BTreeMap<String, Value>) {
    let obj = Value::Object(data.into_iter().collect::<Map<_, _>>());
    on_some(
        serde_json::from_value::<ha_types::ReviewReceipt>(obj).ok(),
        |rec| acc.snap.review_receipts.push(rec),
    );
}

const fn reducer_row(
    kind: &'static str,
    apply: fn(&mut TaskSnapshotAcc, &JournalEntry),
) -> (&'static str, fn(&mut TaskSnapshotAcc, &JournalEntry)) {
    (kind, apply)
}

// @table:protocols object=TaskJournal module=ha_store protocol=task_journal dir=fold
pub(crate) static TASK_JOURNAL_REDUCER_TABLE: &[(&'static str, fn(&mut TaskSnapshotAcc, &JournalEntry))] = &[
    reducer_row("task.patrol_wakeup", reduce_patrol_wakeup),
    reducer_row("task.review_wakeup", reduce_review_wakeup),
    reducer_row("task.created", reduce_created),
    reducer_row("task.reopened", reduce_reopened),
    reducer_row("task.resumed", reduce_resumed_entry),
    reducer_row("task.updated", reduce_updated),
    reducer_row("task.goal_amended", reduce_goal_amended),
    reducer_row("task.handoff", reduce_handoff),
    reducer_row("task.lease_acquired", reduce_legacy_lease_acquired),
    reducer_row("task.lease_recovered", reduce_legacy_lease_acquired),
    reducer_row("task.lease_released", reduce_legacy_lease_released),
    reducer_row("task.queued", reduce_queued),
    reducer_row("task.started", reduce_started),
    reducer_row("task.stopped", reduce_stopped),
    reducer_row("task.steered", reduce_steered),
    reducer_row("task.stall_inspection_dispatched", reduce_metadata_only),
    reducer_row("task.audit_requested", reduce_metadata_only),
    reducer_row("tool.call", reduce_tool_call),
    reducer_row("tool.result", reduce_tool_result),
    reducer_row("model.text", reduce_model_text),
    reducer_row("task.retry", reduce_retry),
    reducer_row("task.blocked", reduce_blocked),
    reducer_row("task.approval_requested", reduce_blocked),
    reducer_row("task.waiting", reduce_waiting),
    reducer_row("task.approval_resolved", reduce_approval_resolved),
    reducer_row("task.archived", reduce_archived),
    reducer_row("task.unarchived", reduce_unarchived),
    reducer_row("task.plan_updated", reduce_plan_updated),
    reducer_row("task.input", reduce_input),
    reducer_row("task.error", reduce_failed),
    reducer_row("task.failed", reduce_failed),
    reducer_row("checkpoint", reduce_checkpoint),
    reducer_row("checkpoint.edited", reduce_checkpoint_edited),
    reducer_row("checkpoint.rollback", reduce_checkpoint_rollback),
    reducer_row("checkpoint.branched", reduce_checkpoint_branched),
    reducer_row("checkpoint.removed", reduce_checkpoint_removed),
    reducer_row("task.memory_scanned", reduce_task_memory_scanned),
    reducer_row("task.child_changes_merged", reduce_task_child_changes_merged),
    reducer_row("task.closed", reduce_closed),
    reducer_row("task.accepted", reduce_manager_accepted),
    reducer_row("task.rejected", reduce_manager_rejected),
    reducer_row("review.receipt", reduce_review_receipt),
    reducer_row("task.model_switched", reduce_model_switched),
    reducer_row("task.workspace_rebound", reduce_workspace_rebound),
];

fn reduce_workspace_rebound(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    on_some(str_field(&entry.data, "workspaceCwd").filter(|v| !v.trim().is_empty()), |v| {
        acc.snap.workspace_cwd = Some(v)
    });
}

fn reduce_model_switched(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    on_some(str_field(d, "providerId").map(|v| v.trim().to_string()), |pid| {
        s.provider_id = (!pid.is_empty()).then_some(pid);
    });
    on_some(str_field(d, "modelOverride").map(|v| v.trim().to_string()), |model| {
        s.model_override = (!model.is_empty()).then_some(model);
    });
    let has_override = s.provider_id.is_some() || s.model_override.is_some();
    s.provider_override_pinned = mux::mux2(
        str_field(d, "overrideSource").as_deref() == Some("session_routing_sync"),
        false,
        has_override,
    );
}

fn reduce_manager_accepted(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let s = &mut acc.snap;
    s.accepted_delivery_event_id = str_field(&entry.data, "deliveryEventId");
    s.accepted_delivery_version = entry.data.get("deliveryVersion").and_then(Value::as_u64);
    s.manager_rejection_reason = None;
    apply_journal_status(
        s,
        TaskJournalStatusFacts::new(TaskJournalStatusTrigger::ManagerAccepted, s.status),
    );
    s.stage = Some(mux::mux2(
        s.status == TaskStatus::Succeeded,
        TaskStage::Closed,
        TaskStage::Executing,
    ));
    s.proxy_agent = None;
    s.waiting_question = None;
    s.pending_ask = None;
    reconcile_snapshot_plan_steps_on_terminal(&mut s.plan_steps, s.status == TaskStatus::Succeeded);
}

fn reduce_manager_rejected(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let s = &mut acc.snap;
    s.accepted_delivery_event_id = None;
    s.accepted_delivery_version = None;
    s.manager_rejection_reason = str_field(&entry.data, "reason");
    apply_journal_status(
        s,
        TaskJournalStatusFacts::new(TaskJournalStatusTrigger::ManagerRejected, s.status),
    );
    s.stage = Some(TaskStage::Executing);
    s.delivery_version = entry
        .data
        .get("nextDeliveryVersion")
        .and_then(Value::as_u64)
        .unwrap_or(s.delivery_version);
    s.delivery_outcome = None;
    s.proxy_agent = None;
    s.waiting_question = None;
    s.pending_ask = None;
    reconcile_snapshot_plan_steps_on_terminal(&mut s.plan_steps, s.status == TaskStatus::Succeeded);
}

impl JsonlStore {
    /// Fold an already-read Journal prefix with exactly the normal task reducers.
    pub fn task_snapshot_from_entries(task_id: &str, entries: &[JournalEntry]) -> Option<TaskSnapshot> {
        let mut acc = TaskSnapshotAcc::new(task_id);
        for entry in entries { acc.apply_entry(entry); }
        acc.into_output().map(|(snapshot, _, _)| snapshot)
    }

    pub fn rebuild_task_snapshot(&self, task_id: &str) -> Option<TaskSnapshot> {
        self.rebuild_task_snapshot_with_wakeups(task_id)
            .map(|(snap, _, _)| snap)
    }

    fn fold_snapshot_line(acc: &mut TaskSnapshotAcc, trimmed: &str) -> Result<(), serde_json::Error> {
        let light = serde_json::from_str::<LightJournalLine<'_>>(trimmed)?;
        let recognized = appsdk_table_engine::find_rule(TASK_JOURNAL_REDUCER_TABLE, |r| {
            r.0 == light.kind.as_ref()
        })
        .expect("TASK_JOURNAL_REDUCER_TABLE must be conflict-free")
        .is_some();
        let parsed_entry = recognized
            .then(|| serde_json::from_str::<JournalEntry>(trimmed))
            .transpose()?;
        on_some(parsed_entry, |entry| acc.apply_entry_owned(entry));
        when(!recognized, || acc.apply_light_meta(&light));
        Ok(())
    }

    fn record_task_journal_corruption(&self, path: &std::path::Path, message: String) {
        self.corrupt_journal_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path.to_path_buf(), message);
    }

    /// Returns and clears the last corrupt-line marker recorded while folding this task's journal.
    /// Boot recovery uses this to surface degraded WAL recovery instead of silently skipping lines.
    pub fn take_task_journal_corruption(&self, task_id: &str) -> Option<String> {
        self.corrupt_journal_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.journal_path(task_id))
    }

    fn fold_archived_task_snapshot_str(
        &self,
        task_id: &str,
        raw: &str,
    ) -> Option<(TaskSnapshot, Option<String>, Option<(String, String)>)> {
        let path = self.journal_path(task_id);
        let mut acc = TaskSnapshotAcc::new(task_id);
        for line in raw.lines() {
            let trimmed = line.trim();
            when(!trimmed.is_empty(), || {
                on_some(Self::fold_snapshot_line(&mut acc, trimmed).err(), |err| {
                    let message = format!("malformed archived snapshot line: {err}");
                    eprintln!("[ha-store] skipped {message} for {task_id}");
                    self.record_task_journal_corruption(&path, message);
                });
            });
        }
        acc.into_output()
    }

    pub fn rebuild_task_snapshot_with_wakeups(
        &self,
        task_id: &str,
    ) -> Option<(TaskSnapshot, Option<String>, Option<(String, String)>)> {
        use std::io::{BufRead, Seek, SeekFrom};
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let path = self.journal_path(task_id);
        let file_res = std::fs::File::open(&path);
        let is_not_found = file_res
            .as_ref()
            .err()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        when(is_not_found, || {
            self.snapshot_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&path);
        });
        on_some(
            file_res
                .as_ref()
                .err()
                .filter(|e| e.kind() != std::io::ErrorKind::NotFound),
            |e| {
                eprintln!(
                    "[ha-store] snapshot open error on {}: {e}",
                    path.display()
                );
            },
        );
        let Ok(mut file) = file_res else {
            return is_not_found
                .then(|| self.read_archived_task_file_text(&path))
                .flatten()
                .and_then(|raw| self.fold_archived_task_snapshot_str(task_id, &raw));
        };
        let Ok(meta) = file.metadata() else {
            return None;
        };

        #[cfg(unix)]
        let (dev, ino) = (meta.dev(), meta.ino());
        #[cfg(not(unix))]
        let (dev, ino) = (0u64, 0u64);
        let file_len = meta.len();

        #[cfg(unix)]
        let cached_opt = self
            .snapshot_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&path)
            .cloned();
        #[cfg(not(unix))]
        let cached_opt: Option<CachedTaskSnapshotAcc> = None;

        let cached_same = cached_opt.filter(|c| c.dev == dev && c.ino == ino);
        let full_cached = cached_same
            .as_ref()
            .filter(|c| c.committed_offset == file_len)
            .is_some();
        let full_output = full_cached.then(|| {
            cached_same
                .clone()
                .and_then(|c| c.acc.into_output())
        }).flatten();

        mux::mux2_lazy(
            full_cached,
            (),
            |_| full_output,
            |_| {
                let (mut acc, mut committed_offset) = cached_same
                    .filter(|c| c.committed_offset < file_len)
                    .map_or_else(
                        || (TaskSnapshotAcc::new(task_id), 0u64),
                        |c| (c.acc, c.committed_offset),
                    );

                let seek_failed = committed_offset > 0
                    && file.seek(SeekFrom::Start(committed_offset)).is_err();
                when(seek_failed, || {
                    acc = TaskSnapshotAcc::new(task_id);
                    committed_offset = 0;
                });
                let reset_ok = !seek_failed || file.seek(SeekFrom::Start(0)).is_ok();
                let Some(()) = reset_ok.then_some(()) else {
                    return None;
                };

                let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
                let mut line = String::new();
                let mut trailing_unterminated: Option<String> = None;
                let mut read_error = false;
                loop {
                    line.clear();
                    let read = reader.read_line(&mut line);
                    on_some(read.as_ref().err(), |e| {
                        eprintln!(
                            "[ha-store] incremental replay read error on {}: {e}",
                            path.display()
                        );
                        read_error = true;
                    });
                    let Some(n) = read.ok() else {
                        break;
                    };
                    let Some(()) = (n > 0).then_some(()) else {
                        break;
                    };
                    let ended = line.ends_with('\n');
                    let trimmed = line.trim();
                    when(ended, || {
                        committed_offset = committed_offset.saturating_add(n as u64);
                        when(!trimmed.is_empty(), || {
                            let fold_res = Self::fold_snapshot_line(&mut acc, trimmed);
                            on_some(fold_res.err(), |err| {
                                let message = format!("corrupt mid-file JSONL line skipped: {err}");
                                eprintln!("[ha-store] {message} in {}", path.display());
                                self.record_task_journal_corruption(&path, message);
                            });
                        });
                    });
                    when(!ended, || {
                        on_some(
                            (!trimmed.is_empty()).then(|| trimmed.to_string()),
                            |tail| trailing_unterminated = Some(tail),
                        );
                    });
                    let Some(()) = ended.then_some(()) else {
                        break;
                    };
                    when(line.capacity() > 1024 * 1024, || line = String::new());
                }

                #[cfg(unix)]
                when(!read_error, || {
                    let mut cache = self
                        .snapshot_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let already_newer = cache.get(&path).is_some_and(|c| {
                        c.dev == dev && c.ino == ino && c.committed_offset > committed_offset
                    });
                    when(!already_newer, || {
                        cache.insert(
                            path.clone(),
                            CachedTaskSnapshotAcc {
                                dev,
                                ino,
                                committed_offset,
                                acc: acc.clone(),
                            },
                        );
                    });
                });

                on_some(trailing_unterminated, |tail| {
                    let fold_res = Self::fold_snapshot_line(&mut acc, &tail);
                    on_some(fold_res.err(), |err| {
                        eprintln!(
                            "[ha-store] corrupt trailing JSONL line in {} skipped: {err}",
                            path.display()
                        );
                    });
                });
                acc.into_output()
            },
        )
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn entry(seq: u64, kind: &str, pairs: &[(&str, Value)]) -> JournalEntry {
        JournalEntry {
            seq,
            ts: "2026-12-18T00:00:00Z".to_string(),
            kind: kind.to_string(),
            data: pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.clone()))
                .collect(),
        }
    }

    fn snapshot_status(entries: &[JournalEntry]) -> TaskStatus {
        JsonlStore::task_snapshot_from_entries("t1", entries)
            .expect("snapshot must exist")
            .status
    }

    #[test]
    fn journal_fold_derives_status_from_shared_table() {
        let created = entry(1, "task.created", &[]);
        assert_eq!(snapshot_status(&[created.clone()]), TaskStatus::Created);

        let started = entry(2, "task.started", &[]);
        let failed = entry(3, "task.failed", &[("code", Value::String("x".into()))]);
        assert_eq!(
            snapshot_status(&[created.clone(), started.clone(), failed.clone()]),
            TaskStatus::Failed
        );

        let handoff_requeue = entry(
            4,
            "task.handoff",
            &[
                ("toOwner", Value::String("worker".into())),
                ("stage", Value::String("executing".into())),
            ],
        );
        assert_eq!(
            snapshot_status(&[created.clone(), started.clone(), failed, handoff_requeue]),
            TaskStatus::Queued
        );

        let handoff_review = entry(
            5,
            "task.handoff",
            &[
                ("toOwner", Value::String("user".into())),
                ("stage", Value::String("ready_for_review".into())),
            ],
        );
        assert_eq!(
            snapshot_status(&[created.clone(), started.clone(), handoff_review]),
            TaskStatus::ReadyForReview
        );

        let waiting = entry(
            6,
            "task.waiting",
            &[("askedBy", Value::String("user".into()))],
        );
        assert_eq!(
            snapshot_status(&[created, started, waiting]),
            TaskStatus::Waiting
        );
    }

    #[test]
    fn checkpoint_placeholder_title_sync_table_covers_all_8_combinations_uniquely() {
        for current_title_is_placeholder in [false, true] {
            for checkpoint_is_non_rollback in [false, true] {
                for checkpoint_title_is_clean in [false, true] {
                    let actual = evaluate_checkpoint_placeholder_title_sync(
                        CheckpointPlaceholderTitleSyncFacts {
                            current_title_is_placeholder,
                            checkpoint_is_non_rollback,
                            checkpoint_title_is_clean,
                        },
                    );
                    let expected = if current_title_is_placeholder
                        && checkpoint_is_non_rollback
                        && checkpoint_title_is_clean
                    {
                        CheckpointPlaceholderTitleSyncAction::PromoteCheckpointTitle
                    } else {
                        CheckpointPlaceholderTitleSyncAction::KeepCurrentTitle
                    };
                    assert_eq!(actual, expected);
                }
            }
        }
        assert_eq!(
            resolve_checkpoint_placeholder_title_sync(
                ha_types::PENDING_REQUIREMENT_TITLE,
                "succeeded",
                "## 「实测确认 DDG 10/10 明文 URL」",
            )
            .as_deref(),
            Some("实测确认 DDG 10/10 明文 URL")
        );
        assert_eq!(
            resolve_checkpoint_placeholder_title_sync(
                "已有正式标题",
                "succeeded",
                "不应覆盖",
            ),
            None
        );
        assert_eq!(
            resolve_checkpoint_placeholder_title_sync(
                ha_types::PENDING_REQUIREMENT_TITLE,
                "rollback",
                "不应提升",
            ),
            None
        );
        assert_eq!(
            resolve_checkpoint_placeholder_title_sync(
                ha_types::PENDING_REQUIREMENT_TITLE,
                "succeeded",
                "已完成",
            ),
            None
        );
    }

    #[test]
    fn approval_resolution_and_manager_decision_follow_shared_table() {
        let created = entry(1, "task.created", &[]);
        let rejected = entry(
            2,
            "task.approval_resolved",
            &[("decision", Value::String("rejected".into()))],
        );
        assert_eq!(
            snapshot_status(&[created.clone(), rejected]),
            TaskStatus::Failed
        );

        let approved = entry(
            3,
            "task.approval_resolved",
            &[("decision", Value::String("approved".into()))],
        );
        assert_eq!(
            snapshot_status(&[created.clone(), approved]),
            TaskStatus::Queued
        );

        let accepted = entry(4, "task.accepted", &[]);
        assert_eq!(
            snapshot_status(&[created.clone(), accepted]),
            TaskStatus::Succeeded
        );

        let manager_rejected = entry(5, "task.rejected", &[]);
        assert_eq!(
            snapshot_status(&[created, manager_rejected]),
            TaskStatus::ReadyForReview
        );
    }

    #[test]
    fn checkpoint_version_fields_survive_legacy_and_versioned_snapshot_folds() {
        let created = entry(1, "task.created", &[]);
        let legacy_ckpt = entry(
            2,
            "checkpoint",
            &[
                ("checkpointId", Value::String("ckpt-legacy".into())),
                ("outcome", Value::String("continued".into())),
                ("summary", Value::String("Legacy pre-versioned summary".into())),
                ("turnCount", Value::from(1u64)),
            ],
        );
        let legacy_snap = JsonlStore::task_snapshot_from_entries("t-ver", &[created.clone(), legacy_ckpt])
            .expect("legacy snapshot must fold cleanly");
        let folded_legacy = legacy_snap.checkpoint.expect("legacy checkpoint present");
        assert_eq!(folded_legacy.policy_version, None);
        assert_eq!(folded_legacy.tool_schema_version, None);
        assert_eq!(folded_legacy.summary, "Legacy pre-versioned summary");

        let versioned_ckpt = entry(
            3,
            "checkpoint",
            &[
                ("checkpointId", Value::String("ckpt-v1".into())),
                ("outcome", Value::String("continued".into())),
                ("summary", Value::String("Versioned summary".into())),
                ("turnCount", Value::from(2u64)),
                ("policyVersion", Value::String(ha_types::CURRENT_POLICY_VERSION.into())),
                (
                    "toolSchemaVersion",
                    Value::String(ha_types::CURRENT_TOOL_SCHEMA_VERSION.into()),
                ),
            ],
        );
        let edited = entry(
            4,
            "checkpoint.edited",
            &[
                ("checkpointId", Value::String("ckpt-v1".into())),
                ("summary", Value::String("Edited versioned summary".into())),
            ],
        );
        let versioned_snap = JsonlStore::task_snapshot_from_entries(
            "t-ver",
            &[created, versioned_ckpt, edited],
        )
        .expect("versioned snapshot must fold cleanly");
        let folded_v1 = versioned_snap
            .checkpoint
            .as_ref()
            .expect("versioned checkpoint present");
        assert_eq!(folded_v1.summary, "Edited versioned summary");
        assert_eq!(
            folded_v1.policy_version.as_deref(),
            Some(ha_types::CURRENT_POLICY_VERSION)
        );
        assert_eq!(
            folded_v1.tool_schema_version.as_deref(),
            Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION)
        );

        let preview = snapshot_after_checkpoint(
            &versioned_snap,
            &CheckpointData {
                checkpoint_id: "ckpt-preview".into(),
                outcome: "continued".into(),
                summary: "Preview checkpoint".into(),
                turn_count: 3,
                policy_version: Some("policy-v2".into()),
                tool_schema_version: Some("tool-schema-v2".into()),
                ..Default::default()
            },
        );
        let preview_ckpt = preview.checkpoint.expect("preview checkpoint present");
        assert_eq!(preview_ckpt.policy_version.as_deref(), Some("policy-v2"));
        assert_eq!(
            preview_ckpt.tool_schema_version.as_deref(),
            Some("tool-schema-v2")
        );
    }

    #[test]
    fn reduce_input_wait_table_covers_all_8_combinations_uniquely() {
        for is_human in [false, true] {
            for is_waiting_user_stage in [false, true] {
                for has_pending_approval in [false, true] {
                    let actual = evaluate_reduce_input_wait(ReduceInputWaitFacts {
                        is_human,
                        is_waiting_user_stage,
                        has_pending_approval,
                    });
                    let expected = if is_human || (!is_waiting_user_stage && !has_pending_approval) {
                        ReduceInputWaitAction::ClearWaitAndRestoreOwner
                    } else {
                        ReduceInputWaitAction::PreserveHumanWait
                    };
                    assert_eq!(actual, expected);
                }
            }
        }
    }

    #[test]
    fn reduce_input_preserves_human_wait_on_non_human_input_and_clears_on_human_reply() {
        let approval = serde_json::json!({
            "approvalId": "apr-ficlash",
            "kind": "feedback",
            "reason": "确认重启代理？",
            "requestedBy": "proj-a:explicit",
            "originInitiator": "proj-a:explicit",
            "escalationChain": ["human"],
            "currentApprover": "human",
            "requiresHuman": true,
            "createdAt": "2026-12-28T00:00:00Z"
        });
        let created = entry(
            1,
            "task.created",
            &[("agentKey", Value::String("proj-a:explicit".into()))],
        );
        let waiting = entry(
            2,
            "task.waiting",
            &[
                ("askedBy", Value::String("proj-a:explicit".into())),
                ("question", Value::String("确认重启代理？".into())),
                ("approval", approval),
            ],
        );
        let exec_input = entry(
            3,
            "task.input",
            &[
                ("source", Value::String("managed_exec".into())),
                ("isHumanOrigin", Value::Bool(false)),
                ("text", Value::String("command timed out".into())),
                ("deliveryEventId", Value::String("exec-batch-1".into())),
            ],
        );
        let outcome_input = entry(
            4,
            "task.input",
            &[
                ("source", Value::String("task_outcome".into())),
                ("isHumanOrigin", Value::Bool(false)),
                ("text", Value::String("child outcome".into())),
                ("deliveryEventId", Value::String("outcome-1".into())),
            ],
        );
        let snap_after_non_human = JsonlStore::task_snapshot_from_entries(
            "t-ficlash",
            &[created.clone(), waiting.clone(), exec_input.clone(), outcome_input],
        )
        .expect("snapshot must exist");
        assert_eq!(snap_after_non_human.status, TaskStatus::Waiting);
        assert_eq!(snap_after_non_human.stage, Some(TaskStage::WaitingUser));
        assert_eq!(snap_after_non_human.current_owner.as_deref(), Some("user"));
        assert!(snap_after_non_human.pending_approval.is_some());
        assert!(snap_after_non_human.pending_ask.is_some());
        assert_eq!(
            snap_after_non_human.waiting_question.as_deref(),
            Some("确认重启代理？")
        );
        assert!(snap_after_non_human
            .consumed_delivery_ids
            .contains(&"exec-batch-1".to_string()));
        assert!(snap_after_non_human
            .consumed_delivery_ids
            .contains(&"outcome-1".to_string()));

        let human_reply = entry(
            5,
            "task.input",
            &[
                ("source", Value::String("answer".into())),
                ("isHumanOrigin", Value::Bool(true)),
                ("isAnswer", Value::Bool(true)),
                ("text", Value::String("确认重启".into())),
            ],
        );
        let snap_after_human = JsonlStore::task_snapshot_from_entries(
            "t-ficlash",
            &[created, waiting, exec_input, human_reply],
        )
        .expect("snapshot must exist");
        assert_eq!(snap_after_human.stage, Some(TaskStage::Executing));
        assert_eq!(
            snap_after_human.current_owner.as_deref(),
            Some("proj-a:explicit")
        );
        assert!(snap_after_human.pending_approval.is_none());
        assert!(snap_after_human.pending_ask.is_none());
        assert!(snap_after_human.waiting_question.is_none());
        assert!(snap_after_human.last_input_is_human_origin);
    }

    #[test]
    fn reduce_input_non_human_still_clears_stale_wait_without_waiting_user_or_approval() {
        let created = entry(
            1,
            "task.created",
            &[("agentKey", Value::String("proj-a:implicit".into()))],
        );
        let stale_wait = entry(
            2,
            "task.waiting",
            &[
                ("askedBy", Value::String("proj-a:implicit".into())),
                ("question", Value::String("stale internal wait".into())),
            ],
        );
        let non_human_input = entry(
            3,
            "task.input",
            &[
                ("source", Value::String("managed_exec".into())),
                ("isHumanOrigin", Value::Bool(false)),
                ("text", Value::String("exec finished".into())),
            ],
        );
        let snap = JsonlStore::task_snapshot_from_entries("t-stale", &[created, stale_wait, non_human_input])
            .expect("snapshot must exist");
        assert!(snap.pending_approval.is_none());
        assert!(snap.pending_ask.is_none());
        assert!(snap.waiting_question.is_none());
        assert_eq!(snap.current_owner.as_deref(), Some("proj-a:implicit"));
    }

    #[test]
    fn replay_auto_closes_open_plan_steps_on_terminal_closed_and_failed_events() {
        let mk_entry = |seq: u64, kind: &str, data: serde_json::Value| JournalEntry {
            seq,
            ts: format!("2026-12-27T00:00:0{seq}Z"),
            kind: kind.into(),
            data: data
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        };
        let plan_data = serde_json::json!({
            "steps": [
                { "id": "s1", "title": "A", "status": "done" },
                { "id": "s2", "title": "B", "status": "in_progress" },
                { "id": "s3", "title": "C", "status": "pending" },
                { "id": "s4", "title": "D", "status": "edited" },
                { "id": "s5", "title": "E", "status": "removed" }
            ]
        });
        let succeeded_snap = JsonlStore::task_snapshot_from_entries(
            "task-plan-ok",
            &[
                mk_entry(1, "task.created", serde_json::json!({ "title": "T" })),
                mk_entry(2, "task.plan_updated", plan_data.clone()),
                mk_entry(3, "task.closed", serde_json::json!({ "outcome": "succeeded" })),
            ],
        )
        .expect("fold succeeded");
        let statuses_ok: Vec<_> = succeeded_snap.plan_steps.iter().map(|s| s.status).collect();
        assert_eq!(
            statuses_ok,
            vec![
                PlanStepStatus::Done,
                PlanStepStatus::Done,
                PlanStepStatus::Done,
                PlanStepStatus::Done,
                PlanStepStatus::Removed,
            ]
        );

        let failed_snap = JsonlStore::task_snapshot_from_entries(
            "task-plan-fail",
            &[
                mk_entry(1, "task.created", serde_json::json!({ "title": "T" })),
                mk_entry(2, "task.plan_updated", plan_data),
                mk_entry(3, "task.failed", serde_json::json!({ "code": "err", "message": "boom" })),
            ],
        )
        .expect("fold failed");
        let statuses_fail: Vec<_> = failed_snap.plan_steps.iter().map(|s| s.status).collect();
        assert_eq!(
            statuses_fail,
            vec![
                PlanStepStatus::Done,
                PlanStepStatus::Skipped,
                PlanStepStatus::Skipped,
                PlanStepStatus::Skipped,
                PlanStepStatus::Removed,
            ]
        );
    }

    #[test]
    fn replay_reconciles_plan_steps_on_approval_rejection_and_locks_post_close_plan_update() {
        let mk_entry = |seq: u64, kind: &str, data: serde_json::Value| JournalEntry {
            seq,
            ts: format!("2026-12-30T00:00:0{seq}Z"),
            kind: kind.into(),
            data: data
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        };
        let open_plan = serde_json::json!({
            "steps": [
                { "id": "s1", "title": "A", "status": "done" },
                { "id": "s2", "title": "B", "status": "in_progress" },
                { "id": "s3", "title": "C", "status": "pending" }
            ]
        });

        // 1. Approval rejection folds open plan steps to Skipped in the single WAL reducer.
        let rejected = JsonlStore::task_snapshot_from_entries(
            "task-reject-plan",
            &[
                mk_entry(1, "task.created", serde_json::json!({ "title": "Subtask" })),
                mk_entry(2, "task.plan_updated", open_plan.clone()),
                mk_entry(3, "task.blocked", serde_json::json!({ "reason": "need approval" })),
                mk_entry(4, "task.approval_resolved", serde_json::json!({ "decision": "rejected", "reason": "denied" })),
            ],
        )
        .expect("fold rejected");
        let rejected_statuses: Vec<_> = rejected.plan_steps.iter().map(|s| s.status).collect();
        assert_eq!(
            rejected_statuses,
            vec![
                PlanStepStatus::Done,
                PlanStepStatus::Skipped,
                PlanStepStatus::Skipped,
            ]
        );

        // 2. Late task.plan_updated after task.closed stays locked and never resurrects in_progress.
        let post_close = JsonlStore::task_snapshot_from_entries(
            "task-post-close-plan",
            &[
                mk_entry(1, "task.created", serde_json::json!({ "title": "Closed" })),
                mk_entry(2, "task.closed", serde_json::json!({ "outcome": "failed" })),
                mk_entry(3, "task.plan_updated", open_plan.clone()),
            ],
        )
        .expect("fold post-close");
        assert!(
            post_close.plan_steps.is_empty(),
            "late task.plan_updated after task.closed must remain locked: {:?}",
            post_close.plan_steps
        );

        // 3. Terminal Succeeded + Executing snapshot (via checkpoint) locks late plan updates
        //    and never leaks open plan steps out of into_output.
        let succeeded_exec = JsonlStore::task_snapshot_from_entries(
            "task-succeeded-exec-plan",
            &[
                mk_entry(1, "task.created", serde_json::json!({ "title": "Main", "stage": "executing" })),
                mk_entry(2, "task.plan_updated", open_plan.clone()),
                mk_entry(3, "checkpoint", serde_json::json!({ "checkpointId": "ck-1", "outcome": "succeeded", "summary": "done" })),
                mk_entry(4, "task.plan_updated", open_plan),
            ],
        )
        .expect("fold succeeded executing");
        assert_eq!(succeeded_exec.status, TaskStatus::Succeeded);
        let succeeded_statuses: Vec<_> = succeeded_exec.plan_steps.iter().map(|s| s.status).collect();
        assert_eq!(
            succeeded_statuses,
            vec![
                PlanStepStatus::Done,
                PlanStepStatus::Done,
                PlanStepStatus::Done,
            ]
        );
    }

    #[test]
    fn reduce_updated_sets_and_clears_interactive_mode() {
        let mk_entry = |seq: u64, kind: &str, data: serde_json::Value| JournalEntry {
            seq,
            ts: format!("2026-12-27T00:00:0{seq}Z"),
            kind: kind.into(),
            data: data
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        };
        let snap = JsonlStore::task_snapshot_from_entries(
            "task-tm-mode",
            &[
                mk_entry(1, "task.created", serde_json::json!({ "title": "T" })),
                mk_entry(2, "task.updated", serde_json::json!({ "interactiveMode": "tech_master" })),
            ],
        )
        .expect("fold set interactiveMode");
        assert_eq!(snap.interactive_mode, Some(ha_types::InteractiveMode::TechMaster));

        let cleared = JsonlStore::task_snapshot_from_entries(
            "task-tm-mode",
            &[
                mk_entry(1, "task.created", serde_json::json!({ "title": "T", "interactiveMode": "tech_master" })),
                mk_entry(2, "task.updated", serde_json::json!({ "interactiveMode": serde_json::Value::Null })),
            ],
        )
        .expect("fold clear interactiveMode");
        assert_eq!(cleared.interactive_mode, None);
    }
}
