use crate::JsonlStore;
use ha_types::{
    CheckpointData, DeliveryOutcome, ImageAttachment, JournalEntry, SubagentRole,
    TaskAuthorityRole, TaskErrorInfo, TaskParticipant, TaskSnapshot, TaskStage, TaskStatus,
};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;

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
    #[allow(dead_code)]
    seq: u64,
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
    last_review_wakeup: Option<String>,
    participant_map: BTreeMap<String, TaskParticipant>,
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
            uncheckpointed_delivery_write: false,
            snap: TaskSnapshot {
                task_id: task_id.to_string(),
                title: task_id.to_string(),
                directive: String::new(),
                project_id: None,
                parent_task_id: None,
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
                task_kind: None,
                task_category: ha_types::TaskCategory::Standard,
                dispatch_purpose: None,
                provider_id: None,
                model_override: None,
                depends_on: Vec::new(),
                dependency_requirements: BTreeMap::new(),
                accepted_delivery_event_id: None,
                accepted_delivery_version: None,
                manager_rejection_reason: None,
                write_scope: Vec::new(),
                images: Vec::new(),
                agent_key: None,
                workspace_cwd: None,
                status: TaskStatus::Created,
                output: String::new(),
                turn_count: 0,
                retry_count: 0,
                created_at: String::new(),
                updated_at: String::new(),
                checkpoint: None,
                checkpoints: Vec::new(),
                failed_attempts: Vec::new(),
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
        if !self.has_any {
            self.has_any = true;
            self.snap.created_at = ts.to_string();
        }
        self.snap.updated_at.clear();
        self.snap.updated_at.push_str(ts);
        if let Some(ep) = owner_epoch {
            if ep >= self.snap.owner_epoch {
                self.snap.owner_epoch = ep;
            }
        }
        if let Some(rcid) = resume_checkpoint_id.filter(|s| !s.is_empty()) {
            self.snap.resume_checkpoint_id = Some(rcid.to_string());
        }
        if let Some(bseq) = last_board_seq {
            self.snap.last_board_seq = Some(
                self.snap
                    .last_board_seq
                    .map_or(bseq, |prev| prev.max(bseq)),
            );
        }
        if let Some(wake_on) = wake_on_board
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
        {
            self.snap.wake_on_board = Some(wake_on);
        }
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
        if let Some(row) = appsdk_table_engine::find_rule(TASK_JOURNAL_REDUCER_TABLE, |r| {
            r.kind == entry.kind.as_str()
        })
        .expect("TASK_JOURNAL_REDUCER_TABLE must be conflict-free")
        {
            (row.apply)(self, entry);
        }
    }

    fn apply_entry_owned(&mut self, mut entry: JournalEntry) {
        if matches!(entry.kind.as_str(), "checkpoint" | "review.receipt") {
            let d = &entry.data;
            self.apply_common_meta(
                &entry.ts,
                d.get("ownerEpoch").and_then(Value::as_u64),
                d.get("resumeCheckpointId").and_then(Value::as_str),
                d.get("lastBoardSeq").and_then(Value::as_u64),
                d.get("wakeOnBoard").and_then(Value::as_str),
            );
            let data = std::mem::take(&mut entry.data);
            if entry.kind == "checkpoint" {
                reduce_checkpoint_from_map(self, &entry.ts, data);
            } else {
                reduce_review_receipt_from_map(self, data);
            }
        } else {
            self.apply_entry(&entry);
        }
    }

    fn into_output(mut self) -> Option<(TaskSnapshot, Option<String>, Option<String>)> {
        if !self.has_any || !self.has_created {
            return None;
        }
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
        if !trimmed.is_empty() && !dst.iter().any(|x| x.eq_ignore_ascii_case(trimmed)) {
            dst.push(trimmed.to_string());
        }
    }
}

fn record_consumed_delivery_id(list: &mut Vec<String>, raw_id: &str) {
    let clean = raw_id.trim();
    if !clean.is_empty() && !list.iter().any(|x| x == clean) {
        list.push(clean.to_string());
    }
}

fn record_accounted_delivery_source(snap: &mut TaskSnapshot, raw_token: &str) -> bool {
    let clean = raw_token.trim();
    if clean.is_empty() || snap.accounted_delivery_sources.iter().any(|x| x == clean) {
        return false;
    }
    snap.accounted_delivery_sources.push(clean.to_string());
    snap.delivery_version = snap.delivery_version.saturating_add(1);
    true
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
    if let Some(sig) = str_field(&entry.data, "signature") {
        acc.last_patrol_wakeup = Some(sig);
    }
}

fn reduce_review_wakeup(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    if let Some(sig) = str_field(&entry.data, "signature") {
        acc.last_review_wakeup = Some(sig);
    }
}

