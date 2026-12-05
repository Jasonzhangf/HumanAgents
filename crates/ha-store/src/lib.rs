use chrono::Utc;
use ha_types::{
    CheckpointData, CheckpointIndexLayer, ImageAttachment, IndexCompressionTrigger, JournalEntry,
    KernelError, TaskAuthorityRole, TaskErrorInfo, TaskLease, TaskParticipant,
    TaskSnapshot, TaskStage, TaskStatus, TimeRange,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

struct FileWriteState {
    last_seq: Option<u64>,
}

pub struct JsonlStore {
    root_dir: PathBuf,
    file_locks: Mutex<HashMap<PathBuf, Arc<Mutex<FileWriteState>>>>,
}

impl JsonlStore {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        let root_dir = root_dir.into();
        let _ = fs::create_dir_all(&root_dir);
        Self {
            root_dir,
            file_locks: Mutex::new(HashMap::new()),
        }
    }

    fn lock_for_path(&self, file_path: &Path) -> Arc<Mutex<FileWriteState>> {
        let mut map = self
            .file_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.entry(file_path.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(FileWriteState { last_seq: None })))
            .clone()
    }

    /// Reset cached sequence number after out-of-band file rewrite or deletion.
    pub fn invalidate_file_cache(&self, file_path: &Path) {
        let lock = self.lock_for_path(file_path);
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.last_seq = None;
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn task_dir(&self, task_id: &str) -> PathBuf {
        self.root_dir.join("tasks").join(task_id)
    }

    pub fn journal_path(&self, task_id: &str) -> PathBuf {
        self.task_dir(task_id).join("journal.jsonl")
    }

    pub fn trace_path(&self, task_id: &str) -> PathBuf {
        self.task_dir(task_id).join("trace.jsonl")
    }

    pub fn checkpoint_index_path(&self, task_id: &str) -> PathBuf {
        let safe: String = task_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
            .collect();
        self.root_dir.join("index").join(format!("ckpt-index-{safe}.jsonl"))
    }

    pub fn list_task_ids(&self) -> Vec<String> {
        let tasks_root = self.root_dir.join("tasks");
        let Ok(rd) = fs::read_dir(&tasks_root) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in rd.flatten() {
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                let name = entry.file_name().to_string_lossy().to_string();
                if self.journal_path(&name).exists() {
                    out.push(name);
                }
            }
        }
        out.sort();
        out
    }

    /// Crash-tolerant replay: skips any truncated trailing line from an unclean shutdown.
    pub fn replay(&self, file_path: &Path) -> Vec<JournalEntry> {
        let Ok(raw) = fs::read_to_string(file_path) else {
            return Vec::new();
        };
        let mut entries = Vec::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<JournalEntry>(trimmed) {
                entries.push(entry);
            }
        }
        entries
    }

    /// O(1)-memory tail reader: seeks to the last `max_tail_bytes` of large JSONL files
    /// so reading a 500MB+ trace file never loads the entire file into RAM.
    pub fn replay_tail(
        &self,
        file_path: &Path,
        max_entries: usize,
        max_tail_bytes: u64,
    ) -> Vec<JournalEntry> {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut file) = fs::File::open(file_path) else {
            return Vec::new();
        };
        let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
        let skip_first_partial = file_len > max_tail_bytes;
        if skip_first_partial {
            let _ = file.seek(SeekFrom::Start(file_len - max_tail_bytes));
        }
        let mut buf = Vec::with_capacity(file_len.min(max_tail_bytes) as usize);
        if file.read_to_end(&mut buf).is_err() {
            return Vec::new();
        }
        let raw = String::from_utf8_lossy(&buf);
        let mut lines = raw.lines();
        if skip_first_partial {
            let _ = lines.next();
        }
        let mut ring = std::collections::VecDeque::with_capacity(max_entries.min(256));
        for line in lines {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<JournalEntry>(trimmed) {
                if ring.len() >= max_entries {
                    ring.pop_front();
                }
                ring.push_back(entry);
            }
        }
        ring.into_iter().collect()
    }

    fn append_locked(
        &self,
        file_path: &Path,
        state: &mut FileWriteState,
        kind: impl Into<String>,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError> {
        if let Some(parent) = file_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let next_seq = match state.last_seq {
            Some(prev) => prev + 1,
            None => {
                let tail = self.replay_tail(file_path, 1, 64 * 1024);
                tail.last().map(|e| e.seq + 1).unwrap_or(1)
            }
        };
        let entry = JournalEntry {
            seq: next_seq,
            ts: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            kind: kind.into(),
            data,
        };
        let line = serde_json::to_string(&entry)?;
        let mut file = OpenOptions::new().create(true).append(true).open(file_path)?;
        writeln!(file, "{line}")?;
        state.last_seq = Some(next_seq);
        Ok(entry)
    }

    pub fn append(
        &self,
        file_path: &Path,
        kind: impl Into<String>,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError> {
        let lock = self.lock_for_path(file_path);
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        self.append_locked(file_path, &mut st, kind, data)
    }

    /// Atomic persistent CAS transition guarded by per-task mutex and `ownerEpoch`.
    pub fn cas_task_transition<F>(
        &self,
        task_id: &str,
        expected_epoch: u64,
        kind: &str,
        build_data: F,
    ) -> Result<(JournalEntry, TaskSnapshot), KernelError>
    where
        F: FnOnce(Option<&TaskSnapshot>, u64) -> BTreeMap<String, Value>,
    {
        let path = self.journal_path(task_id);
        let lock = self.lock_for_path(&path);
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());

        let current = self.rebuild_task_snapshot(task_id);
        let actual_epoch = current.as_ref().map(|s| s.owner_epoch).unwrap_or(0);
        if actual_epoch != expected_epoch {
            return Err(KernelError::CasConflict {
                task_id: task_id.to_string(),
                expected: expected_epoch,
                actual: actual_epoch,
            });
        }
        let next_epoch = actual_epoch + 1;
        let mut data = build_data(current.as_ref(), next_epoch);
        data.insert("ownerEpoch".to_string(), Value::from(next_epoch));
        let entry = self.append_locked(&path, &mut st, kind, data)?;
        let snap = if let Some(mut cur) = current {
            apply_journal_entry(&mut cur, &entry);
            cur
        } else {
            self.rebuild_task_snapshot(task_id)
                .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?
        };
        Ok((entry, snap))
    }

    /// Rebuilds authoritative TaskSnapshot from append-only journal.jsonl (100% compatible with TS kernel format).
    pub fn rebuild_task_snapshot(&self, task_id: &str) -> Option<TaskSnapshot> {
        let entries = self.replay(&self.journal_path(task_id));
        if entries.is_empty() {
            return None;
        }
        let created_at = entries[0].ts.clone();
        let mut snap = TaskSnapshot {
            task_id: task_id.to_string(),
            title: task_id.to_string(),
            directive: String::new(),
            project_id: None,
            parent_task_id: None,
            creator_id: None,
            manager_id: None,
            current_owner: None,
            proxy_agent: None,
            owner_epoch: 0,
            stage: None,
            resume_checkpoint_id: None,
            active_lease: None,
            participants: Vec::new(),
            progress_note: None,
            closed_by: None,
            closed_at: None,
            requires_creator_close: false,
            subagent_role: None,
            provider_id: None,
            model_override: None,
            depends_on: Vec::new(),
            write_scope: Vec::new(),
            images: Vec::new(),
            agent_key: None,
            workspace_cwd: None,
            status: TaskStatus::Created,
            output: String::new(),
            turn_count: 0,
            retry_count: 0,
            created_at: created_at.clone(),
            updated_at: created_at,
            checkpoint: None,
            checkpoints: Vec::new(),
            error: None,
            waiting_question: None,
            pending_approval: None,
            archived: false,
            plan_steps: Vec::new(),
        };
        for entry in &entries {
            apply_journal_entry(&mut snap, entry);
        }
        Some(snap)
    }

    pub fn get_checkpoint_index_layers(&self, task_id: &str) -> Vec<CheckpointIndexLayer> {
        self.replay(&self.checkpoint_index_path(task_id))
            .into_iter()
            .filter(|e| e.kind == "checkpoint.index")
            .filter_map(|e| {
                let obj = Value::Object(e.data.into_iter().collect());
                serde_json::from_value::<CheckpointIndexLayer>(obj).ok()
            })
            .collect()
    }

    /// Hierarchical compression: every 100 unindexed checkpoints OR >=80% of context_window_tokens.
    pub fn ensure_hierarchical_checkpoint_index(
        &self,
        task_id: &str,
        estimated_context_tokens: usize,
        context_window_tokens: usize,
    ) -> Result<Vec<CheckpointIndexLayer>, KernelError> {
        let Some(snap) = self.rebuild_task_snapshot(task_id) else {
            return Ok(Vec::new());
        };
        let mut layers = self.get_checkpoint_index_layers(task_id);
        if snap.checkpoints.is_empty() {
            return Ok(layers);
        }
        let mut indexed: HashSet<String> = HashSet::new();
        for l in &layers {
            for cid in &l.checkpoint_ids {
                indexed.insert(cid.clone());
            }
        }
        let unindexed: Vec<&CheckpointData> = snap
            .checkpoints
            .iter()
            .filter(|c| !indexed.contains(&c.checkpoint_id))
            .collect();
        let journal_path = self.journal_path(task_id).display().to_string();

        let mut write_batch = |batch: &[&CheckpointData], trigger: IndexCompressionTrigger| -> Result<(), KernelError> {
            if batch.is_empty() {
                return Ok(());
            }
            let first = batch[0];
            let last = batch[batch.len() - 1];
            let highlights: String = batch
                .iter()
                .take(6)
                .map(|c| {
                    let s = c.compressed.as_ref().map(|x| x.summary.as_str()).unwrap_or(c.summary.as_str());
                    format!("[{}/{}] {}", c.checkpoint_id, c.outcome, s.chars().take(80).collect::<String>())
                })
                .collect::<Vec<_>>()
                .join(" ; ");
            let layer = CheckpointIndexLayer {
                index_id: format!("idx-{}-{}", layers.len() + 1, &Uuid::new_v4().simple().to_string()[..6]),
                created_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                trigger,
                count: batch.len(),
                from_checkpoint_id: first.checkpoint_id.clone(),
                to_checkpoint_id: last.checkpoint_id.clone(),
                checkpoint_ids: batch.iter().map(|c| c.checkpoint_id.clone()).collect(),
                time_range: TimeRange {
                    start: snap.created_at.clone(),
                    end: snap.updated_at.clone(),
                },
                summary: format!(
                    "按时间顺序归档 {} 轮 Checkpoint（{}..{}）：{}。原始记录位于 {}。",
                    batch.len(),
                    first.checkpoint_id,
                    last.checkpoint_id,
                    highlights,
                    journal_path
                ),
                source_path: journal_path.clone(),
            };
            let Value::Object(map) = serde_json::to_value(&layer)? else {
                return Ok(());
            };
            let btree: BTreeMap<String, Value> = map.into_iter().collect();
            self.append(&self.checkpoint_index_path(task_id), "checkpoint.index", btree)?;
            layers.push(layer);
            Ok(())
        };

        let mut cursor = 0usize;
        while unindexed.len().saturating_sub(cursor) >= 100 {
            write_batch(&unindexed[cursor..cursor + 100], IndexCompressionTrigger::Checkpoint100)?;
            cursor += 100;
        }
        let remaining = &unindexed[cursor..];
        let threshold_80 = (context_window_tokens * 8) / 10;
        if estimated_context_tokens >= threshold_80 && remaining.len() > 10 {
            write_batch(&remaining[..remaining.len() - 10], IndexCompressionTrigger::Context80pct)?;
        }
        Ok(layers)
    }
}

