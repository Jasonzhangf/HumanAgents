use chrono::Utc;
use ha_types::{
    CheckpointData, CheckpointIndexLayer, ImageAttachment, IndexCompressionTrigger, JournalEntry,
    KernelError, SubagentRole, TaskAuthorityRole, TaskErrorInfo, TaskLease, TaskParticipant,
    TaskSnapshot, TaskStage, TaskStatus, TimeRange,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub struct JsonlStore {
    root_dir: PathBuf,
    path_locks: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
    seq_cache: Mutex<HashMap<PathBuf, u64>>,
}

impl JsonlStore {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        let root_dir = root_dir.into();
        let _ = fs::create_dir_all(&root_dir);
        Self {
            root_dir,
            path_locks: Mutex::new(HashMap::new()),
            seq_cache: Mutex::new(HashMap::new()),
        }
    }

    fn lock_for_path(&self, path: &Path) -> Arc<Mutex<()>> {
        let mut map = self
            .path_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            map.entry(path.to_path_buf())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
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

    /// Crash-tolerant replay: skips any truncated trailing line from an unclean shutdown,
    /// while logging mid-file corruption rather than silently swallowing it.
    pub fn replay(&self, file_path: &Path) -> Vec<JournalEntry> {
        let raw = match fs::read_to_string(file_path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(e) => {
                eprintln!("[ha-store] replay I/O error reading {}: {e}", file_path.display());
                return Vec::new();
            }
        };
        let mut entries = Vec::new();
        let lines: Vec<&str> = raw.lines().collect();
        let last_idx = lines.len().saturating_sub(1);
        for (idx, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match serde_json::from_str::<JournalEntry>(trimmed) {
                Ok(entry) => entries.push(entry),
                Err(e) if idx < last_idx => {
                    eprintln!(
                        "[ha-store] corrupt mid-file JSONL line {}:{} skipped: {e}",
                        file_path.display(),
                        idx + 1
                    );
                }
                Err(_) => {}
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

    fn resolve_last_seq_cold(&self, file_path: &Path) -> u64 {
        for window in [64 * 1024u64, 512 * 1024, 4 * 1024 * 1024] {
            let tail = self.replay_tail(file_path, 1, window);
            if let Some(last) = tail.last() {
                return last.seq;
            }
            let file_len = fs::metadata(file_path).map(|m| m.len()).unwrap_or(0);
            if file_len <= window {
                return 0;
            }
        }
        self.replay(file_path).last().map(|e| e.seq).unwrap_or(0)
    }

    fn ensure_trailing_newline_if_needed(file_path: &Path) -> Result<(), KernelError> {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut f) = OpenOptions::new().read(true).write(true).open(file_path) else {
            return Ok(());
        };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len == 0 {
            return Ok(());
        }
        if f.seek(SeekFrom::End(-1)).is_ok() {
            let mut last_byte = [0u8; 1];
            if f.read_exact(&mut last_byte).is_ok() && last_byte[0] != b'\n' {
                f.seek(SeekFrom::End(0))?;
                f.write_all(b"\n")?;
            }
        }
        Ok(())
    }

    fn append_unlocked(
        &self,
        file_path: &Path,
        kind: impl Into<String>,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError> {
        if let Some(parent) = file_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let kind_str = kind.into();
        let cached_seq = self
            .seq_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(file_path)
            .copied();
        let last_seq = match cached_seq {
            Some(s) => s,
            None => {
                // On cold open, repair any crash-truncated trailing line so the new entry
                // never concatenates onto a corrupt line and gets lost on replay.
                Self::ensure_trailing_newline_if_needed(file_path)?;
                self.resolve_last_seq_cold(file_path)
            }
        };
        let next_seq = last_seq + 1;
        let entry = JournalEntry {
            seq: next_seq,
            ts: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            kind: kind_str.clone(),
            data,
        };
        let line = serde_json::to_string(&entry)?;
        let mut file = OpenOptions::new().create(true).append(true).open(file_path)?;
        writeln!(file, "{line}")?;
        if matches!(
            kind_str.as_str(),
            "checkpoint" | "task.closed" | "task.handoff" | "task.created" | "task.approval_resolved"
        ) {
            file.sync_data()?;
        }
        self.seq_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(file_path.to_path_buf(), next_seq);
        Ok(entry)
    }

    pub fn with_path_lock<T, F: FnOnce() -> T>(&self, file_path: &Path, f: F) -> T {
        let lock = self.lock_for_path(file_path);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        f()
    }

    /// Return the next monotonic sequence number for `file_path` using the store's per-path
    /// `seq_cache` (bounded cold-tail scan, zero full-file read, zero global static leaks).
    pub fn next_seq_for_path(&self, file_path: &Path) -> u64 {
        let lock = self.lock_for_path(file_path);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let cached = self
            .seq_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(file_path)
            .copied();
        let last = match cached {
            Some(s) => s,
            None => self.resolve_last_seq_cold(file_path),
        };
        let next = last + 1;
        self.seq_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(file_path.to_path_buf(), next);
        next
    }

    /// Atomically read, transform, and rewrite a JSONL file while holding its per-path lock
    /// across the entire read-modify-write cycle (eliminating TOCTOU lost-append races).
    pub fn update_atomic<F>(
        &self,
        file_path: &Path,
        transform: F,
    ) -> Result<Vec<JournalEntry>, KernelError>
    where
        F: FnOnce(Vec<JournalEntry>) -> Vec<JournalEntry>,
    {
        let lock = self.lock_for_path(file_path);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let kept = transform(self.replay(file_path));
        if let Some(parent) = file_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut buf = String::new();
        for e in &kept {
            buf.push_str(&serde_json::to_string(e)?);
            buf.push('\n');
        }
        let tmp = file_path.with_extension(format!("tmp-{}", Uuid::new_v4().simple()));
        let mut f = fs::File::create(&tmp)?;
        if let Err(e) = f.write_all(buf.as_bytes()).and_then(|_| f.sync_data()) {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        drop(f);
        if let Err(e) = fs::rename(&tmp, file_path) {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        let max_seq = kept.iter().map(|e| e.seq).max().unwrap_or(0);
        self.seq_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(file_path.to_path_buf(), max_seq);
        Ok(kept)
    }

    /// Atomically rewrite a JSONL file while holding its per-path lock so concurrent appends
    /// cannot be silently lost during read-filter-rename operations.
    pub fn rewrite_atomic(
        &self,
        file_path: &Path,
        entries: &[JournalEntry],
    ) -> Result<(), KernelError> {
        self.update_atomic(file_path, |_| entries.to_vec())?;
        Ok(())
    }

    pub fn append(
        &self,
        file_path: &Path,
        kind: impl Into<String>,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError> {
        let lock = self.lock_for_path(file_path);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        self.append_unlocked(file_path, kind, data)
    }

    /// Persistent CAS transition guarded by `ownerEpoch` and serialized per task journal.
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
        let jpath = self.journal_path(task_id);
        let lock = self.lock_for_path(&jpath);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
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
        let entry = self.append_unlocked(&jpath, kind, data)?;
        let snap = self
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        Ok((entry, snap))
    }

    /// Rebuilds authoritative TaskSnapshot from append-only journal.jsonl (100% compatible with TS kernel format).
    pub fn rebuild_task_snapshot(&self, task_id: &str) -> Option<TaskSnapshot> {
        let entries = self.replay(&self.journal_path(task_id));
        if entries.is_empty() {
            return None;
        }
        let created_at = entries[0].ts.clone();
        let mut updated_at = created_at.clone();
        let mut title = task_id.to_string();
        let mut directive = String::new();
        let mut status = TaskStatus::Created;
        let mut stage: Option<TaskStage> = None;
        let mut output = String::new();
        let mut turn_count: u64 = 0;
        let mut retry_count: u64 = 0;
        let mut checkpoint: Option<CheckpointData> = None;
        let mut checkpoints: Vec<CheckpointData> = Vec::new();
        let mut failed_attempts: Vec<ha_types::FailedAttempt> = Vec::new();
        let mut project_id: Option<String> = None;
        let mut parent_task_id: Option<String> = None;
        let mut ticket_id: Option<String> = None;
        let mut creator_id: Option<String> = None;
        let mut manager_id: Option<String> = None;
        let mut current_owner: Option<String> = None;
        let mut proxy_agent: Option<String> = None;
        let mut owner_epoch: u64 = 0;
        let mut resume_checkpoint_id: Option<String> = None;
        let mut active_lease: Option<TaskLease> = None;
        let mut participant_map: BTreeMap<String, TaskParticipant> = BTreeMap::new();
        let mut progress_note: Option<String> = None;
        let mut closed_by: Option<String> = None;
        let mut closed_at: Option<String> = None;
        let mut requires_creator_close = false;
        let mut subagent_role: Option<SubagentRole> = None;
        let mut task_kind: Option<ha_types::TaskKind> = None;
        let mut provider_id: Option<String> = None;
        let mut model_override: Option<String> = None;
        let mut depends_on: Vec<String> = Vec::new();
        let mut write_scope: Vec<String> = Vec::new();
        let mut images: Vec<ImageAttachment> = Vec::new();
        let mut agent_key: Option<String> = None;
        let mut workspace_cwd: Option<String> = None;
        let mut error: Option<TaskErrorInfo> = None;
        let mut waiting_question: Option<String> = None;
        let mut pending_ask: Option<ha_types::PendingAsk> = None;
        let mut pending_approval: Option<ha_types::PendingApproval> = None;
        let mut archived = false;
        let mut plan_steps: Vec<ha_types::PlanStep> = Vec::new();
        let mut review_receipts: Vec<ha_types::ReviewReceipt> = Vec::new();

        let str_field = |d: &BTreeMap<String, Value>, k: &str| -> Option<String> {
            d.get(k)
                .and_then(|v| v.as_str())
                .map(ToString::to_string)
        };
        let parse_stage = |s: &str| -> Option<TaskStage> {
            serde_json::from_value(Value::String(s.to_string())).ok()
        };

        for entry in &entries {
            updated_at = entry.ts.clone();
            let d = &entry.data;
            if let Some(ep) = d.get("ownerEpoch").and_then(|v| v.as_u64()) {
                if ep >= owner_epoch {
                    owner_epoch = ep;
                }
            }
            if let Some(rcid) = str_field(d, "resumeCheckpointId").filter(|s| !s.is_empty()) {
                resume_checkpoint_id = Some(rcid);
            }

            match entry.kind.as_str() {
                "task.created" => {
                    if let Some(v) = str_field(d, "title") { title = v; }
                    if let Some(v) = str_field(d, "directive") { directive = v; }
                    if let Some(v) = str_field(d, "agentKey") { agent_key = Some(v); }
                    if let Some(v) = str_field(d, "workspaceCwd") { workspace_cwd = Some(v); }
                    if let Some(v) = str_field(d, "projectId") { project_id = Some(v); }
                    if let Some(v) = str_field(d, "parentTaskId") { parent_task_id = Some(v); }
                    if let Some(v) = str_field(d, "ticketId") { ticket_id = Some(v); }
                    if let Some(v) = str_field(d, "creatorId") { creator_id = Some(v); }
                    if let Some(v) = str_field(d, "managerId") { manager_id = Some(v); }
                    if let Some(v) = str_field(d, "currentOwner") {
                        current_owner = Some(v);
                    } else if current_owner.is_none() {
                        current_owner = agent_key.clone();
                    }
                    if let Some(b) = d.get("requiresCreatorClose").and_then(|v| v.as_bool()) {
                        requires_creator_close = b;
                    }
                    if let Some(v) = d.get("subagentRole").and_then(|v| serde_json::from_value(v.clone()).ok()) {
                        subagent_role = Some(v);
                    }
                    if let Some(tk) = d
                        .get("taskKind")
                        .and_then(|v| v.as_str())
                        .and_then(ha_types::TaskKind::parse_loose)
                    {
                        task_kind = Some(tk);
                    }
                    if let Some(v) = str_field(d, "providerId").filter(|s| !s.trim().is_empty()) {
                        provider_id = Some(v);
                    }
                    if let Some(v) = str_field(d, "modelOverride").filter(|s| !s.trim().is_empty()) {
                        model_override = Some(v);
                    }
                    if let Some(arr) = d.get("dependsOn").and_then(|v| v.as_array()) {
                        depends_on = arr.iter().filter_map(|v| v.as_str().map(ToString::to_string)).collect();
                    }
                    if let Some(arr) = d.get("writeScope").and_then(|v| v.as_array()) {
                        write_scope = arr.iter().filter_map(|v| v.as_str().map(ToString::to_string)).collect();
                    }
                    if let Some(v) = d.get("images") {
                        if let Ok(parsed) = serde_json::from_value::<Vec<ImageAttachment>>(v.clone()) {
                            images = parsed;
                        }
                    }
                    if owner_epoch == 0 {
                        owner_epoch = 1;
                    }
                    stage = str_field(d, "stage").and_then(|s| parse_stage(&s)).or(Some(TaskStage::Dispatching));
                    status = TaskStatus::Created;
                    if let Some(arr) = d.get("participants").and_then(|v| v.as_array()) {
                        for p in arr {
                            if let Ok(parsed) = serde_json::from_value::<TaskParticipant>(p.clone()) {
                                participant_map.insert(parsed.actor_id.clone(), parsed);
                            }
                        }
                    }
                }
                "task.reopened" => {
                    stage = Some(TaskStage::Executing);
                    status = TaskStatus::Queued;
                    closed_by = None;
                    closed_at = None;
                    error = None;
                    waiting_question = None;
                    pending_ask = None;
                    pending_approval = None;
                }
                "task.updated" => {
                    if let Some(v) = str_field(d, "progressNote") { progress_note = Some(v); }
                    if let Some(s) = str_field(d, "stage").and_then(|s| parse_stage(&s)) {
                        if s != TaskStage::Closed {
                            stage = Some(s);
                        }
                    }
                    if let Some(v) = str_field(d, "directive").filter(|s| !s.trim().is_empty()) {
                        directive = v;
                    }
                    if let Some(v) = str_field(d, "ticketId").filter(|s| !s.trim().is_empty()) {
                        ticket_id = Some(v);
                    }
                    if let Some(arr) = d.get("dependsOn").and_then(|v| v.as_array()) {
                        depends_on = arr
                            .iter()
                            .filter_map(|v| v.as_str().map(ToString::to_string))
                            .collect();
                    }
                }
                "task.handoff" => {
                    if let Some(to) = str_field(d, "toOwner") {
                        current_owner = Some(to.clone());
                        if to != "user" {
                            if matches!(str_field(d, "stage").as_deref(), Some("executing" | "dispatching")) {
                                agent_key = Some(to.clone());
                            }
                            participant_map.entry(to.clone()).or_insert_with(|| TaskParticipant {
                                actor_id: to,
                                role: TaskAuthorityRole::Executor,
                                joined_at: entry.ts.clone(),
                            });
                        }
                    }
                    proxy_agent = str_field(d, "proxyAgent");
                    if let Some(s) = str_field(d, "stage").and_then(|s| parse_stage(&s)) {
                        stage = Some(s);
                    }
                    if let Some(v) = str_field(d, "progressNote") { progress_note = Some(v); }
                    active_lease = None;
                    match stage {
                        Some(TaskStage::ReadyForReview) => {
                            status = TaskStatus::ReadyForReview;
                            waiting_question = None;
                            pending_ask = None;
                        }
                        Some(TaskStage::BlockedEscalated) => status = TaskStatus::Blocked,
                        Some(TaskStage::WaitingUser) => status = TaskStatus::Waiting,
                        Some(TaskStage::Executing | TaskStage::Dispatching) => {
                            waiting_question = None;
                            pending_ask = None;
                            if matches!(
                                status,
                                TaskStatus::Stopped | TaskStatus::Failed | TaskStatus::Succeeded | TaskStatus::Waiting | TaskStatus::Blocked
                            ) {
                                status = TaskStatus::Queued;
                            }
                        }
                        _ => {}
                    }
                }
                "task.lease_acquired" | "task.lease_recovered" => {
                    if let Some(h) = str_field(d, "holder") {
                        current_owner = Some(h.clone());
                    }
                    proxy_agent = None;
                    stage = Some(TaskStage::Executing);
                    status = TaskStatus::Running;
                    active_lease = Some(TaskLease {
                        run_id: str_field(d, "runId").unwrap_or_else(|| format!("run-{}", entry.seq)),
                        holder: str_field(d, "holder")
                            .or_else(|| current_owner.clone())
                            .unwrap_or_else(|| "kernel".to_string()),
                        pid: d.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                        acquired_at: entry.ts.clone(),
                        turn_count_at_start: turn_count,
                    });
                }
                "task.lease_released" => {
                    active_lease = None;
                }
                "task.queued" => {
                    if status != TaskStatus::Succeeded && stage != Some(TaskStage::Closed) {
                        status = TaskStatus::Queued;
                        if stage.is_none() || stage == Some(TaskStage::Dispatching) {
                            stage = Some(TaskStage::Dispatching);
                        }
                    }
                }
                "task.started" => {
                    status = TaskStatus::Running;
                    stage = Some(TaskStage::Executing);
                    error = None;
                    waiting_question = None;
                    pending_ask = None;
                    pending_approval = None;
                }
                "model.text" => {
                    if let Some(t) = str_field(d, "text") {
                        output.push_str(&t);
                    }
                    turn_count += 1;
                }
                "task.retry" => {
                    retry_count = d.get("attempt").and_then(|v| v.as_u64()).unwrap_or(retry_count + 1);
                }
                "task.blocked" | "task.approval_requested" => {
                    status = TaskStatus::Blocked;
                    stage = Some(TaskStage::BlockedEscalated);
                    let reason = str_field(d, "reason")
                        .or_else(|| str_field(d, "question"))
                        .unwrap_or_else(|| "任务受阻，等待权限或发起人审批".to_string());
                    waiting_question = Some(reason.clone());
                    if let Some(ap_val) = d.get("approval") {
                        if let Ok(ap) = serde_json::from_value::<ha_types::PendingApproval>(ap_val.clone()) {
                            pending_approval = Some(ap);
                        }
                    }
                    proxy_agent = str_field(d, "proxyAgent").or_else(|| creator_id.clone());
                    if let Some(ref pa) = proxy_agent {
                        if !pa.trim().is_empty() {
                            current_owner = Some(pa.clone());
                        }
                    }
                    active_lease = None;
                }
                "task.waiting" => {
                    let q_text = str_field(d, "question").unwrap_or_default();
                    waiting_question = if q_text.is_empty() { None } else { Some(q_text.clone()) };
                    let opts: Vec<ha_types::AskOption> = d
                        .get("options")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    if let Some(s) = item.as_str() {
                                        let trimmed = s.trim();
                                        if !trimmed.is_empty() {
                                            return Some(ha_types::AskOption { label: trimmed.to_string() });
                                        }
                                    } else if let Some(s) = item.get("label").and_then(|v| v.as_str()) {
                                        let trimmed = s.trim();
                                        if !trimmed.is_empty() {
                                            return Some(ha_types::AskOption { label: trimmed.to_string() });
                                        }
                                    }
                                    None
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if let Some(ap_val) = d.get("approval") {
                        if let Ok(ap) = serde_json::from_value::<ha_types::PendingApproval>(ap_val.clone()) {
                            pending_approval = Some(ap);
                        }
                    }
                    let asked_by = str_field(d, "askedBy").or_else(|| str_field(d, "proxyAgent"));
                    proxy_agent = str_field(d, "proxyAgent").or_else(|| creator_id.clone());
                    // Hard Invariant: ONLY Explicit Agent or CEO may wait on the human user (`WaitingUser` / `owner="user"`).
                    // Non-explicit agents (`implicit` / `memory`) may ONLY wait on subagents or their upstream Explicit/CEO agent.
                    let caller_can_wait_user = asked_by
                        .as_deref()
                        .map(|k| {
                            matches!(
                                ha_types::ConsoleAgentRole::from_agent_key(k),
                                ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
                            )
                        })
                        .unwrap_or(false)
                        && pending_approval
                            .as_ref()
                            .map(|ap| ap.requires_human)
                            .unwrap_or(true);
                    if caller_can_wait_user {
                        status = TaskStatus::Waiting;
                        stage = Some(TaskStage::WaitingUser);
                        pending_ask = Some(ha_types::PendingAsk {
                            question: q_text,
                            options: opts,
                            asked_by,
                        });
                        current_owner = Some("user".to_string());
                    } else {
                        status = TaskStatus::Blocked;
                        stage = Some(TaskStage::BlockedEscalated);
                        pending_ask = None;
                        if let Some(ref pa) = proxy_agent {
                            if !pa.trim().is_empty() && pa != "user" {
                                current_owner = Some(pa.clone());
                            }
                        }
                    }
                    active_lease = None;
                }
                "task.approval_resolved" => {
                    waiting_question = None;
                    pending_ask = None;
                    pending_approval = None;
                    let dec = str_field(d, "decision").unwrap_or_default();
                    if dec == "rejected" || dec == "reject" {
                        status = TaskStatus::Failed;
                        stage = Some(TaskStage::Closed);
                        active_lease = None;
                        error = Some(TaskErrorInfo {
                            code: "approval_rejected".to_string(),
                            message: str_field(d, "note")
                                .or_else(|| str_field(d, "reason"))
                                .unwrap_or_else(|| "审批被明确拒绝，任务已失败并关闭".to_string()),
                            retryable: false,
                        });
                    } else if dec == "approved" || dec == "approve" {
                        status = TaskStatus::Queued;
                        stage = Some(TaskStage::Executing);
                        error = None;
                    }
                }
                "task.archived" => {
                    archived = true;
                }
                "task.unarchived" => {
                    archived = false;
                }
                "task.plan_updated" => {
                    if let Some(steps_val) = d.get("steps") {
                        if let Ok(parsed) = serde_json::from_value::<Vec<ha_types::PlanStep>>(steps_val.clone()) {
                            plan_steps = parsed;
                        }
                    }
                }
                "task.input" => {
                    waiting_question = None;
                    pending_ask = None;
                    pending_approval = None;
                    if directive.trim().is_empty() {
                        if let Some(txt) = str_field(d, "text").filter(|s| !s.trim().is_empty()) {
                            directive = txt;
                        }
                    }
                    if current_owner.as_deref() == Some("user") {
                        current_owner = agent_key.clone().or_else(|| proxy_agent.clone()).or_else(|| creator_id.clone());
                        proxy_agent = None;
                    }
                }
                "task.error" | "task.failed" => {
                    status = TaskStatus::Failed;
                    active_lease = None;
                    error = Some(TaskErrorInfo {
                        code: str_field(d, "code").unwrap_or_else(|| entry.kind.clone()),
                        message: str_field(d, "message")
                            .or_else(|| str_field(d, "error"))
                            .unwrap_or_else(|| "unknown error".to_string()),
                        retryable: d.get("retryable").and_then(|v| v.as_bool()).unwrap_or(false),
                    });
                }
                "checkpoint" => {
                    active_lease = None;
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
                            checkpoint = checkpoints.last().cloned();
                        } else {
                            resume_checkpoint_id = Some(ckpt.checkpoint_id.clone());
                            checkpoints.push(ckpt.clone());
                            checkpoint = Some(ckpt.clone());
                            match ckpt.outcome.as_str() {
                                "succeeded" => status = TaskStatus::Succeeded,
                                "stopped" => status = TaskStatus::Stopped,
                                "failed" => status = TaskStatus::Failed,
                                "ready_for_review" => {
                                    status = TaskStatus::ReadyForReview;
                                    stage = Some(TaskStage::ReadyForReview);
                                }
                                "review.receipt" => {
                    if let Ok(rec) = serde_json::from_value::<ha_types::ReviewReceipt>(
                        Value::Object(d.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
                    ) {
                        review_receipts.push(rec);
                    }
                }
                _ => {}
                            }
                        }
                    }
                }
                "checkpoint.edited" => {
                    if let Some(cid) = str_field(d, "checkpointId") {
                        let new_title = str_field(d, "title");
                        let new_summary = str_field(d, "summary");
                        let new_detail = str_field(d, "detail");
                        for ckpt in &mut checkpoints {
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
                        if let Some(ref mut cur) = checkpoint {
                            if cur.checkpoint_id == cid {
                                if let Some(updated) = checkpoints.iter().find(|c| c.checkpoint_id == cid) {
                                    *cur = updated.clone();
                                }
                            }
                        }
                    }
                }
                "checkpoint.rollback" => {
                    let cid = str_field(d, "checkpointId")
                        .unwrap_or_else(|| format!("rollback-{}", entry.seq));
                    failed_attempts.push(ha_types::FailedAttempt {
                        checkpoint_id: cid,
                        parent_checkpoint_id: str_field(d, "parentCheckpointId"),
                        reason: str_field(d, "reason").unwrap_or_else(|| "探索回退".into()),
                        purpose: str_field(d, "purpose"),
                        summary: str_field(d, "summary").unwrap_or_default(),
                        created_at: entry.ts.clone(),
                    });
                }
                "checkpoint.removed" => {
                    if let Some(cid) = str_field(d, "checkpointId") {
                        checkpoints.retain(|c| c.checkpoint_id != cid);
                        if checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()) == Some(cid.as_str()) {
                            checkpoint = checkpoints.last().cloned();
                            resume_checkpoint_id = checkpoint.as_ref().map(|c| c.checkpoint_id.clone());
                        }
                    }
                }
                "task.closed" => {
                    status = match str_field(d, "outcome").as_deref() {
                        Some("failed") => TaskStatus::Failed,
                        Some("stopped") => TaskStatus::Stopped,
                        _ => TaskStatus::Succeeded,
                    };
                    stage = Some(TaskStage::Closed);
                    closed_by = str_field(d, "closedBy").or_else(|| creator_id.clone());
                    closed_at = Some(entry.ts.clone());
                    if let Some(cb) = &closed_by {
                        current_owner = Some(cb.clone());
                    }
                    proxy_agent = None;
                    active_lease = None;
                    waiting_question = None;
                    pending_ask = None;
                }
                "review.receipt" => {
                    if let Ok(rec) = serde_json::from_value::<ha_types::ReviewReceipt>(
                        Value::Object(d.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
                    ) {
                        review_receipts.push(rec);
                    }
                }
                _ => {}
            }
        }

        Some(TaskSnapshot {
            task_id: task_id.to_string(),
            title,
            directive,
            project_id,
            parent_task_id,
            ticket_id,
            creator_id,
            manager_id,
            current_owner,
            proxy_agent,
            owner_epoch,
            stage,
            resume_checkpoint_id,
            active_lease,
            participants: participant_map.into_values().collect(),
            progress_note,
            closed_by,
            closed_at,
            requires_creator_close,
            subagent_role,
            task_kind,
            provider_id,
            model_override,
            depends_on,
            write_scope,
            images,
            agent_key,
            workspace_cwd,
            status,
            output,
            turn_count,
            retry_count,
            created_at,
            updated_at,
            checkpoint,
            checkpoints,
            failed_attempts,
            error,
            waiting_question,
            pending_ask,
            pending_approval,
            archived,
            plan_steps,
            review_receipts,
        })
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
    fn non_explicit_waiting_never_assigns_user_as_owner_or_waiting_user_stage() {
        let dir = std::env::temp_dir().join(format!("ha-store-wait-{}", Uuid::new_v4().simple()));
        let store = JsonlStore::new(&dir);

        // 1) Implicit agent waiting MUST wait on upstream Explicit Agent, NEVER on user
        store
            .cas_task_transition("task-imp", 0, "task.created", |_, _| {
                let mut m = BTreeMap::new();
                m.insert("title".into(), Value::String("implicit task".into()));
                m.insert("directive".into(), Value::String("work".into()));
                m.insert("agentKey".into(), Value::String("proj-a:implicit".into()));
                m.insert("creatorId".into(), Value::String("proj-a:explicit".into()));
                m
            })
            .unwrap();
        let mut w_imp = BTreeMap::new();
        w_imp.insert("question".into(), Value::String("need manager decision".into()));
        w_imp.insert("askedBy".into(), Value::String("proj-a:implicit".into()));
        w_imp.insert("proxyAgent".into(), Value::String("proj-a:explicit".into()));
        store.append(&store.journal_path("task-imp"), "task.waiting", w_imp).unwrap();
        let snap_imp = store.rebuild_task_snapshot("task-imp").unwrap();
        assert_eq!(snap_imp.status, TaskStatus::Blocked);
        assert_eq!(snap_imp.stage, Some(TaskStage::BlockedEscalated));
        assert_eq!(snap_imp.current_owner.as_deref(), Some("proj-a:explicit"));
        assert!(snap_imp.pending_ask.is_none());

        // 2) Explicit agent waiting MAY wait on user (`WaitingUser` / `owner="user"`)
        store
            .cas_task_transition("task-exp", 0, "task.created", |_, _| {
                let mut m = BTreeMap::new();
                m.insert("title".into(), Value::String("explicit task".into()));
                m.insert("directive".into(), Value::String("ask human".into()));
                m.insert("agentKey".into(), Value::String("proj-a:explicit".into()));
                m
            })
            .unwrap();
        let mut w_exp = BTreeMap::new();
        w_exp.insert("question".into(), Value::String("please confirm".into()));
        w_exp.insert("askedBy".into(), Value::String("proj-a:explicit".into()));
        w_exp.insert("proxyAgent".into(), Value::String("proj-a:explicit".into()));
        store.append(&store.journal_path("task-exp"), "task.waiting", w_exp).unwrap();
        let snap_exp = store.rebuild_task_snapshot("task-exp").unwrap();
        assert_eq!(snap_exp.status, TaskStatus::Waiting);
        assert_eq!(snap_exp.stage, Some(TaskStage::WaitingUser));
        assert_eq!(snap_exp.current_owner.as_deref(), Some("user"));
        assert!(snap_exp.pending_ask.is_some());

        let _ = fs::remove_dir_all(&dir);
    }
}