fn reduce_created(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    acc.has_created = true;
    let d = &entry.data;
    let s = &mut acc.snap;
    if let Some(v) = str_field(d, "title") {
        s.title = v;
    }
    if let Some(v) = str_field(d, "directive") {
        s.directive = v;
    }
    if let Some(v) = str_field(d, "agentKey") {
        s.agent_key = Some(v);
    }
    if let Some(v) = str_field(d, "workspaceCwd") {
        s.workspace_cwd = Some(v);
    }
    if let Some(v) = str_field(d, "projectId") {
        s.project_id = Some(v);
    }
    if let Some(v) = str_field(d, "parentTaskId") {
        s.parent_task_id = Some(v);
    }
    if let Some(v) = str_field(d, "ticketId") {
        s.ticket_id = Some(v);
    }
    if let Some(arr) = str_vec_field(d, "bugIds") {
        merge_unique_bug_ids(&mut s.bug_ids, arr);
    }
    if let Some(ck) = str_field(d, "canonicalDispatchKind").filter(|x| !x.trim().is_empty()) {
        s.canonical_dispatch_kind = Some(ck);
    }
    if let Some(eid) = str_field(d, "deliveryEventId") {
        record_consumed_delivery_id(&mut s.consumed_delivery_ids, &eid);
    }
    if let Some(v) = str_field(d, "creatorId") {
        s.creator_id = Some(v);
    }
    if let Some(v) = str_field(d, "managerId") {
        s.manager_id = Some(v);
    }
    if let Some(v) = str_field(d, "leaderAgentKey").filter(|x| !x.trim().is_empty()) {
        s.leader_agent_key = Some(v);
    }
    if let Some(requirements) = d.get("dependencyRequirements").and_then(Value::as_object) {
        s.dependency_requirements = requirements.iter().filter_map(|(task_id, raw)| {
            serde_json::from_value::<ha_types::DependencyRequirement>(raw.clone())
                .ok().map(|requirement| (task_id.clone(), requirement))
        }).collect();
    }
    if let Some(v) = str_field(d, "currentOwner") {
        s.current_owner = Some(v);
    } else if s.current_owner.is_none() {
        s.current_owner = s.agent_key.clone();
    }
    if let Some(b) = d.get("requiresCreatorClose").and_then(Value::as_bool) {
        s.requires_creator_close = b;
    }
    if let Some(v) = d
        .get("subagentRole")
        .and_then(|v| serde_json::from_value::<SubagentRole>(v.clone()).ok())
    {
        s.subagent_role = Some(v);
    }
    if let Some(tk) = d
        .get("taskKind")
        .and_then(Value::as_str)
        .and_then(ha_types::TaskKind::parse_loose)
    {
        s.task_kind = Some(tk);
    }
    if let Some(tc) = d
        .get("taskCategory")
        .and_then(Value::as_str)
        .and_then(ha_types::TaskCategory::parse_loose)
    {
        s.task_category = tc;
    } else if s
        .agent_key
        .as_deref()
        .is_some_and(ha_types::is_design_agent_key)
        || s.manager_id
            .as_deref()
            .is_some_and(ha_types::is_design_agent_key)
    {
        s.task_category = ha_types::TaskCategory::DesignMember;
    }
    if let Some(dp) = d
        .get("dispatchPurpose")
        .and_then(|v| serde_json::from_value::<ha_types::DispatchPurpose>(v.clone()).ok())
    {
        s.dispatch_purpose = Some(dp);
    }
    if let Some(v) = str_field(d, "providerId").filter(|x| !x.trim().is_empty()) {
        s.provider_id = Some(v);
    }
    if let Some(v) = str_field(d, "modelOverride").filter(|x| !x.trim().is_empty()) {
        s.model_override = Some(v);
    }
    if let Some(arr) = str_vec_field(d, "dependsOn") {
        s.depends_on = arr;
    }
    if let Some(requirements) = d.get("dependencyRequirements").and_then(Value::as_object) {
        s.dependency_requirements = requirements.iter().filter_map(|(task_id, raw)| {
            serde_json::from_value::<ha_types::DependencyRequirement>(raw.clone())
                .ok().map(|requirement| (task_id.clone(), requirement))
        }).collect();
    }
    if let Some(required) = d.get("requiresManagerAcceptance").and_then(Value::as_bool) {
        s.requires_manager_acceptance = required;
    }
    if let Some(arr) = str_vec_field(d, "writeScope") {
        s.write_scope = arr;
    }
    if let Some(Ok(parsed)) = d
        .get("images")
        .map(|v| serde_json::from_value::<Vec<ImageAttachment>>(v.clone()))
    {
        s.images = parsed;
    }
    if s.owner_epoch == 0 {
        s.owner_epoch = 1;
    }
    s.stage = str_field(d, "stage")
        .and_then(|x| parse_stage(&x))
        .or(Some(TaskStage::Dispatching));
    s.status = TaskStatus::Created;
    s.last_input_is_human_origin =
        s.creator_id.as_deref() == Some("user") && s.task_category.is_standard();
    if let Some(arr) = d.get("participants").and_then(Value::as_array) {
        for p in arr {
            if let Ok(parsed) = serde_json::from_value::<TaskParticipant>(p.clone()) {
                acc.participant_map.insert(parsed.actor_id.clone(), parsed);
            }
        }
    }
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
    s.status = TaskStatus::Queued;
    s.proxy_agent = None;
    s.error = None;
    clear_wait_and_approval(s);
    if s.agent_key.is_some() {
        s.current_owner = s.agent_key.clone();
    }
}

fn reduce_updated(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    if let Some(v) = str_field(d, "title").filter(|x| !x.trim().is_empty()) {
        s.title = v;
    }
    if let Some(v) = str_field(d, "progressNote") {
        s.progress_note = Some(v);
    }
    if let Some(v) = str_field(d, "leaderAgentKey").filter(|x| !x.trim().is_empty()) {
        s.leader_agent_key = Some(v);
    }
    if let Some(st) = str_field(d, "stage")
        .and_then(|x| parse_stage(&x))
        .filter(|x| *x != TaskStage::Closed)
    {
        s.stage = Some(st);
    }
    if let Some(v) = str_field(d, "directive").filter(|x| !x.trim().is_empty()) {
        s.directive = v;
    }
    if let Some(v) = str_field(d, "ticketId").filter(|x| !x.trim().is_empty()) {
        s.ticket_id = Some(v);
    }
    if let Some(arr) = str_vec_field(d, "bugIds") {
        merge_unique_bug_ids(&mut s.bug_ids, arr);
    }
    if let Some(ck) = str_field(d, "canonicalDispatchKind").filter(|x| !x.trim().is_empty()) {
        s.canonical_dispatch_kind = Some(ck);
    }
    if let Some(do_str) = str_field(d, "deliveryOutcome") {
        if let Some(parsed) = DeliveryOutcome::parse_loose(&do_str) {
            s.delivery_outcome = Some(parsed);
        }
    }
    if let Some(sources) = str_vec_field(d, "accountedDeliverySources") {
        for tok in sources {
            if record_accounted_delivery_source(s, &tok) {
                acc.uncheckpointed_delivery_write |= tok.starts_with("self:write:");
            }
        }
    } else if d.get("bumpDeliveryVersion").and_then(Value::as_bool) == Some(true) {
        record_accounted_delivery_source(s, &format!("legacy-upd-seq:{}", entry.seq));
    }
    if let Some(ver) = d.get("deliveryVersion").and_then(Value::as_u64) {
        if ver > s.delivery_version {
            s.delivery_version = ver;
        }
    }
    if let Some(arr) = str_vec_field(d, "dependsOn") {
        s.depends_on = arr;
    }
    if let Some(required) = d.get("requiresManagerAcceptance").and_then(Value::as_bool) {
        s.requires_manager_acceptance = required;
    }
}