/// Pure O(1) incremental state-folding operator for Organ Journal entries.
pub fn apply_journal_entry(snap: &mut TaskSnapshot, entry: &JournalEntry) {
    let str_field = |d: &BTreeMap<String, Value>, k: &str| -> Option<String> {
        d.get(k).and_then(|v| v.as_str()).map(ToString::to_string)
    };
    let parse_stage = |s: &str| -> Option<TaskStage> {
        serde_json::from_value(Value::String(s.to_string())).ok()
    };

    snap.updated_at = entry.ts.clone();
    let d = &entry.data;
    if let Some(ep) = d.get("ownerEpoch").and_then(|v| v.as_u64()) {
        if ep >= snap.owner_epoch {
            snap.owner_epoch = ep;
        }
    }
    if let Some(rcid) = str_field(d, "resumeCheckpointId").filter(|s| !s.is_empty()) {
        snap.resume_checkpoint_id = Some(rcid);
    }

    match entry.kind.as_str() {
        "task.created" => {
            if let Some(v) = str_field(d, "title") { snap.title = v; }
            if let Some(v) = str_field(d, "directive") { snap.directive = v; }
            if let Some(v) = str_field(d, "agentKey") { snap.agent_key = Some(v); }
            if let Some(v) = str_field(d, "workspaceCwd") { snap.workspace_cwd = Some(v); }
            if let Some(v) = str_field(d, "projectId") { snap.project_id = Some(v); }
            if let Some(v) = str_field(d, "parentTaskId") { snap.parent_task_id = Some(v); }
            if let Some(v) = str_field(d, "creatorId") { snap.creator_id = Some(v); }
            if let Some(v) = str_field(d, "managerId") { snap.manager_id = Some(v); }
            if let Some(v) = str_field(d, "currentOwner") {
                snap.current_owner = Some(v);
            } else if snap.current_owner.is_none() {
                snap.current_owner = snap.agent_key.clone();
            }
            if let Some(b) = d.get("requiresCreatorClose").and_then(|v| v.as_bool()) {
                snap.requires_creator_close = b;
            }
            if let Some(v) = d.get("subagentRole").and_then(|v| serde_json::from_value(v.clone()).ok()) {
                snap.subagent_role = Some(v);
            }
            if let Some(v) = str_field(d, "providerId").filter(|s| !s.trim().is_empty()) {
                snap.provider_id = Some(v);
            }
            if let Some(v) = str_field(d, "modelOverride").filter(|s| !s.trim().is_empty()) {
                snap.model_override = Some(v);
            }
            if let Some(arr) = d.get("dependsOn").and_then(|v| v.as_array()) {
                snap.depends_on = arr.iter().filter_map(|v| v.as_str().map(ToString::to_string)).collect();
            }
            if let Some(arr) = d.get("writeScope").and_then(|v| v.as_array()) {
                snap.write_scope = arr.iter().filter_map(|v| v.as_str().map(ToString::to_string)).collect();
            }
            if let Some(v) = d.get("images") {
                if let Ok(parsed) = serde_json::from_value::<Vec<ImageAttachment>>(v.clone()) {
                    snap.images = parsed;
                }
            }
            if snap.owner_epoch == 0 {
                snap.owner_epoch = 1;
            }
            snap.stage = str_field(d, "stage").and_then(|s| parse_stage(&s)).or(Some(TaskStage::Dispatching));
            snap.status = TaskStatus::Created;
            if let Some(arr) = d.get("participants").and_then(|v| v.as_array()) {
                for p in arr {
                    if let Ok(parsed) = serde_json::from_value::<TaskParticipant>(p.clone()) {
                        if let Some(existing) = snap.participants.iter_mut().find(|x| x.actor_id == parsed.actor_id) {
                            *existing = parsed;
                        } else {
                            snap.participants.push(parsed);
                        }
                    }
                }
            }
        }
        "task.updated" => {
            if let Some(v) = str_field(d, "progressNote") { snap.progress_note = Some(v); }
            if let Some(s) = str_field(d, "stage").and_then(|s| parse_stage(&s)) {
                if s != TaskStage::Closed {
                    snap.stage = Some(s);
                }
            }
            if let Some(v) = str_field(d, "directive").filter(|s| !s.trim().is_empty()) {
                snap.directive = v;
            }
        }
        "task.handoff" => {
            if let Some(to) = str_field(d, "toOwner") {
                snap.current_owner = Some(to.clone());
                if to != "user" {
                    if matches!(str_field(d, "stage").as_deref(), Some("executing" | "dispatching")) {
                        snap.agent_key = Some(to.clone());
                    }
                    if !snap.participants.iter().any(|p| p.actor_id == to) {
                        snap.participants.push(TaskParticipant {
                            actor_id: to,
                            role: TaskAuthorityRole::Executor,
                            joined_at: entry.ts.clone(),
                        });
                    }
                }
            }
            snap.proxy_agent = str_field(d, "proxyAgent");
            if let Some(s) = str_field(d, "stage").and_then(|s| parse_stage(&s)) {
                snap.stage = Some(s);
            }
            if let Some(v) = str_field(d, "progressNote") { snap.progress_note = Some(v); }
            snap.active_lease = None;
            match snap.stage {
                Some(TaskStage::ReadyForReview) => {
                    snap.status = TaskStatus::ReadyForReview;
                    snap.waiting_question = None;
                }
                Some(TaskStage::BlockedEscalated) => snap.status = TaskStatus::Blocked,
                Some(TaskStage::WaitingUser) => snap.status = TaskStatus::Waiting,
                Some(TaskStage::Executing | TaskStage::Dispatching) => {
                    snap.waiting_question = None;
                    if matches!(
                        snap.status,
                        TaskStatus::Stopped | TaskStatus::Failed | TaskStatus::Succeeded | TaskStatus::Waiting | TaskStatus::Blocked
                    ) {
                        snap.status = TaskStatus::Queued;
                    }
                }
                _ => {}
            }
        }
        "task.lease_acquired" | "task.lease_recovered" => {
            if let Some(h) = str_field(d, "holder") {
                snap.current_owner = Some(h.clone());
            }
            snap.proxy_agent = None;
            snap.stage = Some(TaskStage::Executing);
            snap.status = TaskStatus::Running;
            snap.active_lease = Some(TaskLease {
                run_id: str_field(d, "runId").unwrap_or_else(|| format!("run-{}", entry.seq)),
                holder: str_field(d, "holder")
                    .or_else(|| snap.current_owner.clone())
                    .unwrap_or_else(|| "kernel".to_string()),
                pid: d.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                acquired_at: entry.ts.clone(),
                turn_count_at_start: snap.turn_count,
            });
        }
        "task.lease_released" => {
            snap.active_lease = None;
        }
        "task.queued" => {
            if snap.status != TaskStatus::Succeeded && snap.stage != Some(TaskStage::Closed) {
                snap.status = TaskStatus::Queued;
                if snap.stage.is_none() || snap.stage == Some(TaskStage::Dispatching) {
                    snap.stage = Some(TaskStage::Dispatching);
                }
            }
        }
        "task.started" => {
            snap.status = TaskStatus::Running;
            snap.stage = Some(TaskStage::Executing);
            snap.error = None;
            snap.waiting_question = None;
            snap.pending_approval = None;
        }
        "model.text" => {
            if let Some(t) = str_field(d, "text") {
                snap.output.push_str(&t);
            }
            snap.turn_count += 1;
        }
        "task.retry" => {
            snap.retry_count = d.get("attempt").and_then(|v| v.as_u64()).unwrap_or(snap.retry_count + 1);
        }
        "task.blocked" | "task.approval_requested" => {
            snap.status = TaskStatus::Blocked;
            snap.stage = Some(TaskStage::BlockedEscalated);
            let reason = str_field(d, "reason")
                .or_else(|| str_field(d, "question"))
                .unwrap_or_else(|| "任务受阻，等待权限或发起人审批".to_string());
            snap.waiting_question = Some(reason);
            if let Some(ap_val) = d.get("approval") {
                if let Ok(ap) = serde_json::from_value::<ha_types::PendingApproval>(ap_val.clone()) {
                    snap.pending_approval = Some(ap);
                }
            }
            snap.proxy_agent = str_field(d, "proxyAgent").or_else(|| snap.creator_id.clone());
            snap.active_lease = None;
        }
        "task.waiting" => {
            snap.status = TaskStatus::Waiting;
            snap.stage = Some(TaskStage::WaitingUser);
            snap.waiting_question = str_field(d, "question");
            if let Some(ap_val) = d.get("approval") {
                if let Ok(ap) = serde_json::from_value::<ha_types::PendingApproval>(ap_val.clone()) {
                    snap.pending_approval = Some(ap);
                }
            }
            snap.current_owner = Some("user".to_string());
            snap.proxy_agent = str_field(d, "proxyAgent").or_else(|| snap.creator_id.clone());
            snap.active_lease = None;
        }
        "task.approval_resolved" => {
            snap.waiting_question = None;
            snap.pending_approval = None;
            let dec = str_field(d, "decision").unwrap_or_default();
            if dec == "rejected" || dec == "reject" {
                snap.status = TaskStatus::Failed;
                snap.stage = Some(TaskStage::Closed);
                snap.active_lease = None;
                snap.error = Some(TaskErrorInfo {
                    code: "approval_rejected".to_string(),
                    message: str_field(d, "note")
                        .or_else(|| str_field(d, "reason"))
                        .unwrap_or_else(|| "审批被明确拒绝，任务已失败并关闭".to_string()),
                    retryable: false,
                });
            } else if dec == "approved" || dec == "approve" {
                snap.status = TaskStatus::Queued;
                snap.stage = Some(TaskStage::Executing);
                snap.error = None;
            }
        }
        "task.archived" => {
            snap.archived = true;
        }
        "task.unarchived" => {
            snap.archived = false;
        }
        "task.plan_updated" => {
            if let Some(steps_val) = d.get("steps") {
                if let Ok(parsed) = serde_json::from_value::<Vec<ha_types::PlanStep>>(steps_val.clone()) {
                    snap.plan_steps = parsed;
                }
            }
        }
        "task.input" => {
            snap.waiting_question = None;
            snap.pending_approval = None;
            if snap.current_owner.as_deref() == Some("user") {
                snap.current_owner = snap
                    .agent_key
                    .clone()
                    .or_else(|| snap.proxy_agent.clone())
                    .or_else(|| snap.creator_id.clone());
                snap.proxy_agent = None;
            }
        }
        "task.error" => {
            snap.status = TaskStatus::Failed;
            snap.active_lease = None;
            snap.error = Some(TaskErrorInfo {
                code: str_field(d, "code").unwrap_or_else(|| "task.error".to_string()),
                message: str_field(d, "message").unwrap_or_else(|| "unknown error".to_string()),
                retryable: d.get("retryable").and_then(|v| v.as_bool()).unwrap_or(false),
            });
        }
        "checkpoint" => {
            snap.active_lease = None;
            let obj = Value::Object(d.iter().map(|(k, v)| (k.clone(), v.clone())).collect::<Map<_, _>>());
            if let Ok(mut ckpt) = serde_json::from_value::<CheckpointData>(obj) {
                if ckpt.created_at.trim().is_empty() {
                    ckpt.created_at = entry.ts.clone();
                }
                if ckpt.title.trim().is_empty() {
                    let src = ckpt
                        .compressed
                        .as_ref()
                        .and_then(|c| c.purpose.as_deref())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&ckpt.summary)
                        .replace('\n', " ");
                    let t = src.trim();
                    ckpt.title = if t.chars().count() <= 50 {
                        t.to_string()
                    } else {
                        let mut s: String = t.chars().take(49).collect();
                        s.push('…');
                        s
                    };
                }
                if ckpt.detail.trim().is_empty() {
                    ckpt.detail = ckpt
                        .compressed
                        .as_ref()
                        .and_then(|c| c.result.as_deref())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&ckpt.summary)
                        .to_string();
                }
                if ckpt.outcome == "rollback" {
                    snap.checkpoint = snap.checkpoints.last().cloned();
                } else {
                    snap.resume_checkpoint_id = Some(ckpt.checkpoint_id.clone());
                    snap.checkpoints.push(ckpt.clone());
                    snap.checkpoint = Some(ckpt);
                    if let Some(ref c) = snap.checkpoint {
                        match c.outcome.as_str() {
                            "succeeded" => snap.status = TaskStatus::Succeeded,
                            "stopped" => snap.status = TaskStatus::Stopped,
                            "failed" => snap.status = TaskStatus::Failed,
                            "ready_for_review" => {
                                snap.status = TaskStatus::ReadyForReview;
                                snap.stage = Some(TaskStage::ReadyForReview);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        "checkpoint.edited" => {
            if let Some(cid) = str_field(d, "checkpointId") {
                let new_title = str_field(d, "title");
                let new_summary = str_field(d, "summary");
                let new_detail = str_field(d, "detail");
                for ckpt in &mut snap.checkpoints {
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
                if let Some(ref mut cur) = snap.checkpoint {
                    if cur.checkpoint_id == cid {
                        if let Some(updated) = snap.checkpoints.iter().find(|c| c.checkpoint_id == cid) {
                            *cur = updated.clone();
                        }
                    }
                }
            }
        }
        "checkpoint.removed" => {
            if let Some(cid) = str_field(d, "checkpointId") {
                snap.checkpoints.retain(|c| c.checkpoint_id != cid);
                if snap.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()) == Some(cid.as_str()) {
                    snap.checkpoint = snap.checkpoints.last().cloned();
                    snap.resume_checkpoint_id = snap.checkpoint.as_ref().map(|c| c.checkpoint_id.clone());
                }
            }
        }
        "task.closed" => {
            snap.status = match str_field(d, "outcome").as_deref() {
                Some("failed") => TaskStatus::Failed,
                Some("stopped") => TaskStatus::Stopped,
                _ => TaskStatus::Succeeded,
            };
            snap.stage = Some(TaskStage::Closed);
            snap.closed_by = str_field(d, "closedBy").or_else(|| snap.creator_id.clone());
            snap.closed_at = Some(entry.ts.clone());
            if let Some(cb) = &snap.closed_by {
                snap.current_owner = Some(cb.clone());
            }
            snap.proxy_agent = None;
            snap.active_lease = None;
            snap.waiting_question = None;
        }
        _ => {}
    }
}

impl ha_types::JournalSink for JsonlStore {
    fn journal_path(&self, task_id: &str) -> std::path::PathBuf {
        JsonlStore::journal_path(self, task_id)
    }

    fn append(
        &self,
        path: &std::path::Path,
        kind: &str,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError> {
        JsonlStore::append(self, path, kind, data)
    }

    fn rebuild_task_snapshot(&self, task_id: &str) -> Option<TaskSnapshot> {
        JsonlStore::rebuild_task_snapshot(self, task_id)
    }

    fn cas_task_transition_box(
        &self,
        task_id: &str,
        expected_epoch: u64,
        kind: &str,
        build_data: Box<dyn FnOnce(Option<&TaskSnapshot>, u64) -> BTreeMap<String, Value> + '_>,
    ) -> Result<(JournalEntry, TaskSnapshot), KernelError> {
        JsonlStore::cas_task_transition(self, task_id, expected_epoch, kind, build_data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tolerates_truncated_crash_line_and_enforces_cas_epoch() {
        let dir = std::env::temp_dir().join(format!("ha-store-test-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);
        let (_, snap) = store
            .cas_task_transition("task-1", 0, "task.created", |_, _| {
                let mut m = BTreeMap::new();
                m.insert("title".into(), Value::String("demo".into()));
                m.insert("directive".into(), Value::String("run demo".into()));
                m.insert("currentOwner".into(), Value::String("proj:implicit".into()));
                m
            })
            .unwrap();
        assert_eq!(snap.owner_epoch, 1);

        // Append a truncated crash line
        let mut f = OpenOptions::new().append(true).open(store.journal_path("task-1")).unwrap();
        write!(f, "{{\"seq\":2,\"kind\":\"broken").unwrap();

        let rebuilt = store.rebuild_task_snapshot("task-1").unwrap();
        assert_eq!(rebuilt.title, "demo");
        assert_eq!(rebuilt.owner_epoch, 1);

        // Stale epoch must fail with CasConflict
        let err = store.cas_task_transition("task-1", 0, "task.updated", |_, _| BTreeMap::new()).unwrap_err();
        assert!(matches!(err, KernelError::CasConflict { expected: 0, actual: 1, .. }));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compresses_100_checkpoints_into_hierarchical_index_layer() {
        let dir = std::env::temp_dir().join(format!("ha-store-idx-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);
        store
            .cas_task_transition("task-100", 0, "task.created", |_, _| {
                let mut m = BTreeMap::new();
                m.insert("title".into(), Value::String("long task".into()));
                m.insert("directive".into(), Value::String("run 105 turns".into()));
                m
            })
            .unwrap();
        for i in 1..=105u64 {
            let mut m = BTreeMap::new();
            m.insert("checkpointId".into(), Value::String(format!("ckpt-{i}")));
            m.insert("outcome".into(), Value::String("succeeded".into()));
            m.insert("summary".into(), Value::String(format!("step {i}")));
            m.insert("turnCount".into(), Value::from(i));
            store.append(&store.journal_path("task-100"), "checkpoint", m).unwrap();
        }
        let layers = store.ensure_hierarchical_checkpoint_index("task-100", 1000, 262_144).unwrap();
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].count, 100);
        assert_eq!(layers[0].trigger, IndexCompressionTrigger::Checkpoint100);
        assert_eq!(layers[0].from_checkpoint_id, "ckpt-1");
        assert_eq!(layers[0].to_checkpoint_id, "ckpt-100");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_cas_allows_exactly_one_winner_and_monotonic_seq() {
        let dir = std::env::temp_dir().join(format!("ha-store-cas-race-{}", Uuid::new_v4().simple()));
        let store = Arc::new(JsonlStore::new(&dir));
        store
            .cas_task_transition("task-race", 0, "task.created", |_, _| {
                let mut m = BTreeMap::new();
                m.insert("title".into(), Value::String("race".into()));
                m.insert("directive".into(), Value::String("race".into()));
                m
            })
            .unwrap();

        let mut handles = Vec::new();
        for i in 0..8 {
            let s = Arc::clone(&store);
            handles.push(std::thread::spawn(move || {
                s.cas_task_transition("task-race", 1, "task.handoff", |_, _| {
                    let mut m = BTreeMap::new();
                    m.insert("toOwner".into(), Value::String(format!("worker-{i}")));
                    m.insert("stage".into(), Value::String("executing".into()));
                    m
                })
            }));
        }
        let mut wins = 0usize;
        let mut conflicts = 0usize;
        for h in handles {
            match h.join().unwrap() {
                Ok(_) => wins += 1,
                Err(KernelError::CasConflict { expected: 1, actual: 2, .. }) => conflicts += 1,
                Err(e) => panic!("unexpected error: {e}"),
            }
        }
        assert_eq!(wins, 1, "exactly one thread must win CAS on epoch 1");
        assert_eq!(conflicts, 7, "all other threads must observe CasConflict");

        let entries = store.replay(&store.journal_path("task-race"));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].seq, 1);
        assert_eq!(entries[1].seq, 2);

        // Verify task.error transitions status to Failed and clears active_lease
        store
            .append(&store.journal_path("task-race"), "task.error", {
                let mut m = BTreeMap::new();
                m.insert("code".into(), Value::String("provider.500".into()));
                m.insert("message".into(), Value::String("boom".into()));
                m
            })
            .unwrap();
        let failed = store.rebuild_task_snapshot("task-race").unwrap();
        assert_eq!(failed.status, TaskStatus::Failed);
        assert!(failed.active_lease.is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