fn reduce_handoff(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    if let Some(to) = str_field(d, "toOwner") {
        acc.snap.current_owner = Some(to.clone());
        if to != "user" {
            if matches!(
                str_field(d, "stage").as_deref(),
                Some("executing" | "dispatching")
            ) {
                acc.snap.agent_key = Some(to.clone());
            }
            acc.participant_map
                .entry(to.clone())
                .or_insert_with(|| TaskParticipant {
                    actor_id: to,
                    role: TaskAuthorityRole::Executor,
                    joined_at: entry.ts.clone(),
                });
        }
    }
    let s = &mut acc.snap;
    s.proxy_agent = str_field(d, "proxyAgent");
    if let Some(st) = str_field(d, "stage").and_then(|x| parse_stage(&x)) {
        // Returning ownership does not complete a submitted delivery. The checkpoint's
        // manager-review status is already durable and takes precedence over a generic
        // leaf handoff stage of `closed` until the Manager accepts or rejects it.
        s.stage = Some(if s.status == TaskStatus::ReadyForReview && st == TaskStage::Closed {
            TaskStage::ReadyForReview
        } else {
            st
        });
    }
    if let Some(v) = str_field(d, "progressNote") {
        s.progress_note = Some(v);
    }
    if let Some(v) = str_field(d, "leaderAgentKey").filter(|x| !x.trim().is_empty()) {
        s.leader_agent_key = Some(v);
    }
    match s.stage {
        Some(TaskStage::ReadyForReview) => {
            s.status = TaskStatus::ReadyForReview;
            s.waiting_question = None;
            s.pending_ask = None;
        }
        Some(TaskStage::BlockedEscalated) => s.status = TaskStatus::Blocked,
        Some(TaskStage::WaitingUser) => s.status = TaskStatus::Waiting,
        Some(TaskStage::Executing | TaskStage::Dispatching) => {
            s.waiting_question = None;
            s.pending_ask = None;
            if matches!(
                s.status,
                TaskStatus::Stopped
                    | TaskStatus::Failed
                    | TaskStatus::Succeeded
                    | TaskStatus::Waiting
                    | TaskStatus::Blocked
            ) {
                s.status = TaskStatus::Queued;
            }
        }
        _ => {}
    }
}

fn reduce_legacy_lease_acquired(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    // Legacy journal compatibility: preserve owner attribution without synthesizing a lease.
    if let Some(h) = str_field(&entry.data, "holder") {
        acc.snap.current_owner = Some(h);
        acc.snap.proxy_agent = None;
    }
}

fn reduce_legacy_lease_released(_acc: &mut TaskSnapshotAcc, _: &JournalEntry) {}

fn reduce_queued(acc: &mut TaskSnapshotAcc, _: &JournalEntry) {
    let s = &mut acc.snap;
    if s.status != TaskStatus::Succeeded && s.stage != Some(TaskStage::Closed) {
        s.status = TaskStatus::Queued;
        if s.stage.is_none() || s.stage == Some(TaskStage::Dispatching) {
            s.stage = Some(TaskStage::Dispatching);
        }
    }
}

fn reduce_started(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    acc.has_started = true;
    let s = &mut acc.snap;
    if let Some(h) = str_field(&entry.data, "holder") {
        s.current_owner = Some(h);
        s.proxy_agent = None;
    }
    s.turn_count = s.turn_count.saturating_add(1);
    s.status = TaskStatus::Running;
    s.stage = Some(TaskStage::Executing);
    s.error = None;
    clear_wait_and_approval(s);
}

fn reduce_model_text(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    if let Some(t) = str_field(&entry.data, "text") {
        acc.snap.output.push_str(&t);
    }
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
    s.status = TaskStatus::Blocked;
    s.stage = Some(TaskStage::BlockedEscalated);
    match str_field(d, "executorDirective").filter(|x| !x.trim().is_empty()) {
        Some(executor_directive) => {
            s.waiting_question = Some(executor_directive.clone());
            s.executor_notice = Some(executor_directive);
        }
        None => {
            s.waiting_question = Some(
                str_field(d, "reason")
                    .or_else(|| str_field(d, "question"))
                    .unwrap_or_else(|| "任务受阻，等待权限或发起人审批".to_string()),
            );
        }
    }
    if let Some(Ok(ap)) = d
        .get("approval")
        .map(|v| serde_json::from_value::<ha_types::PendingApproval>(v.clone()))
    {
        s.pending_approval = Some(ap);
    }
    s.proxy_agent = str_field(d, "proxyAgent").or_else(|| s.creator_id.clone());
    if let Some(ref pa) = s.proxy_agent {
        if !pa.trim().is_empty() {
            s.current_owner = Some(pa.clone());
        }
    }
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
    if let Some(Ok(ap)) = d
        .get("approval")
        .map(|v| serde_json::from_value::<ha_types::PendingApproval>(v.clone()))
    {
        s.pending_approval = Some(ap);
    }
    let asked_by = str_field(d, "askedBy").or_else(|| str_field(d, "proxyAgent"));
    s.proxy_agent = str_field(d, "proxyAgent").or_else(|| s.creator_id.clone());
    let caller_can_wait_user = asked_by.as_deref().is_some_and(|k| {
        matches!(
            ha_types::ConsoleAgentRole::from_agent_key(k),
            ha_types::ConsoleAgentRole::Explicit
                | ha_types::ConsoleAgentRole::Ceo
                | ha_types::ConsoleAgentRole::Patrol
                | ha_types::ConsoleAgentRole::Auditor
        )
    }) && s
        .pending_approval
        .as_ref()
        .map(|ap| ap.requires_human)
        .unwrap_or(true);
    if caller_can_wait_user {
        s.status = TaskStatus::Waiting;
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
    } else {
        s.status = TaskStatus::Blocked;
        s.stage = Some(TaskStage::BlockedEscalated);
        s.pending_ask = None;
        if let Some(ref pa) = s.proxy_agent {
            if !pa.trim().is_empty() && pa != "user" {
                s.current_owner = Some(pa.clone());
            }
        }
    }
}

fn reduce_approval_resolved(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    s.executor_notice = None;
    clear_wait_and_approval(s);
    if let Some(eid) = str_field(d, "deliveryEventId") {
        record_consumed_delivery_id(&mut s.consumed_delivery_ids, &eid);
    }
    match str_field(d, "decision").unwrap_or_default().as_str() {
        "rejected" | "reject" => {
            s.status = TaskStatus::Failed;
            s.stage = Some(TaskStage::Closed);
            s.error = Some(TaskErrorInfo {
                code: "approval_rejected".to_string(),
                message: str_field(d, "note")
                    .or_else(|| str_field(d, "reason"))
                    .unwrap_or_else(|| "审批被明确拒绝，任务已失败并关闭".to_string()),
                retryable: false,
            });
        }
        "approved" | "approve" => {
            s.status = TaskStatus::Queued;
            s.stage = Some(TaskStage::Executing);
            s.proxy_agent = None;
            s.error = None;
            if s.agent_key.is_some() {
                s.current_owner = s.agent_key.clone();
            }
            if let Some(arr) = d.get("grantedPaths").and_then(Value::as_array) {
                for p in arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                {
                    if !s.approved_extra_paths.iter().any(|x| x == p) {
                        s.approved_extra_paths.push(p.to_string());
                    }
                }
            }
        }
        _ => {}
    }
}

fn reduce_archived(acc: &mut TaskSnapshotAcc, _: &JournalEntry) {
    acc.snap.archived = true;
}

fn reduce_unarchived(acc: &mut TaskSnapshotAcc, _: &JournalEntry) {
    acc.snap.archived = false;
}

fn reduce_plan_updated(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    if let Some(Ok(parsed)) = entry
        .data
        .get("steps")
        .map(|v| serde_json::from_value::<Vec<ha_types::PlanStep>>(v.clone()))
    {
        acc.snap.plan_steps = parsed;
    }
}

fn reduce_input(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let s = &mut acc.snap;
    s.executor_notice = None;
    clear_wait_and_approval(s);
    if let Some(ev_id) = str_field(&entry.data, "deliveryEventId")
        .or_else(|| str_field(&entry.data, "correlationKey"))
    {
        record_consumed_delivery_id(&mut s.consumed_delivery_ids, &ev_id);
    }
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
                || matches!(
                    str_field(&entry.data, "source").as_deref(),
                    Some("user" | "human" | "steer" | "answer" | "chat_reuse")
                )
        });
    s.last_input_is_human_origin = is_human;
    if s.directive.trim().is_empty() {
        if let Some(txt) = str_field(&entry.data, "text").filter(|x| !x.trim().is_empty()) {
            s.directive = txt;
        }
    }
    if s.current_owner.as_deref() == Some("user") {
        s.current_owner = s
            .agent_key
            .clone()
            .or_else(|| s.proxy_agent.clone())
            .or_else(|| s.creator_id.clone());
        s.proxy_agent = None;
    }
}

fn reduce_failed(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    s.status = TaskStatus::Failed;
    s.error = Some(TaskErrorInfo {
        code: str_field(d, "code").unwrap_or_else(|| entry.kind.clone()),
        message: str_field(d, "message")
            .or_else(|| str_field(d, "error"))
            .unwrap_or_else(|| "unknown error".to_string()),
        retryable: d.get("retryable").and_then(Value::as_bool).unwrap_or(false),
    });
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
    if s.stage == Some(TaskStage::Closed) {
        return CheckpointEffect::Locked;
    }
    let (_, stop, other) = CHECKPOINT_EFFECTS.iter().find(|(status, ..)| *status == s.status)
        .expect("all task statuses have a checkpoint effect");
    if result == TaskStatus::Stopped { *stop } else { *other }
}

fn reduce_checkpoint(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    reduce_checkpoint_from_map(acc, &entry.ts, entry.data.clone());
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
    if ckpt.outcome == "rollback" {
        return;
    }
    let result = serde_json::from_value::<TaskStatus>(Value::String(ckpt.outcome.clone()))
        .ok().filter(|status| status.is_terminal() || *status == TaskStatus::ReadyForReview);
    match checkpoint_effect(s, result) {
        CheckpointEffect::Locked if result != Some(s.status) => return,
        CheckpointEffect::Yield => {
            let status = result.expect("yield requires a task result");
            s.status = status;
            s.manager_rejection_reason = None;
            if status == TaskStatus::ReadyForReview {
                s.stage = Some(TaskStage::ReadyForReview);
            }
            if let Some(delivery) = delivery_outcome_str
                .as_deref()
                .and_then(DeliveryOutcome::parse_loose)
            {
                s.delivery_outcome = Some(delivery);
            }
        }
        CheckpointEffect::Evidence | CheckpointEffect::Locked => {}
    }
    // A legacy prefix without starts only has persisted checkpoint ordinals.
    // Once starts exist, old text-based ordinals cannot advance or rewind them.
    if acc.has_started {
        ckpt.turn_count = s.turn_count;
    } else {
        s.turn_count = s.turn_count.max(ckpt.turn_count);
    }
    if ckpt.created_at.trim().is_empty() {
        ckpt.created_at = entry_ts.to_string();
    }
    if ckpt.title.trim().is_empty() {
        let src = ckpt
            .compressed
            .as_ref()
            .and_then(|c| c.purpose.as_deref())
            .filter(|x| !x.trim().is_empty())
            .unwrap_or(&ckpt.summary)
            .replace('\n', " ");
        let t = src.trim();
        ckpt.title = if t.chars().count() <= 50 {
            t.to_string()
        } else {
            let mut clipped: String = t.chars().take(49).collect();
            clipped.push('…');
            clipped
        };
    }
    if ckpt.detail.trim().is_empty() {
        ckpt.detail = ckpt
            .compressed
            .as_ref()
            .and_then(|c| c.result.as_deref())
            .filter(|x| !x.trim().is_empty())
            .unwrap_or(&ckpt.summary)
            .to_string();
    }
    if let Some(status) = task_status_override {
        s.status = status;
        s.manager_rejection_reason = None;
        if status == TaskStatus::ReadyForReview {
            s.stage = Some(TaskStage::ReadyForReview);
        }
    }
    // The policy version travels with the checkpoint that produced the bytes, so replay
    // never guesses which verification rule applied to this entry.
    if let Some(changes) = ckpt
        .compressed
        .as_ref()
        .map(|c| c.file_changes.as_slice())
        .filter(|changes| !changes.is_empty())
    {
        // Same predicate as the write-time registration point, so the whole codebase has one
        // answer to "do these bytes count as a delivery source".
        let has_source = ha_types::file_changes_prove_delivery(changes, version);
        // A write already accounted as `self:write:` must not be counted twice by the
        // checkpoint that consumes it.
        if has_source && !acc.uncheckpointed_delivery_write {
            record_accounted_delivery_source(s, &format!("self:{}", ckpt.checkpoint_id));
        }
        acc.uncheckpointed_delivery_write = false;
    }
    s.resume_checkpoint_id = Some(ckpt.checkpoint_id.clone());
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
    for ckpt in &mut acc.snap.checkpoints {
        if ckpt.checkpoint_id == cid {
            if let Some(ref t) = new_title {
                ckpt.title = t.chars().take(50).collect();
            }
            if let Some(ref s) = new_summary {
                ckpt.summary = s.clone();
                if let Some(ref mut comp) = ckpt.compressed {
                    comp.summary = s.clone();
                }
            }
            if let Some(ref det) = new_detail {
                ckpt.detail = det.clone();
                if let Some(ref mut comp) = ckpt.compressed {
                    comp.result = Some(det.clone());
                }
            }
        }
    }
    if let Some(ref mut cur) = acc.snap.checkpoint {
        if cur.checkpoint_id == cid {
            if let Some(updated) = acc.snap.checkpoints.iter().find(|c| c.checkpoint_id == cid) {
                *cur = updated.clone();
            }
        }
    }
}

fn reduce_checkpoint_rollback(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let cid = str_field(d, "checkpointId").unwrap_or_else(|| format!("rollback-{}", entry.seq));
    acc.snap.failed_attempts.push(ha_types::FailedAttempt {
        checkpoint_id: cid,
        parent_checkpoint_id: str_field(d, "parentCheckpointId"),
        reason: str_field(d, "reason").unwrap_or_else(|| "探索回退".into()),
        purpose: str_field(d, "purpose"),
        summary: str_field(d, "summary").unwrap_or_default(),
        created_at: entry.ts.clone(),
    });
}

fn reduce_checkpoint_removed(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let Some(cid) = str_field(&entry.data, "checkpointId") else {
        return;
    };
    let s = &mut acc.snap;
    s.checkpoints.retain(|c| c.checkpoint_id != cid);
    if s.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()) == Some(cid.as_str()) {
        s.checkpoint = s.checkpoints.last().cloned();
        s.resume_checkpoint_id = s.checkpoint.as_ref().map(|c| c.checkpoint_id.clone());
    }
}

fn reduce_closed(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    if let Some(do_str) = str_field(d, "deliveryOutcome") {
        if let Some(parsed) = DeliveryOutcome::parse_loose(&do_str) {
            s.delivery_outcome = Some(parsed);
        }
    }
    s.status = match str_field(d, "outcome").as_deref() {
        Some("failed") => TaskStatus::Failed,
        Some("stopped") => TaskStatus::Stopped,
        _ => TaskStatus::Succeeded,
    };
    s.stage = Some(TaskStage::Closed);
    s.closed_by = str_field(d, "closedBy").or_else(|| s.creator_id.clone());
    s.closed_at = Some(entry.ts.clone());
    if let Some(ref cb) = s.closed_by {
        s.current_owner = Some(cb.clone());
    }
    s.proxy_agent = None;
    s.waiting_question = None;
    s.pending_ask = None;
}

fn reduce_review_receipt(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    reduce_review_receipt_from_map(acc, entry.data.clone());
}

fn reduce_review_receipt_from_map(acc: &mut TaskSnapshotAcc, data: BTreeMap<String, Value>) {
    let obj = Value::Object(data.into_iter().collect::<Map<_, _>>());
    if let Ok(rec) = serde_json::from_value::<ha_types::ReviewReceipt>(obj) {
        acc.snap.review_receipts.push(rec);
    }
}

pub struct TaskJournalReducerRow {
    pub kind: &'static str,
    apply: fn(&mut TaskSnapshotAcc, &JournalEntry),
}

const fn reducer_row(
    kind: &'static str,
    apply: fn(&mut TaskSnapshotAcc, &JournalEntry),
) -> TaskJournalReducerRow {
    TaskJournalReducerRow { kind, apply }
}

// @table:protocols object=TaskJournal module=ha_store protocol=task_journal dir=fold
pub static TASK_JOURNAL_REDUCER_TABLE: &[TaskJournalReducerRow] = &[
    reducer_row("task.patrol_wakeup", reduce_patrol_wakeup),
    reducer_row("task.review_wakeup", reduce_review_wakeup),
    reducer_row("task.created", reduce_created),
    reducer_row("task.reopened", reduce_reopened),
    reducer_row("task.resumed", reduce_resumed_entry),
    reducer_row("task.updated", reduce_updated),
    reducer_row("task.handoff", reduce_handoff),
    reducer_row("task.lease_acquired", reduce_legacy_lease_acquired),
    reducer_row("task.lease_recovered", reduce_legacy_lease_acquired),
    reducer_row("task.lease_released", reduce_legacy_lease_released),
    reducer_row("task.queued", reduce_queued),
    reducer_row("task.started", reduce_started),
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
    reducer_row("checkpoint.removed", reduce_checkpoint_removed),
    reducer_row("task.closed", reduce_closed),
    reducer_row("task.accepted", reduce_manager_accepted),
    reducer_row("task.rejected", reduce_manager_rejected),
    reducer_row("review.receipt", reduce_review_receipt),
    reducer_row("task.model_switched", reduce_model_switched),
];

fn reduce_model_switched(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let d = &entry.data;
    let s = &mut acc.snap;
    if let Some(pid) = str_field(d, "providerId").map(|v| v.trim().to_string()) {
        s.provider_id = if pid.is_empty() { None } else { Some(pid) };
    }
    if let Some(model) = str_field(d, "modelOverride").map(|v| v.trim().to_string()) {
        s.model_override = if model.is_empty() { None } else { Some(model) };
    }
}

fn reduce_manager_accepted(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let s = &mut acc.snap;
    s.accepted_delivery_event_id = str_field(&entry.data, "deliveryEventId");
    s.accepted_delivery_version = entry.data.get("deliveryVersion").and_then(Value::as_u64);
    s.manager_rejection_reason = None;
    s.status = TaskStatus::Succeeded;
    s.stage = Some(TaskStage::Executing);
    s.proxy_agent = None;
    s.waiting_question = None;
    s.pending_ask = None;
}

fn reduce_manager_rejected(acc: &mut TaskSnapshotAcc, entry: &JournalEntry) {
    let s = &mut acc.snap;
    s.accepted_delivery_event_id = None;
    s.accepted_delivery_version = None;
    s.manager_rejection_reason = str_field(&entry.data, "reason");
    s.status = TaskStatus::Queued;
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
        if appsdk_table_engine::find_rule(TASK_JOURNAL_REDUCER_TABLE, |r| {
            r.kind == light.kind.as_ref()
        })
        .expect("TASK_JOURNAL_REDUCER_TABLE must be conflict-free")
        .is_some()
        {
            let entry = serde_json::from_str::<JournalEntry>(trimmed)?;
            acc.apply_entry_owned(entry);
        } else {
            acc.apply_light_meta(&light);
        }
        Ok(())
    }

    pub fn rebuild_task_snapshot_with_wakeups(
        &self,
        task_id: &str,
    ) -> Option<(TaskSnapshot, Option<String>, Option<String>)> {
        use std::io::{BufRead, Seek, SeekFrom};
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let path = self.journal_path(task_id);
        let mut file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.snapshot_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&path);
                return None;
            }
            Err(e) => {
                eprintln!(
                    "[ha-store] snapshot open error on {}: {e}",
                    path.display()
                );
                return None;
            }
        };
        let meta = match file.metadata() {
            Ok(m) => m,
            Err(_) => return None,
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

        let (mut acc, mut committed_offset) = match cached_opt {
            Some(c) if c.dev == dev && c.ino == ino && c.committed_offset == file_len => {
                return c.acc.into_output();
            }
            Some(c) if c.dev == dev && c.ino == ino && c.committed_offset < file_len => {
                (c.acc, c.committed_offset)
            }
            _ => (TaskSnapshotAcc::new(task_id), 0u64),
        };

        if committed_offset > 0 && file.seek(SeekFrom::Start(committed_offset)).is_err() {
            acc = TaskSnapshotAcc::new(task_id);
            committed_offset = 0;
            if file.seek(SeekFrom::Start(0)).is_err() {
                return None;
            }
        }

        let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
        let mut line = String::new();
        let mut trailing_unterminated: Option<String> = None;
        let mut read_error = false;
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(n) => {
                    if line.ends_with('\n') {
                        committed_offset = committed_offset.saturating_add(n as u64);
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            if let Err(err) = Self::fold_snapshot_line(&mut acc, trimmed) {
                                eprintln!(
                                    "[ha-store] corrupt mid-file JSONL line in {} skipped: {err}",
                                    path.display()
                                );
                            }
                        }
                    } else {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            trailing_unterminated = Some(trimmed.to_string());
                        }
                        break;
                    }
                    if line.capacity() > 1024 * 1024 {
                        line = String::new();
                    }
                }
                Err(e) => {
                    eprintln!("[ha-store] incremental replay read error on {}: {e}", path.display());
                    read_error = true;
                    break;
                }
            }
        }

        #[cfg(unix)]
        if !read_error {
            let mut cache = self.snapshot_cache.lock().unwrap_or_else(|e| e.into_inner());
            let already_newer = cache
                .get(&path)
                .is_some_and(|c| c.dev == dev && c.ino == ino && c.committed_offset > committed_offset);
            if !already_newer {
                if cache.len() >= 2048 && !cache.contains_key(&path) {
                    cache.clear();
                }
                cache.insert(
                    path,
                    CachedTaskSnapshotAcc {
                        dev,
                        ino,
                        committed_offset,
                        acc: acc.clone(),
                    },
                );
            }
        }

        if let Some(tail) = trailing_unterminated {
            let _ = Self::fold_snapshot_line(&mut acc, &tail);
        }
        acc.into_output()
    }
}

#[cfg(test)]
mod reducer_tests {
    use super::*;
    use std::collections::BTreeSet;
    use uuid::Uuid;

    #[test]
    fn legacy_checkpoint_with_zero_delta_replays_original_version() {
        let dir = std::env::temp_dir().join(format!("ha-legacy-journal-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);
        let tid = "task-legacy";
        store.append(&store.journal_path(tid), "task.created", BTreeMap::new()).unwrap();
        let mut ckpt = BTreeMap::new();
        ckpt.insert("checkpointId".into(), serde_json::json!("legacy-1"));
        ckpt.insert("outcome".into(), serde_json::json!("succeeded"));
        ckpt.insert("summary".into(), serde_json::json!("old"));
        ckpt.insert("compressed".into(), serde_json::json!({"summary":"old", "fileChanges":[{"path":"target/old", "added":0, "removed":0}]}));
        store.append(&store.journal_path(tid), "checkpoint", ckpt).unwrap();
        drop(store);
        let replay = JsonlStore::new(&dir).rebuild_task_snapshot(tid).unwrap();
        assert_eq!(replay.delivery_version, 1);
        assert_eq!(replay.accounted_delivery_sources, ["self:legacy-1"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn versioned_sources_require_byte_evidence_and_deduplicate_on_replay() {
        let dir = std::env::temp_dir().join(format!("ha-versioned-journal-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);
        let tid = "task-versioned";
        let path = store.journal_path(tid);
        store.append(&path, "task.created", BTreeMap::new()).unwrap();
        let checkpoint = |id: &str, change: Value| BTreeMap::from([
            ("checkpointId".into(), serde_json::json!(id)),
            ("outcome".into(), serde_json::json!("progress")),
            ("summary".into(), serde_json::json!("check")),
            ("deliverySourcePolicyVersion".into(), serde_json::json!(1)),
            ("compressed".into(), serde_json::json!({"summary":"check", "fileChanges":[change]})),
        ]);
        let hint = checkpoint("hint", serde_json::json!({"path":"src/file", "added":0,"removed":0}));
        let unchanged = checkpoint("unchanged", serde_json::json!({"path":"src/file", "added":0,"removed":0,
            "byteEvidence":{"changed":false}}));
        let changed = checkpoint("changed", serde_json::json!({"path":"src/file", "added":0,"removed":0,
            "byteEvidence":{"changed":true}}));
        let legacy_sha = checkpoint("legacy-sha", serde_json::json!({"path":"src/file", "added":1,"removed":0,
            "byteEvidence":{"beforeSha256":"a".repeat(64), "afterSha256":"b".repeat(64)}}));
        for (i, version) in [serde_json::json!(2), Value::Null, serde_json::json!("1"), serde_json::json!({})].into_iter().enumerate() {
            let mut invalid = changed.clone();
            invalid.insert("deliverySourcePolicyVersion".into(), version);
            invalid.insert("checkpointId".into(), serde_json::json!(format!("invalid-{i}")));
            store.append(&path, "checkpoint", invalid).unwrap();
        }
        store.append(&path, "checkpoint", hint).unwrap();
        store.append(&path, "checkpoint", unchanged).unwrap();
        store.append(&path, "checkpoint", changed.clone()).unwrap();
        store.append(&path, "checkpoint", changed).unwrap();
        store.append(&path, "checkpoint", legacy_sha).unwrap();
        drop(store);
        let replay = JsonlStore::new(&dir).rebuild_task_snapshot(tid).unwrap();
        assert_eq!(replay.delivery_version, 2);
        assert_eq!(replay.accounted_delivery_sources, ["self:changed", "self:legacy-sha"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn task_journal_reducer_table_kinds_are_unique_and_complete() {
        let mut seen = BTreeSet::new();
        for row in TASK_JOURNAL_REDUCER_TABLE {
            assert!(
                seen.insert(row.kind),
                "duplicate journal event kind `{}` in TASK_JOURNAL_REDUCER_TABLE",
                row.kind
            );
        }
        let actual = TASK_JOURNAL_REDUCER_TABLE
            .iter()
            .map(|row| row.kind)
            .collect::<BTreeSet<_>>();
        let expected = [
            "task.patrol_wakeup",
            "task.review_wakeup",
            "task.created",
            "task.reopened",
            "task.resumed",
            "task.updated",
            "task.handoff",
            "task.lease_acquired",
            "task.lease_recovered",
            "task.lease_released",
            "task.queued",
            "task.started",
            "model.text",
            "task.retry",
            "task.blocked",
            "task.approval_requested",
            "task.waiting",
            "task.approval_resolved",
            "task.archived",
            "task.unarchived",
            "task.plan_updated",
            "task.input",
            "task.error",
            "task.failed",
            "checkpoint",
            "checkpoint.edited",
            "checkpoint.rollback",
            "checkpoint.removed",
            "task.closed",
            "task.accepted",
            "task.rejected",
            "review.receipt",
            "task.model_switched",
        ]
        .into_iter()
        .collect::<BTreeSet<_>>();
        assert_eq!(actual, expected, "the reducer table must cover the exact journal event set");
    }

    #[test]
    fn review_receipt_replays_cleanly_and_is_not_nested_under_checkpoint_outcome() {
        let dir = std::env::temp_dir().join(format!("ha-reducer-rcpt-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);
        let tid = "task-receipt-1";
        let mut created = BTreeMap::new();
        created.insert("title".into(), Value::String("receipt check".into()));
        created.insert("directive".into(), Value::String("check reducer".into()));
        store
            .append(&store.journal_path(tid), "task.created", created)
            .unwrap();

        let mut ckpt = BTreeMap::new();
        ckpt.insert("checkpointId".into(), Value::String("ckpt-1".into()));
        ckpt.insert("outcome".into(), Value::String("review.receipt".into()));
        ckpt.insert("summary".into(), Value::String("odd outcome string".into()));
        ckpt.insert("turnCount".into(), Value::from(1u64));
        store
            .append(&store.journal_path(tid), "checkpoint", ckpt)
            .unwrap();

        let snap_before = store.rebuild_task_snapshot(tid).unwrap();
        assert!(
            snap_before.review_receipts.is_empty(),
            "checkpoint.outcome == 'review.receipt' must NOT fabricate a ReviewReceipt"
        );

        let rec_val = serde_json::json!({
            "receiptId": "rcpt-1",
            "reviewerTaskId": "task-auditor-1",
            "reviewedTaskId": tid,
            "reviewedDeliveryVersion": 1,
            "reviewerAgentKey": "proj-1:auditor",
            "verdict": "ok",
            "summary": "LGTM",
            "issuedAt": "2026-12-11T00:00:00Z"
        });
        let rec_map: BTreeMap<String, Value> = rec_val
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        store
            .append(&store.journal_path(tid), "review.receipt", rec_map)
            .unwrap();

        let mut wake = BTreeMap::new();
        wake.insert("signature".into(), Value::String("sig-rev-1".into()));
        store
            .append(&store.journal_path(tid), "task.review_wakeup", wake)
            .unwrap();

        let (snap_after, patrol_sig, review_sig) =
            store.rebuild_task_snapshot_with_wakeups(tid).unwrap();
        assert_eq!(snap_after.review_receipts.len(), 1);
        assert_eq!(snap_after.review_receipts[0].receipt_id, "rcpt-1");
        assert!(snap_after.review_receipts[0].review_ticket_id.is_none());
        assert_eq!(
            snap_after.review_receipts[0].reviewed_task_id.as_deref(),
            Some(tid)
        );
        assert_eq!(
            snap_after.review_receipts[0].reviewed_delivery_version,
            Some(1)
        );
        assert!(patrol_sig.is_none());
        assert_eq!(review_sig.as_deref(), Some("sig-rev-1"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ticketless_archive_lineage_delivery_version_and_consumed_delivery_ids_rebuild_deterministically(
    ) {
        let dir =
            std::env::temp_dir().join(format!("ha-reducer-lineage-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);
        let tid = "task-ticketless-1";
        let mut created = BTreeMap::new();
        created.insert("title".into(), Value::String("ticketless fix".into()));
        created.insert("directive".into(), Value::String("fix BUG-0001".into()));
        created.insert("bugIds".into(), serde_json::json!(["BUG-0001"]));
        created.insert(
            "canonicalDispatchKind".into(),
            Value::String("debug".into()),
        );
        store
            .append(&store.journal_path(tid), "task.created", created)
            .unwrap();

        let mut ckpt_with_edit = BTreeMap::new();
        ckpt_with_edit.insert("checkpointId".into(), Value::String("ckpt-edit-1".into()));
        ckpt_with_edit.insert("outcome".into(), Value::String("succeeded".into()));
        ckpt_with_edit.insert("summary".into(), Value::String("patched file".into()));
        ckpt_with_edit.insert(
            "deliveryOutcome".into(),
            Value::String("executed_pending_review".into()),
        );
        ckpt_with_edit.insert(
            "compressed".into(),
            serde_json::json!({
                "summary": "patched file",
                "fileChanges": [{ "path": "src/lib.rs", "added": 5, "removed": 2 }]
            }),
        );
        store
            .append(&store.journal_path(tid), "checkpoint", ckpt_with_edit)
            .unwrap();

        let mut inp = BTreeMap::new();
        inp.insert("text".into(), Value::String("callback payload".into()));
        inp.insert("source".into(), Value::String("comm_send".into()));
        inp.insert(
            "deliveryEventId".into(),
            Value::String("ev:child-1:epoch-2".into()),
        );
        store
            .append(&store.journal_path(tid), "task.input", inp.clone())
            .unwrap();
        store
            .append(&store.journal_path(tid), "task.input", inp)
            .unwrap();

        let mut child_upd = BTreeMap::new();
        child_upd.insert(
            "accountedDeliverySources".into(),
            serde_json::json!(["child:task-w1:ckpt:ckpt-c1"]),
        );
        store
            .append(&store.journal_path(tid), "task.updated", child_upd.clone())
            .unwrap();
        store
            .append(&store.journal_path(tid), "task.updated", child_upd)
            .unwrap();

        let snap = store.rebuild_task_snapshot(tid).unwrap();
        assert_eq!(snap.bug_ids, vec!["BUG-0001".to_string()]);
        assert_eq!(snap.canonical_dispatch_kind.as_deref(), Some("debug"));
        assert_eq!(
            snap.delivery_version, 2,
            "duplicate child delivery source must NOT advance delivery_version twice"
        );
        assert_eq!(
            snap.accounted_delivery_sources,
            vec![
                "self:ckpt-edit-1".to_string(),
                "child:task-w1:ckpt:ckpt-c1".to_string()
            ]
        );
        assert_eq!(
            snap.delivery_outcome,
            Some(DeliveryOutcome::ExecutedPendingReview)
        );
        assert_eq!(
            snap.consumed_delivery_ids,
            vec!["ev:child-1:epoch-2".to_string()]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn journal_without_task_created_never_synthesizes_phantom_snapshot() {
        let dir =
            std::env::temp_dir().join(format!("ha-store-phantom-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);
        let phantom_tid = "task-phantom";
        let mut upd = BTreeMap::new();
        upd.insert("progressNote".into(), Value::String("orphan update".into()));
        store
            .append(&store.journal_path(phantom_tid), "task.updated", upd)
            .unwrap();
        assert!(
            store.rebuild_task_snapshot(phantom_tid).is_none(),
            "journal missing task.created must never rebuild into a phantom Created task"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manager_acceptance_gate_survives_journal_rebuild() {
        let dir =
            std::env::temp_dir().join(format!("ha-store-acceptance-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);
        let tid = "task-manager-acceptance";
        let mut created = BTreeMap::new();
        created.insert("title".into(), Value::String("manager acceptance".into()));
        created.insert(
            "directive".into(),
            Value::String("submit then wait for manager".into()),
        );
        created.insert("requiresManagerAcceptance".into(), Value::Bool(true));
        store
            .append(&store.journal_path(tid), "task.created", created)
            .unwrap();

        let mut submitted = BTreeMap::new();
        submitted.insert(
            "checkpointId".into(),
            Value::String("ckpt-submitted".into()),
        );
        submitted.insert("outcome".into(), Value::String("succeeded".into()));
        submitted.insert("title".into(), Value::String("Submitted result".into()));
        submitted.insert("summary".into(), Value::String("Awaiting Manager".into()));
        submitted.insert("detail".into(), Value::String("Awaiting Manager".into()));
        submitted.insert(
            "createdAt".into(),
            Value::String("2026-12-12T00:00:00Z".into()),
        );
        submitted.insert("turnCount".into(), Value::from(1));
        submitted.insert(
            "taskStatus".into(),
            Value::String("ready_for_review".into()),
        );
        store
            .append(&store.journal_path(tid), "checkpoint", submitted)
            .unwrap();

        let rebuilt = store.rebuild_task_snapshot(tid).unwrap();
        assert!(rebuilt.requires_manager_acceptance);
        assert_eq!(rebuilt.status, TaskStatus::ReadyForReview);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manager_accept_event_replays_as_accepted_delivery() {
        let dir =
            std::env::temp_dir().join(format!("ha-store-manager-accept-{}", Uuid::new_v4().simple()));
        let tid = "task-manager-accept-replay";
        {
            let store = JsonlStore::new(&dir);
            let mut created = BTreeMap::new();
            created.insert("title".into(), Value::String("accepted delivery".into()));
            created.insert("directive".into(), Value::String("accept a submitted result".into()));
            store
                .append(&store.journal_path(tid), "task.created", created)
                .unwrap();

            let mut submitted = BTreeMap::new();
            submitted.insert("deliveryVersion".into(), Value::from(4));
            submitted.insert(
                "deliveryOutcome".into(),
                Value::String("executed_pending_review".into()),
            );
            store
                .append(&store.journal_path(tid), "task.updated", submitted)
                .unwrap();

            let mut accepted = BTreeMap::new();
            accepted.insert("deliveryEventId".into(), Value::String("ckpt-accepted-v4".into()));
            accepted.insert("deliveryVersion".into(), Value::from(4));
            store
                .append(&store.journal_path(tid), "task.accepted", accepted)
                .unwrap();
        }

        let reopened = JsonlStore::new(&dir);
        let journal = reopened.replay(&reopened.journal_path(tid));
        assert_eq!(journal.last().map(|entry| entry.kind.as_str()), Some("task.accepted"));
        let rebuilt = reopened.rebuild_task_snapshot(tid).unwrap();
        assert_eq!(rebuilt.status, TaskStatus::Succeeded);
        assert_eq!(rebuilt.delivery_version, 4);
        assert_eq!(rebuilt.accepted_delivery_event_id.as_deref(), Some("ckpt-accepted-v4"));
        assert_eq!(rebuilt.accepted_delivery_version, Some(4));
        assert_eq!(
            rebuilt.delivery_outcome,
            Some(DeliveryOutcome::ExecutedPendingReview),
            "acceptance records the decision without rewriting the submitted outcome"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manager_reject_event_replays_and_clears_the_previous_acceptance() {
        let dir = std::env::temp_dir()
            .join(format!("ha-store-manager-reject-{}", Uuid::new_v4().simple()));
        let tid = "task-manager-reject-replay";
        {
            let store = JsonlStore::new(&dir);
            let mut created = BTreeMap::new();
            created.insert("title".into(), Value::String("rejected delivery".into()));
            created.insert("directive".into(), Value::String("replace the accepted result".into()));
            store
                .append(&store.journal_path(tid), "task.created", created)
                .unwrap();

            let mut accepted = BTreeMap::new();
            accepted.insert("deliveryEventId".into(), Value::String("ckpt-old-v4".into()));
            accepted.insert("deliveryVersion".into(), Value::from(4));
            store
                .append(&store.journal_path(tid), "task.accepted", accepted)
                .unwrap();

            let mut submitted = BTreeMap::new();
            submitted.insert("deliveryVersion".into(), Value::from(5));
            submitted.insert(
                "deliveryOutcome".into(),
                Value::String("executed_pending_review".into()),
            );
            store
                .append(&store.journal_path(tid), "task.updated", submitted)
                .unwrap();

            let mut rejected = BTreeMap::new();
            rejected.insert("deliveryEventId".into(), Value::String("ckpt-rejected-v5".into()));
            rejected.insert("deliveryVersion".into(), Value::from(5));
            rejected.insert("nextDeliveryVersion".into(), Value::from(6));
            store
                .append(&store.journal_path(tid), "task.rejected", rejected)
                .unwrap();
        }

        let reopened = JsonlStore::new(&dir);
        let journal = reopened.replay(&reopened.journal_path(tid));
        assert_eq!(journal.last().map(|entry| entry.kind.as_str()), Some("task.rejected"));
        let rebuilt = reopened.rebuild_task_snapshot(tid).unwrap();
        assert_eq!(rebuilt.status, TaskStatus::Queued);
        assert_eq!(rebuilt.delivery_version, 6);
        assert!(rebuilt.accepted_delivery_event_id.is_none());
        assert!(rebuilt.accepted_delivery_version.is_none());
        assert!(rebuilt.delivery_outcome.is_none());
        assert!(rebuilt.proxy_agent.is_none());
        assert!(rebuilt.waiting_question.is_none());
        assert!(rebuilt.pending_ask.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
