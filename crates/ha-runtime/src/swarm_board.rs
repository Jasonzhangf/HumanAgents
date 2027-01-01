use crate::KernelRuntime;
use crate::RecordTaskInput;
use ha_operators::project_center_op::{
    evaluate_swarm_board_wake, evaluate_swarm_model_switch, is_board_interrupt_kind,
    SwarmBoardWakeAction, SwarmBoardWakeFacts, SwarmModelSwitchAction, SwarmModelSwitchFacts,
};
use ha_types::{KernelError, TaskSnapshot, TaskStage, TaskStatus};
use pipeline_runtime::operators::parse_gate;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

fn sanitize_board_token(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn strip_code_spans_for_mentions(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 2 < bytes.len() && bytes[i] == b'`' && bytes[i + 1] == b'`' && bytes[i + 2] == b'`' {
            i += 3;
            while i < bytes.len() {
                if i + 2 < bytes.len()
                    && bytes[i] == b'`'
                    && bytes[i + 1] == b'`'
                    && bytes[i + 2] == b'`'
                {
                    i += 3;
                    break;
                }
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if bytes[i] == b'`' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'`' && bytes[i] != b'\n' {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            out.push(' ');
            continue;
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_valid_board_mention_token(token: &str) -> bool {
    if ha_operators::runtime_wire_op::is_swarm_board_role_mention_token(token)
        || is_default_viewer_mention(token)
    {
        return true;
    }
    if token.starts_with("task-") && token.len() > 5 {
        return true;
    }
    if token.contains(':') && token.len() > 3 {
        return true;
    }
    for prefix in ["w", "lead", "reviewer", "auditor"] {
        if let Some(rest) = token.strip_prefix(prefix) {
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

pub(crate) fn parse_board_mentions(text: &str) -> Vec<String> {
    let scrubbed = strip_code_spans_for_mentions(text);
    let mut mentions = Vec::new();
    let bytes = scrubbed.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let preceded_by_word = i > 0
                && (bytes[i - 1].is_ascii_alphanumeric()
                    || matches!(bytes[i - 1], b'.' | b'_' | b'-' | b'/'));
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() {
                let b = bytes[end];
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':') {
                    end += 1;
                } else {
                    break;
                }
            }
            if !preceded_by_word && end > start {
                let token = scrubbed[start..end].to_ascii_lowercase();
                if is_valid_board_mention_token(&token)
                    && !mentions.iter().any(|existing| existing == &token)
                {
                    mentions.push(token);
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    mentions
}

pub(crate) fn parse_board_screenshots(text: &str) -> Vec<Value> {
    let mut shots = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim().trim_start_matches(['-', '*', ' ']).trim();
        let Some((head, rest)) = trimmed.split_once(':') else {
            continue;
        };
        if !head.trim().eq_ignore_ascii_case("screenshot") {
            continue;
        }
        let (raw_path, raw_caption) = rest
            .split_once('|')
            .map(|(p, c)| (p.trim(), c.trim()))
            .unwrap_or((rest.trim(), ""));
        if raw_path.is_empty() {
            continue;
        }
        shots.push(json!({
            "path": raw_path,
            "caption": raw_caption,
        }));
    }
    shots
}

fn role_tag_for_member(t: &TaskSnapshot, root_task_id: &str) -> &'static str {
    if t.task_id == root_task_id {
        return if t.is_tech_master_mode() { "tech_master" } else { "leader" };
    }
    ha_operators::runtime_policy_tables::swarm_member_role_tag(t.policy_subagent_role())
}

pub(crate) fn assign_swarm_member_aliases(
    members: &[TaskSnapshot],
    root_task_id: &str,
) -> BTreeMap<String, String> {
    let lead_total = members
        .iter()
        .filter(|m| {
            m.task_id != root_task_id
                && ha_operators::runtime_wire_op::is_swarm_lead_role_tag(role_tag_for_member(
                    m,
                    root_task_id,
                ))
        })
        .count();
    let reviewer_total = members
        .iter()
        .filter(|m| m.task_id != root_task_id && role_tag_for_member(m, root_task_id) == "reviewer")
        .count();
    let auditor_total = members
        .iter()
        .filter(|m| m.task_id != root_task_id && role_tag_for_member(m, root_task_id) == "auditor")
        .count();
    let mut lead_idx = 0usize;
    let mut worker_idx = 0usize;
    let mut reviewer_idx = 0usize;
    let mut auditor_idx = 0usize;
    let mut map = BTreeMap::new();
    for m in members {
        if m.task_id == root_task_id {
            map.insert(m.task_id.clone(), "leader".to_string());
            continue;
        }
        let alias = match ha_operators::runtime_wire_op::classify_swarm_member_alias_bucket(
            role_tag_for_member(m, root_task_id),
        ) {
            ha_operators::runtime_wire_op::SwarmMemberAliasBucket::Lead => {
                lead_idx += 1;
                if lead_total <= 1 {
                    "lead".to_string()
                } else {
                    format!("lead{lead_idx}")
                }
            }
            ha_operators::runtime_wire_op::SwarmMemberAliasBucket::Reviewer => {
                reviewer_idx += 1;
                if reviewer_total <= 1 {
                    "reviewer".to_string()
                } else {
                    format!("reviewer{reviewer_idx}")
                }
            }
            ha_operators::runtime_wire_op::SwarmMemberAliasBucket::Auditor => {
                auditor_idx += 1;
                if auditor_total <= 1 {
                    "auditor".to_string()
                } else {
                    format!("auditor{auditor_idx}")
                }
            }
            ha_operators::runtime_wire_op::SwarmMemberAliasBucket::Worker => {
                worker_idx += 1;
                format!("w{worker_idx}")
            }
        };
        map.insert(m.task_id.clone(), alias);
    }
    map
}

fn task_matches_mention_list(
    t: &TaskSnapshot,
    root_task_id: &str,
    alias_opt: Option<&str>,
    mentions: &[String],
) -> bool {
    let id_low = t.task_id.to_ascii_lowercase();
    let role_tag = role_tag_for_member(t, root_task_id);
    let agent_low = t
        .agent_key
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let is_leader_like = t.task_id == root_task_id || role_tag == "leader" || role_tag == "lead";
    mentions.iter().any(|m| {
        m == &id_low
            || alias_opt.is_some_and(|a| m.eq_ignore_ascii_case(a))
            || m == role_tag
            || (is_leader_like
                && ha_operators::runtime_wire_op::is_swarm_board_leader_like_mention(m.as_str()))
            || (!agent_low.is_empty() && m == &agent_low)
            || (m == "explicit" && agent_low.ends_with(":explicit"))
            || (m == "ceo" && agent_low == ha_types::DEFAULT_CEO_AGENT_KEY)
    })
}

fn entry_matches_member(
    entry: &ha_types::JournalEntry,
    t: &TaskSnapshot,
    root_task_id: &str,
    alias_opt: Option<&str>,
) -> bool {
    let from_tid = entry
        .data
        .get("fromTaskId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if from_tid == t.task_id {
        return false;
    }
    let kind = entry
        .data
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("progress");
    let mentions: Vec<String> = entry
        .data
        .get("mentions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let direct_mention = task_matches_mention_list(t, root_task_id, alias_opt, &mentions);
    let is_all = mentions.iter().any(|m| m == "all");
    let wake_any = t.wake_on_board.as_deref() == Some("any");
    direct_mention || (is_board_interrupt_kind(kind) && (is_all || wake_any))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopedBoardFilter {
    All,
    AssignDone,
    MentionsMe,
}

impl ScopedBoardFilter {
    pub fn parse_loose(raw: Option<&str>) -> Self {
        let Some(s) = raw.map(|v| v.trim().to_ascii_lowercase()).filter(|v| !v.is_empty()) else {
            return Self::All;
        };
        serde_json::from_value::<Self>(Value::String(s)).unwrap_or(Self::All)
    }

    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::AssignDone => "assign_done",
            Self::MentionsMe => "mentions_me",
        }
    }
}

fn is_assign_or_done_kind(kind: &str) -> bool {
    ha_operators::project_center_op::is_board_assign_or_done_kind(kind)
}

fn is_default_viewer_mention(token: &str) -> bool {
    token == "human"
        || token == "user"
        || token == "explicit"
        || token == "ceo"
        || token == "all"
        || token.ends_with(":explicit")
        || token == ha_types::DEFAULT_CEO_AGENT_KEY
}

fn canonical_scope_key(project_id: &str) -> String {
    let trimmed = project_id.trim();
    if trimmed.is_empty() || ha_types::is_global_project(trimmed) || trimmed.eq_ignore_ascii_case("global") {
        ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()
    } else {
        ha_types::canonical_project_id(trimmed).to_string()
    }
}

fn cross_scope_explicit_targets(source_project_id: &str, mentions: &[String]) -> Vec<String> {
    let src_canon = canonical_scope_key(source_project_id);
    let mut targets = Vec::new();
    for m in mentions {
        let low = m.trim().trim_start_matches('@').to_ascii_lowercase();
        let resolved = if low == "ceo" || low == ha_types::DEFAULT_CEO_AGENT_KEY {
            if src_canon != ha_types::DEFAULT_GLOBAL_PROJECT_ID {
                Some(ha_types::DEFAULT_CEO_AGENT_KEY.to_string())
            } else {
                None
            }
        } else if let Some((proj, role)) = low.split_once(':') {
            if role == "explicit" {
                let target_canon = canonical_scope_key(proj);
                if target_canon != src_canon && target_canon != ha_types::DEFAULT_GLOBAL_PROJECT_ID {
                    Some(ha_types::default_explicit_agent_for_project(&target_canon))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some(t) = resolved {
            if !targets.iter().any(|existing| existing == &t) {
                targets.push(t);
            }
        }
    }
    targets
}

fn should_mirror_to_global_scope(
    source_project_id: &str,
    mentions: &[String],
    is_cross_project_ticket: bool,
) -> bool {
    let src_canon = canonical_scope_key(source_project_id);
    if src_canon == ha_types::DEFAULT_GLOBAL_PROJECT_ID {
        return false;
    }
    is_cross_project_ticket || !cross_scope_explicit_targets(&src_canon, mentions).is_empty()
}

pub(crate) fn filter_scope_board_messages<'a>(
    entries: &'a [ha_types::JournalEntry],
    filter: ScopedBoardFilter,
    viewer_tokens: &[String],
) -> Vec<&'a ha_types::JournalEntry> {
    match filter {
        ScopedBoardFilter::AssignDone => entries
            .iter()
            .filter(|e| {
                e.data
                    .get("kind")
                    .and_then(Value::as_str)
                    .is_some_and(is_assign_or_done_kind)
            })
            .collect(),
        ScopedBoardFilter::MentionsMe => entries
            .iter()
            .filter(|e| {
                let mentions: Vec<String> = e
                    .data
                    .get("mentions")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.trim().trim_start_matches('@').to_ascii_lowercase())
                            .collect()
                    })
                    .unwrap_or_default();
                if viewer_tokens.is_empty() {
                    mentions.iter().any(|m| is_default_viewer_mention(m.as_str()))
                } else {
                    mentions.iter().any(|m| {
                        m == "all"
                            || viewer_tokens
                                .iter()
                                .any(|vt| m.eq_ignore_ascii_case(vt.trim_start_matches('@')))
                    })
                }
            })
            .collect(),
        ScopedBoardFilter::All => entries.iter().collect(),
    }
}

pub struct ScopedBoardPostInput<'a> {
    pub project_id: &'a str,
    pub root_task_id: Option<&'a str>,
    pub ticket_id: Option<&'a str>,
    pub from_task_id: Option<&'a str>,
    pub from_name: &'a str,
    pub from_role: &'a str,
    pub kind: &'a str,
    pub text: &'a str,
    pub explicit_mentions: &'a [String],
    pub issuer: Option<&'a str>,
    pub goal: Option<&'a str>,
    pub outcome: Option<&'a str>,
    pub is_cross_project_ticket: bool,
    pub wake_targets: bool,
}

pub struct ScopedBoardQuery<'a> {
    pub project_id: &'a str,
    pub root_task_id: Option<&'a str>,
    pub since: Option<u64>,
    pub seqs: Option<&'a [u64]>,
    pub limit: usize,
    pub include_roster: bool,
    pub kind_filter: Option<&'a str>,
    pub from_task_id_filter: Option<&'a str>,
    pub board_filter: Option<&'a str>,
    pub viewer_mentions: Option<&'a [String]>,
}

struct AppendScopedBoardParams<'a> {
    project_id: &'a str,
    root_task_id: Option<&'a str>,
    ticket_id: Option<&'a str>,
    from_task_id: Option<&'a str>,
    from_name: &'a str,
    from_role: &'a str,
    kind: &'a str,
    text: &'a str,
    mentions: &'a [String],
    screenshots: &'a [Value],
    issuer: Option<&'a str>,
    goal: Option<&'a str>,
    outcome: Option<&'a str>,
    is_cross_project_ticket: bool,
}

struct AppendScopedBoardOutcome {
    scope: String,
    scope_entry: ha_types::JournalEntry,
    global_entry: Option<ha_types::JournalEntry>,
}

impl KernelRuntime {
    pub(crate) fn swarm_board_path(&self, root_task_id: &str) -> PathBuf {
        self.config
            .data_root
            .join("swarm-boards")
            .join(format!("{}.jsonl", sanitize_board_token(root_task_id)))
    }

    pub(crate) fn scoped_board_path(&self, project_id: &str) -> PathBuf {
        let canon = canonical_scope_key(project_id);
        self.config
            .data_root
            .join("swarm-boards")
            .join(format!("scope_{}.jsonl", sanitize_board_token(&canon)))
    }

    fn resolve_ticket_meta_for_board(&self, ticket_id: Option<&str>) -> (Option<String>, bool) {
        let Some(tid) = ticket_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return (None, false);
        };
        let Some(t) = self.get_structured_ticket(tid) else {
            return (Some(tid.to_string()), false);
        };
        let t_proj = canonical_scope_key(&t.project_id);
        let from_proj = t
            .from_project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(canonical_scope_key)
            .unwrap_or_else(|| {
                let derived = ha_types::project_id_from_agent_key(&t.from_agent_key);
                if derived.is_empty() {
                    t_proj.clone()
                } else {
                    canonical_scope_key(derived)
                }
            });
        (Some(t.ticket_id), from_proj != t_proj)
    }

    fn build_scoped_board_data(
        &self,
        scope_label: &str,
        params: &AppendScopedBoardParams<'_>,
    ) -> BTreeMap<String, Value> {
        let canon = canonical_scope_key(params.project_id);
        let mut data = BTreeMap::new();
        data.insert("scope".into(), Value::String(scope_label.to_string()));
        data.insert("projectId".into(), Value::String(canon));
        if let Some(rid) = parse_gate::first_non_empty(&[params.root_task_id]) {
            data.insert("rootTaskId".into(), Value::String(rid.to_string()));
        }
        if let Some(tid) = parse_gate::first_non_empty(&[params.ticket_id]) {
            data.insert("ticketId".into(), Value::String(tid.to_string()));
        }
        if let Some(ftid) = parse_gate::first_non_empty(&[params.from_task_id]) {
            data.insert("fromTaskId".into(), Value::String(ftid.to_string()));
        }
        data.insert("fromName".into(), Value::String(params.from_name.to_string()));
        data.insert("fromRole".into(), Value::String(params.from_role.to_string()));
        data.insert("kind".into(), Value::String(params.kind.to_string()));
        data.insert("text".into(), Value::String(params.text.to_string()));
        data.insert(
            "mentions".into(),
            Value::Array(params.mentions.iter().cloned().map(Value::String).collect()),
        );
        if !params.screenshots.is_empty() {
            data.insert(
                "screenshots".into(),
                Value::Array(params.screenshots.to_vec()),
            );
        }
        if let Some(issuer) = parse_gate::first_non_empty(&[params.issuer]) {
            data.insert("issuer".into(), Value::String(issuer.to_string()));
        }
        if let Some(goal) = parse_gate::first_non_empty(&[params.goal]) {
            data.insert("goal".into(), Value::String(goal.to_string()));
        }
        if let Some(outcome) = parse_gate::first_non_empty(&[params.outcome]) {
            data.insert("outcome".into(), Value::String(outcome.to_string()));
        }
        if params.is_cross_project_ticket {
            data.insert("crossProjectTicket".into(), Value::Bool(true));
        }
        data
    }

    pub(crate) fn append_scoped_board_entry_raw(
        &self,
        input: ScopedBoardPostInput<'_>,
    ) -> Result<Value, KernelError> {
        let trimmed = input.text.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid("消息内容不能为空".into()));
        }
        let canon = canonical_scope_key(input.project_id);
        let mut mentions = parse_board_mentions(trimmed);
        for raw_m in input.explicit_mentions {
            let clean = raw_m.trim().trim_start_matches('@').to_ascii_lowercase();
            if !clean.is_empty() && !mentions.iter().any(|x| x == &clean) {
                mentions.push(clean);
            }
        }
        let screenshots = parse_board_screenshots(trimmed);
        let (resolved_ticket, ticket_is_cross) =
            self.resolve_ticket_meta_for_board(input.ticket_id);
        let is_cross = input.is_cross_project_ticket || ticket_is_cross;
        let out = self.append_scoped_board_internal(&AppendScopedBoardParams {
            project_id: &canon,
            root_task_id: input.root_task_id,
            ticket_id: resolved_ticket.as_deref(),
            from_task_id: input.from_task_id,
            from_name: input.from_name,
            from_role: input.from_role,
            kind: input.kind,
            text: trimmed,
            mentions: &mentions,
            screenshots: &screenshots,
            issuer: input.issuer,
            goal: input.goal,
            outcome: input.outcome,
            is_cross_project_ticket: is_cross,
        })?;
        self.broadcast_update(
            "swarm.board_message",
            json!({
                "scope": out.scope,
                "projectId": canon,
                "rootTaskId": input.root_task_id,
                "ticketId": resolved_ticket,
                "seq": out.scope_entry.seq,
                "scopeSeq": out.scope_entry.seq,
                "globalMirrored": out.global_entry.is_some(),
                "fromTaskId": input.from_task_id,
                "fromName": input.from_name,
                "fromRole": input.from_role,
                "kind": input.kind,
                "mentions": mentions,
            }),
        );
        Ok(json!({
            "ok": true,
            "scope": out.scope,
            "projectId": canon,
            "rootTaskId": input.root_task_id,
            "ticketId": resolved_ticket,
            "seq": out.scope_entry.seq,
            "scopeSeq": out.scope_entry.seq,
            "globalMirrored": out.global_entry.is_some(),
            "globalSeq": out.global_entry.as_ref().map(|e| e.seq),
            "ts": out.scope_entry.ts,
            "kind": input.kind,
            "mentions": mentions,
            "screenshots": screenshots,
        }))
    }

    fn append_scoped_board_internal(
        &self,
        params: &AppendScopedBoardParams<'_>,
    ) -> Result<AppendScopedBoardOutcome, KernelError> {
        let canon = canonical_scope_key(params.project_id);
        let scope_label = if canon == ha_types::DEFAULT_GLOBAL_PROJECT_ID {
            "global".to_string()
        } else {
            "project".to_string()
        };
        let scope_data = self.build_scoped_board_data(&scope_label, params);
        let scope_entry = self.store.append(
            &self.scoped_board_path(&canon),
            "swarm.board_message",
            scope_data,
        )?;
        let global_entry = if should_mirror_to_global_scope(
            &canon,
            params.mentions,
            params.is_cross_project_ticket,
        ) {
            let mut global_data = self.build_scoped_board_data("global", params);
            global_data.insert("sourceProjectId".into(), Value::String(canon.clone()));
            global_data.insert("sourceScopeSeq".into(), Value::from(scope_entry.seq));
            Some(self.store.append(
                &self.scoped_board_path(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                "swarm.board_message",
                global_data,
            )?)
        } else {
            None
        };
        Ok(AppendScopedBoardOutcome {
            scope: scope_label,
            scope_entry,
            global_entry,
        })
    }

    fn find_cross_scope_target_task_id(&self, target_agent_key: &str) -> Option<String> {
        let low = target_agent_key.trim().to_ascii_lowercase();
        let target_proj = if low == ha_types::DEFAULT_CEO_AGENT_KEY {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()
        } else {
            canonical_scope_key(ha_types::project_id_from_agent_key(&low))
        };
        let st = self.read_scheduler();
        let mut candidates: Vec<&TaskSnapshot> = st
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && !t.status.is_terminal()
                    && t.agent_key
                        .as_deref()
                        .is_some_and(|ak| ak.eq_ignore_ascii_case(&low))
            })
            .map(|v| v.as_ref())
            .collect();
        if candidates.is_empty() {
            candidates = st
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && !t.status.is_terminal()
                        && t.parent_task_id.is_none()
                        && canonical_scope_key(
                            t.project_id
                                .as_deref()
                                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                        ) == target_proj
                })
                .map(|v| v.as_ref())
                .collect();
        }
        candidates.sort_by(|a, b| {
            let a_main = Self::is_shared_main_session_task(a);
            let b_main = Self::is_shared_main_session_task(b);
            b_main
                .cmp(&a_main)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        candidates.first().map(|t| t.task_id.clone())
    }

    fn wake_cross_scope_targets(
        self: &Arc<Self>,
        source_project_id: &str,
        entry: &ha_types::JournalEntry,
        mentions: &[String],
        from_task_id: Option<&str>,
        woken_task_ids: &mut Vec<String>,
        queued_task_ids: &mut Vec<String>,
    ) {
        let targets = cross_scope_explicit_targets(source_project_id, mentions);
        if targets.is_empty() {
            return;
        }
        let active_set = self.read_scheduler().active.clone();
        let from_agent_key = from_task_id
            .and_then(|ftid| self.get_task(ftid))
            .and_then(|t| t.snapshot.agent_key);
        let wake_msg = Self::format_board_entries_digest(std::slice::from_ref(entry));
        for target_key in targets {
            if from_agent_key
                .as_deref()
                .is_some_and(|ak| ak.eq_ignore_ascii_case(&target_key))
            {
                continue;
            }
            let Some(target_tid) = self.find_cross_scope_target_task_id(&target_key) else {
                continue;
            };
            if from_task_id == Some(target_tid.as_str())
                || woken_task_ids.iter().any(|x| x == &target_tid)
                || queued_task_ids.iter().any(|x| x == &target_tid)
            {
                continue;
            }
            let ev_id = format!("board:global:{}:{}", entry.seq, target_key);
            if active_set.contains(&target_tid) {
                match self.record_task_input_with_event_id(RecordTaskInput {
                    task_id: &target_tid,
                    text: &wake_msg,
                    source: "swarm_board",
                    raw_user_text: None,
                    images: &[],
                    use_directive_field: false,
                    delivery_event_id: Some(&ev_id),
                }) {
                    Ok(Some(_)) => {
                        let deferred = self.defer_requeue_if_active(&target_tid);
                        if !deferred {
                            if let Err(err) = self.ensure_delivery_queued(&target_tid) {
                                eprintln!(
                                    "[swarm-board] cross-scope enqueue {target_tid}: {err}"
                                );
                            }
                        }
                        queued_task_ids.push(target_tid);
                    }
                    Ok(None) => {}
                    Err(err) => eprintln!(
                        "[swarm-board] cross-scope record input {target_tid}: {err}"
                    ),
                }
            } else {
                match self.wake_task_with_correlated_input(
                    &target_tid,
                    &wake_msg,
                    "swarm_board_cross_scope_mention",
                    Some(&format!("收到跨作用域 Board #{} @提及", entry.seq)),
                    "swarm_board",
                    Some(&ev_id),
                ) {
                    Ok(true) => woken_task_ids.push(target_tid),
                    Ok(false) => {}
                    Err(err) => eprintln!(
                        "[swarm-board] cross-scope wake {target_tid}: {err}"
                    ),
                }
            }
        }
    }

    pub fn post_scoped_board_message(
        self: &Arc<Self>,
        input: ScopedBoardPostInput<'_>,
    ) -> Result<Value, KernelError> {
        let trimmed = input.text.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid("消息内容不能为空".into()));
        }
        let canon = canonical_scope_key(input.project_id);
        let mut mentions = parse_board_mentions(trimmed);
        for raw_m in input.explicit_mentions {
            let clean = raw_m.trim().trim_start_matches('@').to_ascii_lowercase();
            if !clean.is_empty() && !mentions.iter().any(|x| x == &clean) {
                mentions.push(clean);
            }
        }
        let screenshots = parse_board_screenshots(trimmed);
        let clean_root = input
            .root_task_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|rid| self.resolve_swarm_root_task_id(rid))
            .filter(|s| !s.is_empty());
        let (resolved_ticket, ticket_is_cross) =
            self.resolve_ticket_meta_for_board(input.ticket_id);
        let is_cross = input.is_cross_project_ticket || ticket_is_cross;
        let out = self.append_scoped_board_internal(&AppendScopedBoardParams {
            project_id: &canon,
            root_task_id: clean_root.as_deref(),
            ticket_id: resolved_ticket.as_deref(),
            from_task_id: input.from_task_id,
            from_name: input.from_name,
            from_role: input.from_role,
            kind: input.kind,
            text: trimmed,
            mentions: &mentions,
            screenshots: &screenshots,
            issuer: input.issuer,
            goal: input.goal,
            outcome: input.outcome,
            is_cross_project_ticket: is_cross,
        })?;

        let mut woken_task_ids = Vec::new();
        let mut queued_task_ids = Vec::new();
        let mut cursor_updates: Vec<(String, u64)> = Vec::new();
        let scope_cursor_seq = out.scope_entry.seq;
        if input.wake_targets {
            if let Some(ref g_entry) = out.global_entry {
                self.wake_cross_scope_targets(
                    &canon,
                    g_entry,
                    &mentions,
                    input.from_task_id,
                    &mut woken_task_ids,
                    &mut queued_task_ids,
                );
            } else if canon == ha_types::DEFAULT_GLOBAL_PROJECT_ID {
                self.wake_cross_scope_targets(
                    &canon,
                    &out.scope_entry,
                    &mentions,
                    input.from_task_id,
                    &mut woken_task_ids,
                    &mut queued_task_ids,
                );
            }
            let same_scope_members: Vec<TaskSnapshot> = {
                let st = self.read_scheduler();
                st.tasks
                    .values()
                    .filter(|t| {
                        !t.archived
                            && t.stage != Some(TaskStage::Closed)
                            && !t.status.is_terminal()
                            && canonical_scope_key(
                                t.project_id
                                    .as_deref()
                                    .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                            ) == canon
                    })
                    .map(|v| v.as_ref().clone())
                    .collect()
            };
            let active_set = self.read_scheduler().active.clone();
            let wake_msg = Self::format_board_entries_digest(std::slice::from_ref(&out.scope_entry));
            let fake_root = clean_root.as_deref().unwrap_or("");
            let aliases = assign_swarm_member_aliases(&same_scope_members, fake_root);
            for member in &same_scope_members {
                if input.from_task_id == Some(member.task_id.as_str())
                    || woken_task_ids.iter().any(|x| x == &member.task_id)
                    || queued_task_ids.iter().any(|x| x == &member.task_id)
                {
                    continue;
                }
                let alias_opt = aliases.get(&member.task_id).map(String::as_str);
                if !task_matches_mention_list(member, fake_root, alias_opt, &mentions) {
                    continue;
                }
                let ev_id = format!("board:scope:{}:{}:{}", canon, out.scope_entry.seq, member.task_id);
                if active_set.contains(&member.task_id) {
                    match self.record_task_input_with_event_id(RecordTaskInput {
                        task_id: &member.task_id,
                        text: &wake_msg,
                        source: "swarm_board",
                        raw_user_text: None,
                        images: &[],
                        use_directive_field: false,
                        delivery_event_id: Some(&ev_id),
                    }) {
                        Ok(Some(_)) => {
                            let deferred = self.defer_requeue_if_active(&member.task_id);
                            if !deferred {
                                if let Err(err) = self.ensure_delivery_queued(&member.task_id) {
                                    eprintln!(
                                        "[swarm-board] scope enqueue {}: {err}",
                                        member.task_id
                                    );
                                }
                            }
                            match self.append_task_board_cursor_journal(&member.task_id, scope_cursor_seq) {
                                Ok(true) => cursor_updates.push((member.task_id.clone(), scope_cursor_seq)),
                                Ok(false) => {}
                                Err(err) => eprintln!(
                                    "[swarm-board] record_task_board_cursor {}: {err}",
                                    member.task_id
                                ),
                            }
                            queued_task_ids.push(member.task_id.clone());
                        }
                        Ok(None) => {}
                        Err(err) => eprintln!(
                            "[swarm-board] scope record input {}: {err}",
                            member.task_id
                        ),
                    }
                } else {
                    match self.wake_task_with_correlated_input(
                        &member.task_id,
                        &wake_msg,
                        "swarm_board_mention",
                        Some(&format!("收到 Scoped Board #{} @提及", out.scope_entry.seq)),
                        "swarm_board",
                        Some(&ev_id),
                    ) {
                        Ok(true) => {
                            match self.append_task_board_cursor_journal(&member.task_id, scope_cursor_seq) {
                                Ok(true) => cursor_updates.push((member.task_id.clone(), scope_cursor_seq)),
                                Ok(false) => {}
                                Err(err) => eprintln!(
                                    "[swarm-board] record_task_board_cursor {}: {err}",
                                    member.task_id
                                ),
                            }
                            woken_task_ids.push(member.task_id.clone());
                        }
                        Ok(false) => {}
                        Err(err) => eprintln!(
                            "[swarm-board] scope wake {}: {err}",
                            member.task_id
                        ),
                    }
                }
            }
        }
        if let Some(ftid) = parse_gate::first_non_empty(&[input.from_task_id]) {
            match self.append_task_board_cursor_journal(ftid, scope_cursor_seq) {
                Ok(true) => cursor_updates.push((ftid.to_string(), scope_cursor_seq)),
                Ok(false) => {}
                Err(err) => eprintln!("[swarm-board] record_task_board_cursor sender {ftid}: {err}"),
            }
        }
        if !cursor_updates.is_empty() {
            let mut st = self.write_scheduler();
            for (tid, seq) in cursor_updates {
                if let Some(snap) = st.tasks.get_mut(&tid) {
                    let snap = Arc::make_mut(snap);
                    snap.last_board_seq = Some(snap.last_board_seq.map_or(seq, |prev| prev.max(seq)));
                }
            }
        }

        self.bump_tasks_version();
        self.broadcast_update(
            "swarm.board_message",
            json!({
                "scope": out.scope,
                "projectId": canon,
                "rootTaskId": clean_root,
                "ticketId": resolved_ticket,
                "seq": out.scope_entry.seq,
                "scopeSeq": out.scope_entry.seq,
                "globalMirrored": out.global_entry.is_some(),
                "fromTaskId": input.from_task_id,
                "fromName": input.from_name,
                "fromRole": input.from_role,
                "kind": input.kind,
                "mentions": mentions,
            }),
        );
        Ok(json!({
            "ok": true,
            "scope": out.scope,
            "projectId": canon,
            "rootTaskId": clean_root,
            "ticketId": resolved_ticket,
            "seq": out.scope_entry.seq,
            "scopeSeq": out.scope_entry.seq,
            "globalMirrored": out.global_entry.is_some(),
            "globalSeq": out.global_entry.as_ref().map(|e| e.seq),
            "ts": out.scope_entry.ts,
            "kind": input.kind,
            "mentions": mentions,
            "screenshots": screenshots,
            "wokenTaskIds": woken_task_ids,
            "queuedTaskIds": queued_task_ids,
        }))
    }

    pub fn resolve_swarm_root_task_id(&self, task_id: &str) -> String {
        let trimmed = task_id.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let st = self.read_scheduler();
        let mut cur = ha_types::task_ancestry_root(&st.tasks, trimmed, 32);
        if st.tasks.contains_key(&cur) {
            return cur;
        }
        let mut seen = HashSet::from([cur.clone()]);
        for _ in 0..32 {
            let parent = st
                .tasks
                .get(&cur)
                .and_then(|t| t.parent_task_id.clone())
                .or_else(|| {
                    self.store
                        .rebuild_task_snapshot(&cur)
                        .and_then(|t| t.parent_task_id)
                });
            let Some(pid) = parent.filter(|s| !s.trim().is_empty()) else {
                break;
            };
            if !seen.insert(pid.clone()) {
                break;
            }
            cur = ha_types::task_ancestry_root(&st.tasks, &pid, 32);
        }
        cur
    }

    pub fn collect_swarm_member_tasks(&self, root_task_id: &str) -> Vec<TaskSnapshot> {
        let st = self.read_scheduler();
        let mut members: Vec<TaskSnapshot> = st
            .tasks
            .values()
            .filter(|t| t.task_id == root_task_id || self.is_task_under_root(&st.tasks, t, root_task_id))
            .map(|v| v.as_ref().clone())
            .collect();
        members.sort_by(|a, b| {
            let a_root = a.task_id == root_task_id;
            let b_root = b.task_id == root_task_id;
            b_root
                .cmp(&a_root)
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        members
    }

    fn is_task_under_root(
        &self,
        tasks: &std::collections::HashMap<String, Arc<TaskSnapshot>>,
        task: &TaskSnapshot,
        root_task_id: &str,
    ) -> bool {
        ha_types::task_has_ancestor(tasks, task, root_task_id, 32)
    }

    pub fn post_swarm_board_message(
        self: &Arc<Self>,
        root_task_id: &str,
        (from_task_id, from_name, from_role): (Option<&str>, &str, &str),
        (kind, text): (&str, &str),
        explicit_mentions: &[String],
    ) -> Result<Value, KernelError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid("消息内容不能为空".into()));
        }
        let clean_root = self.resolve_swarm_root_task_id(root_task_id);
        let project_id = canonical_scope_key(
            self.get_task(&clean_root)
                .and_then(|t| t.snapshot.project_id)
                .as_deref()
                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
        );
        let raw_ticket_id = from_task_id
            .and_then(|ftid| self.get_task(ftid))
            .and_then(|t| t.snapshot.ticket_id)
            .or_else(|| self.get_task(&clean_root).and_then(|t| t.snapshot.ticket_id));
        let (resolved_ticket_id, is_cross_project_ticket) =
            self.resolve_ticket_meta_for_board(raw_ticket_id.as_deref());

        let mut mentions = parse_board_mentions(trimmed);
        for raw_m in explicit_mentions {
            let clean = raw_m.trim().trim_start_matches('@').to_ascii_lowercase();
            if !clean.is_empty() && !mentions.iter().any(|x| x == &clean) {
                mentions.push(clean);
            }
        }
        let screenshots = parse_board_screenshots(trimmed);

        let mut data = BTreeMap::new();
        data.insert("rootTaskId".into(), Value::String(clean_root.clone()));
        data.insert("projectId".into(), Value::String(project_id.clone()));
        if let Some(ref tid) = resolved_ticket_id {
            data.insert("ticketId".into(), Value::String(tid.clone()));
        }
        if let Some(ftid) = parse_gate::first_non_empty(&[from_task_id.as_deref()]) {
            data.insert("fromTaskId".into(), Value::String(ftid.to_string()));
        }
        data.insert("fromName".into(), Value::String(from_name.to_string()));
        data.insert("fromRole".into(), Value::String(from_role.to_string()));
        data.insert("kind".into(), Value::String(kind.to_string()));
        data.insert("text".into(), Value::String(trimmed.to_string()));
        data.insert(
            "mentions".into(),
            Value::Array(mentions.iter().cloned().map(Value::String).collect()),
        );
        if !screenshots.is_empty() {
            data.insert("screenshots".into(), Value::Array(screenshots.clone()));
        }

        let entry = self
            .store
            .append(&self.swarm_board_path(&clean_root), "swarm.board_message", data)?;
        let scoped_out = self.append_scoped_board_internal(&AppendScopedBoardParams {
            project_id: &project_id,
            root_task_id: Some(&clean_root),
            ticket_id: resolved_ticket_id.as_deref(),
            from_task_id,
            from_name,
            from_role,
            kind,
            text: trimmed,
            mentions: &mentions,
            screenshots: &screenshots,
            issuer: None,
            goal: None,
            outcome: None,
            is_cross_project_ticket,
        })?;
        let cursor_seq = scoped_out.scope_entry.seq;

        let members = self.collect_swarm_member_tasks(&clean_root);
        let aliases = assign_swarm_member_aliases(&members, &clean_root);
        let active_set = {
            let st = self.read_scheduler();
            st.active.clone()
        };
        let is_interrupt_kind = is_board_interrupt_kind(kind);
        let is_broadcast_all = mentions.iter().any(|m| m == "all");
        let mut woken_task_ids = Vec::new();
        let mut queued_task_ids = Vec::new();
        let mut escalated_closed_mentions = Vec::new();
        let mut cursor_updates: Vec<(String, u64)> = Vec::new();

        for member in &members {
            let is_self_author = from_task_id.is_some_and(|fid| fid == member.task_id);
            let is_closed = member.archived
                || member.stage == Some(TaskStage::Closed)
                || member.status.is_terminal();
            let is_actively_running = active_set.contains(&member.task_id);
            let member_alias = aliases.get(&member.task_id).map(String::as_str);
            let is_explicitly_mentioned =
                task_matches_mention_list(member, &clean_root, member_alias, &mentions);
            let wake_on_any = member.wake_on_board.as_deref() == Some("any");

            let action = evaluate_swarm_board_wake(SwarmBoardWakeFacts {
                is_interrupt_kind,
                is_self_author,
                is_closed,
                is_actively_running,
                is_explicitly_mentioned,
                is_broadcast_all,
                wake_on_any,
            })
            .map_err(KernelError::Invalid)?;

            if action == SwarmBoardWakeAction::Ignore {
                continue;
            }
            let ev_id = format!("board:{}:{}:{}", clean_root, entry.seq, member.task_id);
            let wake_msg = Self::format_board_entries_digest(std::slice::from_ref(&entry));
            match action {
                SwarmBoardWakeAction::Ignore => {}
                SwarmBoardWakeAction::EscalateClosedMentionToLeader => {
                    let closed_alias = member_alias.unwrap_or(member.task_id.as_str());
                    if from_task_id != Some(clean_root.as_str()) {
                        if let Some(leader) = members.iter().find(|m| m.task_id == clean_root) {
                            let leader_closed = leader.archived
                                || leader.stage == Some(TaskStage::Closed)
                                || leader.status.is_terminal();
                            if !leader_closed {
                                let fb_ev_id = format!(
                                    "board:{}:{}:closed-fallback:{}",
                                    clean_root, entry.seq, member.task_id
                                );
                                let fb_msg = format!(
                                    "[Swarm Board 终态成员提及回退] 消息 #{} 提及的 @{}（`{}`）已处于终态关闭，框架已自动回退由 @leader（`{}`）协调接管：\n{}",
                                    entry.seq, closed_alias, member.task_id, clean_root, trimmed
                                );
                                if active_set.contains(&clean_root) {
                                    if let Ok(Some(_)) = self.record_task_input_with_event_id(
                                        RecordTaskInput {
                                            task_id: &clean_root,
                                            text: &fb_msg,
                                            source: "swarm_board",
                                            raw_user_text: None,
                                            images: &[],
                                            use_directive_field: false,
                                            delivery_event_id: Some(&fb_ev_id),
                                        },
                                    ) {
                                        let _deferred = self.defer_requeue_if_active(&clean_root);
                                        if !queued_task_ids.iter().any(|x| x == &clean_root) {
                                            queued_task_ids.push(clean_root.clone());
                                        }
                                    }
                                } else if let Ok(true) = self.wake_task_with_correlated_input(
                                    &clean_root,
                                    &fb_msg,
                                    "swarm_board_closed_mention_fallback",
                                    Some(&format!(
                                        "Swarm Board #{} @{} 已终态，回退 @leader 协调",
                                        entry.seq, closed_alias
                                    )),
                                    "swarm_board",
                                    Some(&fb_ev_id),
                                ) {
                                    if !woken_task_ids.iter().any(|x| x == &clean_root) {
                                        woken_task_ids.push(clean_root.clone());
                                    }
                                }
                                escalated_closed_mentions.push(json!({
                                    "mentionedTaskId": member.task_id,
                                    "alias": format!("@{closed_alias}"),
                                    "escalatedToLeaderTaskId": clean_root,
                                }));
                            }
                        }
                    }
                }
                SwarmBoardWakeAction::DeferRequeueIfRunning => {
                    if let Ok(Some(_)) = self.record_task_input_with_event_id(RecordTaskInput {
                        task_id: &member.task_id,
                        text: &wake_msg,
                        source: "swarm_board",
                        raw_user_text: None,
                        images: &[],
                        use_directive_field: false,
                        delivery_event_id: Some(&ev_id),
                    }) {
                        let _deferred = self.defer_requeue_if_active(&member.task_id);
                        match self.append_task_board_cursor_journal(&member.task_id, cursor_seq) {
                            Ok(true) => cursor_updates.push((member.task_id.clone(), cursor_seq)),
                            Ok(false) => {}
                            Err(err) => eprintln!(
                                "[swarm-board] record_task_board_cursor {}: {err}",
                                member.task_id
                            ),
                        }
                        queued_task_ids.push(member.task_id.clone());
                    }
                }
                SwarmBoardWakeAction::DeliverMentionWake | SwarmBoardWakeAction::DeliverAnyWake => {
                    if let Ok(true) = self.wake_task_with_correlated_input(
                        &member.task_id,
                        &wake_msg,
                        "swarm_board_mention",
                        Some(&format!("收到 Swarm Board #{} @提及", entry.seq)),
                        "swarm_board",
                        Some(&ev_id),
                    ) {
                        match self.append_task_board_cursor_journal(&member.task_id, cursor_seq) {
                            Ok(true) => cursor_updates.push((member.task_id.clone(), cursor_seq)),
                            Ok(false) => {}
                            Err(err) => eprintln!("[swarm-board] record_task_board_cursor {}: {err}", member.task_id),
                        }
                        woken_task_ids.push(member.task_id.clone());
                    }
                }
            }
        }

        if let Some(ref g_entry) = scoped_out.global_entry {
            self.wake_cross_scope_targets(
                &project_id,
                g_entry,
                &mentions,
                from_task_id,
                &mut woken_task_ids,
                &mut queued_task_ids,
            );
        } else if project_id == ha_types::DEFAULT_GLOBAL_PROJECT_ID {
            self.wake_cross_scope_targets(
                &project_id,
                &scoped_out.scope_entry,
                &mentions,
                from_task_id,
                &mut woken_task_ids,
                &mut queued_task_ids,
            );
        }

        if let Some(ftid) = parse_gate::first_non_empty(&[from_task_id.as_deref()]) {
            match self.append_task_board_cursor_journal(ftid, cursor_seq) {
                Ok(true) => cursor_updates.push((ftid.to_string(), cursor_seq)),
                Ok(false) => {}
                Err(err) => eprintln!("[swarm-board] record_task_board_cursor sender {ftid}: {err}"),
            }
        }
        if !cursor_updates.is_empty() {
            let mut st = self.write_scheduler();
            for (tid, seq) in cursor_updates {
                if let Some(snap) = st.tasks.get_mut(&tid) {
                    let snap = Arc::make_mut(snap);
                    snap.last_board_seq = Some(snap.last_board_seq.map_or(seq, |prev| prev.max(seq)));
                }
            }
        }

        self.bump_tasks_version();
        self.broadcast_update(
            "swarm.board_message",
            json!({
                "scope": scoped_out.scope,
                "rootTaskId": clean_root,
                "projectId": project_id,
                "ticketId": resolved_ticket_id,
                "seq": entry.seq,
                "scopeSeq": scoped_out.scope_entry.seq,
                "globalMirrored": scoped_out.global_entry.is_some(),
                "fromTaskId": from_task_id,
                "fromName": from_name,
                "fromRole": from_role,
                "kind": kind,
                "mentions": mentions,
            }),
        );

        Ok(json!({
            "ok": true,
            "scope": scoped_out.scope,
            "rootTaskId": clean_root,
            "projectId": project_id,
            "ticketId": resolved_ticket_id,
            "seq": entry.seq,
            "scopeSeq": scoped_out.scope_entry.seq,
            "globalMirrored": scoped_out.global_entry.is_some(),
            "globalSeq": scoped_out.global_entry.as_ref().map(|e| e.seq),
            "ts": entry.ts,
            "kind": kind,
            "mentions": mentions,
            "screenshots": screenshots,
            "wokenTaskIds": woken_task_ids,
            "queuedTaskIds": queued_task_ids,
            "escalatedClosedMentions": escalated_closed_mentions,
        }))
    }

    pub fn post_swarm_division_of_labor_roster(
        self: &Arc<Self>,
        root_task_id: &str,
        author_task_id: &str,
        author_name: &str,
        author_role: &str,
        header_label: &str,
    ) {
        let clean_root = self.resolve_swarm_root_task_id(root_task_id);
        if clean_root.is_empty() {
            return;
        }
        let members = self.collect_swarm_member_tasks(&clean_root);
        if members.len() <= 1 {
            return;
        }
        let aliases = assign_swarm_member_aliases(&members, &clean_root);
        let mut lines = vec![format!("[{header_label}] 当前 Swarm 分工花名册（可直接 @别名 实时协同）：")];
        for m in &members {
            let alias = aliases
                .get(&m.task_id)
                .map(String::as_str)
                .unwrap_or(m.task_id.as_str());
            let role_tag = role_tag_for_member(m, &clean_root);
            let scope_str = if m.write_scope.is_empty() {
                "workspace".to_string()
            } else {
                m.write_scope.join(",")
            };
            lines.push(format!(
                "- `@{alias}` (`{}` | role={role_tag} | scope={scope_str}): {}",
                m.task_id, m.title
            ));
        }
        let text = lines.join("\n");
        if let Err(err) = self.post_swarm_board_message(
            &clean_root,
            (Some(author_task_id), author_name, author_role),
            ("note", &text),
            &[],
        ) {
            eprintln!("[swarm-board] post division-of-labor roster {clean_root}: {err}");
        }
    }

    pub(crate) fn has_active_scoped_board(&self, project_id: &str) -> bool {
        let canon = canonical_scope_key(project_id);
        let path = self.scoped_board_path(&canon);
        path.is_file() && std::fs::metadata(&path).is_ok_and(|m| m.len() > 0)
    }

    pub(crate) fn build_swarm_board_delta_tail(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
    ) -> Option<(u64, String)> {
        let project_id = canonical_scope_key(
            snap.project_id
                .as_deref()
                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
        );
        let clean_root = self.resolve_swarm_root_task_id(task_id);
        let scope_path = self.scoped_board_path(&project_id);
        let is_scoped_board = scope_path.exists();
        let (board_path, scope_label) = if is_scoped_board {
            (
                scope_path,
                if project_id == ha_types::DEFAULT_GLOBAL_PROJECT_ID {
                    "global"
                } else {
                    "project"
                },
            )
        } else if !clean_root.is_empty() && self.swarm_board_path(&clean_root).exists() {
            (self.swarm_board_path(&clean_root), "root")
        } else {
            return None;
        };
        let all_entries = self.store.replay(&board_path);
        let head_seq = all_entries.last().map(|e| e.seq).unwrap_or(0);
        let seen_seq = snap.last_board_seq.unwrap_or(0);
        if head_seq == 0 || head_seq <= seen_seq {
            return None;
        }
        let primary_root = (!clean_root.is_empty())
            .then(|| clean_root.clone())
            .or_else(|| self.resolve_project_swarm_root_task_id(&project_id));
        let alias_root = primary_root.as_deref().unwrap_or("");
        let members = if is_scoped_board {
            let st = self.read_scheduler();
            let mut list: Vec<TaskSnapshot> = st
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && canonical_scope_key(
                            t.project_id
                                .as_deref()
                                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                        ) == project_id
                })
                .map(|v| v.as_ref().clone())
                .collect();
            list.sort_by(|a, b| {
                let a_live = a.stage != Some(TaskStage::Closed) && !a.status.is_terminal();
                let b_live = b.stage != Some(TaskStage::Closed) && !b.status.is_terminal();
                let a_root = !alias_root.is_empty() && a.task_id == alias_root;
                let b_root = !alias_root.is_empty() && b.task_id == alias_root;
                b_root
                    .cmp(&a_root)
                    .then_with(|| b_live.cmp(&a_live))
                    .then_with(|| b.updated_at.cmp(&a.updated_at))
                    .then_with(|| a.task_id.cmp(&b.task_id))
            });
            list.truncate(32);
            list
        } else if !clean_root.is_empty() {
            self.collect_swarm_member_tasks(&clean_root)
        } else {
            Vec::new()
        };
        let aliases = assign_swarm_member_aliases(&members, alias_root);
        let my_alias = aliases.get(task_id).map(String::as_str);
        let my_ticket_id = snap.ticket_id.as_deref().filter(|s| !s.trim().is_empty());

        let unseen: Vec<&ha_types::JournalEntry> = all_entries
            .iter()
            .filter(|e| {
                if e.seq <= seen_seq {
                    return false;
                }
                let from_tid = e.data.get("fromTaskId").and_then(Value::as_str).unwrap_or("");
                if from_tid == task_id {
                    return false;
                }
                let kind = e.data.get("kind").and_then(Value::as_str).unwrap_or("note");
                let mentions: Vec<String> = e
                    .data
                    .get("mentions")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.trim().trim_start_matches('@').to_ascii_lowercase())
                            .collect()
                    })
                    .unwrap_or_default();
                let is_mentioned =
                    task_matches_mention_list(snap, alias_root, my_alias, &mentions);
                let shares_ticket = my_ticket_id.is_some_and(|tid| {
                    e.data.get("ticketId").and_then(Value::as_str) == Some(tid)
                });
                let is_goal_update = e
                    .data
                    .get("goal")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty());
                is_mentioned || shares_ticket || is_assign_or_done_kind(kind) || is_goal_update
            })
            .collect();
        if unseen.is_empty() {
            return None;
        }
        let roster_summary: Vec<String> = members
            .iter()
            .filter(|m| !m.archived)
            .map(|m| {
                let alias = aliases
                    .get(&m.task_id)
                    .map(String::as_str)
                    .unwrap_or(m.task_id.as_str());
                let role_tag = role_tag_for_member(m, alias_root);
                let ticket_part = m
                    .ticket_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|tid| format!(" ticket={tid}"))
                    .unwrap_or_default();
                let goal_part = m
                    .goal_patches
                    .last()
                    .and_then(|gp| {
                        gp.goal_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                let t = gp.text.trim();
                                (!t.is_empty()).then_some(t)
                            })
                    })
                    .map(|g| {
                        let clipped = parse_gate::truncate_chars(g, 40, "...").0;
                        format!(" goal={clipped}")
                    })
                    .unwrap_or_default();
                let scope_part = if m.write_scope.is_empty() {
                    String::new()
                } else {
                    format!(" scope={}", m.write_scope.join(","))
                };
                format!(
                    "@{alias}({} role={role_tag} status={:?}{ticket_part}{goal_part}{scope_part})",
                    m.task_id, m.status
                )
            })
            .collect();
        let tail_start = unseen.len().saturating_sub(8);
        let mut lines = vec![format!(
            "<swarm-board-delta scope=\"{scope_label}\" projectId=\"{project_id}\" rootTaskId=\"{clean_root}\" sinceSeq=\"{seen_seq}\" headSeq=\"{head_seq}\">",
        )];
        if !roster_summary.is_empty() {
            lines.push(format!("Active Roster: {}", roster_summary.join(" | ")));
        }
        for e in &unseen[tail_start..] {
            let from_tid = e.data.get("fromTaskId").and_then(Value::as_str).unwrap_or("");
            let from_alias = aliases
                .get(from_tid)
                .map(|a| format!("@{a}"))
                .or_else(|| {
                    e.data
                        .get("fromName")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .unwrap_or_else(|| "member".to_string());
            let kind = e.data.get("kind").and_then(Value::as_str).unwrap_or("note");
            let ticket_tag = e
                .data
                .get("ticketId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|tid| format!(" {tid}"))
                .unwrap_or_default();
            let raw_text = e.data.get("text").and_then(Value::as_str).unwrap_or("");
            let collapsed = raw_text.split_whitespace().collect::<Vec<_>>().join(" ");
            let clipped = parse_gate::truncate_chars(&collapsed, 300, "...").0;
            lines.push(format!(
                "- [#{seq} {from_alias} · {kind}{ticket_tag}] {clipped}",
                seq = e.seq
            ));
        }
        lines.push("</swarm-board-delta>".to_string());
        Some((head_seq, lines.join("\n")))
    }

    fn append_task_board_cursor_journal(
        &self,
        task_id: &str,
        board_seq: u64,
    ) -> Result<bool, KernelError> {
        let jpath = self.store.journal_path(task_id);
        if !jpath.exists() {
            return Ok(false);
        }
        let mut upd = BTreeMap::new();
        upd.insert("lastBoardSeq".into(), Value::from(board_seq));
        self.store.append(&jpath, "task.updated", upd)?;
        Ok(true)
    }

    pub(crate) fn record_task_board_cursor(
        &self,
        task_id: &str,
        board_seq: u64,
    ) -> Result<(), KernelError> {
        if self.append_task_board_cursor_journal(task_id, board_seq)? {
            let mut st = self.write_scheduler();
            if let Some(snap) = st.tasks.get_mut(task_id) {
                let snap = Arc::make_mut(snap);
                snap.last_board_seq =
                    Some(snap.last_board_seq.map_or(board_seq, |prev| prev.max(board_seq)));
            }
        }
        Ok(())
    }

    pub fn read_swarm_board(
        &self,
        root_task_id: &str,
        since: Option<u64>,
        seqs: Option<&[u64]>,
        limit: usize,
        include_roster: bool,
    ) -> Value {
        self.read_swarm_board_filtered(
            root_task_id,
            since,
            seqs,
            limit,
            include_roster,
            None,
            None,
        )
    }

    pub fn read_swarm_board_filtered(
        &self,
        root_task_id: &str,
        since: Option<u64>,
        seqs: Option<&[u64]>,
        limit: usize,
        include_roster: bool,
        kind_filter: Option<&str>,
        from_task_id_filter: Option<&str>,
    ) -> Value {
        let clean_root = self.resolve_swarm_root_task_id(root_task_id);
        let all_entries = self.store.replay(&self.swarm_board_path(&clean_root));
        let head_seq = all_entries.last().map(|e| e.seq).unwrap_or(0);
        let bounded_limit = limit.clamp(1, 100);
        let norm_kind = kind_filter
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let norm_from = from_task_id_filter
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut latest_notes_by_task: serde_json::Map<String, Value> = serde_json::Map::new();
        for e in &all_entries {
            let k = e
                .data
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("progress")
                .trim()
                .to_ascii_lowercase();
            if k != "note" && k != "progress" {
                continue;
            }
            let Some(ftid) = e
                .data
                .get("fromTaskId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let entry_val = json!({
                "seq": e.seq,
                "ts": e.ts,
                "kind": k,
                "text": e.data.get("text").cloned().unwrap_or_else(|| json!("")),
                "fromName": e.data.get("fromName").cloned().unwrap_or_else(|| json!("unknown")),
                "fromRole": e.data.get("fromRole").cloned().unwrap_or_else(|| json!("member")),
            });
            latest_notes_by_task.insert(ftid.to_string(), entry_val);
        }

        let filtered: Vec<&ha_types::JournalEntry> = all_entries
            .iter()
            .filter(|e| {
                if let Some(ref want_kind) = norm_kind {
                    let got = e
                        .data
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("progress")
                        .trim()
                        .to_ascii_lowercase();
                    if got != *want_kind {
                        return false;
                    }
                }
                if let Some(want_from) = norm_from {
                    let got = e
                        .data
                        .get("fromTaskId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if got != want_from {
                        return false;
                    }
                }
                true
            })
            .collect();

        let selected: Vec<&ha_types::JournalEntry> = if let Some(exact_seqs) = seqs.filter(|s| !s.is_empty()) {
            filtered
                .into_iter()
                .filter(|e| exact_seqs.contains(&e.seq))
                .collect()
        } else if let Some(cursor) = since {
            filtered
                .into_iter()
                .filter(|e| e.seq > cursor)
                .take(bounded_limit)
                .collect()
        } else {
            let start = filtered.len().saturating_sub(bounded_limit);
            filtered[start..].to_vec()
        };

        let messages: Vec<Value> = selected
            .into_iter()
            .map(|e| {
                json!({
                    "seq": e.seq,
                    "ts": e.ts,
                    "fromTaskId": e.data.get("fromTaskId").cloned().unwrap_or(Value::Null),
                    "fromName": e.data.get("fromName").cloned().unwrap_or_else(|| json!("unknown")),
                    "fromRole": e.data.get("fromRole").cloned().unwrap_or_else(|| json!("member")),
                    "kind": e.data.get("kind").cloned().unwrap_or_else(|| json!("progress")),
                    "text": e.data.get("text").cloned().unwrap_or_else(|| json!("")),
                    "mentions": e.data.get("mentions").cloned().unwrap_or_else(|| json!([])),
                    "screenshots": e.data.get("screenshots").cloned().unwrap_or_else(|| json!([])),
                })
            })
            .collect();

        let mut screenshots = Vec::new();
        for e in &all_entries {
            if let Some(arr) = e.data.get("screenshots").and_then(Value::as_array) {
                for shot in arr {
                    screenshots.push(json!({
                        "seq": e.seq,
                        "ts": e.ts,
                        "fromName": e.data.get("fromName").cloned().unwrap_or_else(|| json!("member")),
                        "path": shot.get("path").cloned().unwrap_or_else(|| json!("")),
                        "caption": shot.get("caption").cloned().unwrap_or_else(|| json!("")),
                    }));
                }
            }
        }

        let mut out = json!({
            "ok": true,
            "rootTaskId": clean_root,
            "headSeq": head_seq,
            "totalMessages": all_entries.len(),
            "messages": messages,
            "screenshots": screenshots,
            "latestNotesByTask": Value::Object(latest_notes_by_task.clone()),
        });

        if include_roster {
            let members = self.collect_swarm_member_tasks(&clean_root);
            let aliases = assign_swarm_member_aliases(&members, &clean_root);
            let st = self.read_scheduler();
            let roster: Vec<Value> = members
                .into_iter()
                .map(|m| {
                    let eff_status = Self::effective_task_status_in_state(&st, &m);
                    let active = st.active.contains(&m.task_id);
                    let state_str = if m.stage == Some(TaskStage::Closed) || m.archived {
                        "closed"
                    } else if active || eff_status == TaskStatus::Queued || eff_status == TaskStatus::Running {
                        "working"
                    } else if matches!(eff_status, TaskStatus::Waiting | TaskStatus::Blocked | TaskStatus::ReadyForReview) {
                        "waiting"
                    } else {
                        "stopped"
                    };
                    let last_post = all_entries.iter().rev().find(|e| {
                        e.data.get("fromTaskId").and_then(Value::as_str) == Some(m.task_id.as_str())
                    });
                    let latest_note = latest_notes_by_task
                        .get(&m.task_id)
                        .cloned()
                        .unwrap_or(Value::Null);
                    let alias_tag = aliases
                        .get(&m.task_id)
                        .map(|a| format!("@{a}"))
                        .unwrap_or_else(|| format!("@{}", m.task_id));
                    json!({
                        "taskId": m.task_id,
                        "alias": alias_tag,
                        "title": m.title,
                        "role": role_tag_for_member(&m, &clean_root),
                        "writeScope": m.write_scope,
                        "agentKey": m.agent_key,
                        "state": state_str,
                        "status": eff_status,
                        "providerId": m.provider_id,
                        "model": m.model_override,
                        "parkedOn": m.waiting_question.clone().or(m.progress_note.clone()),
                        "lastBoardSeq": m.last_board_seq,
                        "wakeOnBoard": m.wake_on_board.clone().unwrap_or_else(|| "mentions".into()),
                        "lastPostSeq": last_post.map(|e| e.seq),
                        "latestNote": latest_note,
                    })
                })
                .collect();
            if let Some(obj) = out.as_object_mut() {
                obj.insert("roster".into(), Value::Array(roster));
            }
        }
        out
    }

    pub fn read_scoped_board_filtered(&self, query: ScopedBoardQuery<'_>) -> Value {
        let canon = canonical_scope_key(query.project_id);
        let is_global = canon == ha_types::DEFAULT_GLOBAL_PROJECT_ID;
        let scope_label = if is_global { "global" } else { "project" };
        let explicit_root = query
            .root_task_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let primary_root = explicit_root
            .clone()
            .or_else(|| self.resolve_project_swarm_root_task_id(&canon));
        let bounded_limit = query.limit.clamp(1, 100);
        let parsed_filter = ScopedBoardFilter::parse_loose(query.board_filter);
        let norm_filter = parsed_filter.as_wire_str();
        let norm_kind = query
            .kind_filter
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let norm_from = query
            .from_task_id_filter
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let scope_path = self.scoped_board_path(&canon);
        let mut all_entries = if scope_path.exists() {
            self.store.replay(&scope_path)
        } else {
            Vec::new()
        };
        if all_entries.is_empty() {
            if let Some(ref rid) = primary_root {
                let legacy_path = self.swarm_board_path(rid);
                if legacy_path.exists() {
                    all_entries = self.store.replay(&legacy_path);
                }
            }
        } else if let Some(ref rid) = explicit_root {
            let has_root_in_scope = all_entries.iter().any(|e| {
                e.data.get("rootTaskId").and_then(Value::as_str) == Some(rid.as_str())
            });
            if !has_root_in_scope {
                let legacy_path = self.swarm_board_path(rid);
                if legacy_path.exists() {
                    let legacy_entries = self.store.replay(&legacy_path);
                    all_entries.extend(legacy_entries);
                    all_entries.sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.seq.cmp(&b.seq)));
                }
            }
        }

        let head_seq = all_entries.last().map(|e| e.seq).unwrap_or(0);
        let mut latest_notes_by_task: serde_json::Map<String, Value> = serde_json::Map::new();
        for e in &all_entries {
            let k = e
                .data
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("progress")
                .trim()
                .to_ascii_lowercase();
            if k != "note" && k != "progress" {
                continue;
            }
            let Some(ftid) = e
                .data
                .get("fromTaskId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            latest_notes_by_task.insert(
                ftid.to_string(),
                json!({
                    "seq": e.seq,
                    "ts": e.ts,
                    "kind": k,
                    "text": e.data.get("text").cloned().unwrap_or_else(|| json!("")),
                    "fromName": e.data.get("fromName").cloned().unwrap_or_else(|| json!("unknown")),
                    "fromRole": e.data.get("fromRole").cloned().unwrap_or_else(|| json!("member")),
                }),
            );
        }

        let viewer_tokens: Vec<String> = query
            .viewer_mentions
            .map(|items| {
                items
                    .iter()
                    .map(|s| s.trim().trim_start_matches('@').to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let stage_filtered = filter_scope_board_messages(&all_entries, parsed_filter, &viewer_tokens);
        let filtered: Vec<&ha_types::JournalEntry> = stage_filtered
            .into_iter()
            .filter(|e| {
                if let Some(ref want_kind) = norm_kind {
                    let got = e
                        .data
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("progress")
                        .trim()
                        .to_ascii_lowercase();
                    if got != *want_kind {
                        return false;
                    }
                }
                if let Some(want_from) = norm_from {
                    let got = e
                        .data
                        .get("fromTaskId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if got != want_from {
                        return false;
                    }
                }
                true
            })
            .collect();

        let selected: Vec<&ha_types::JournalEntry> =
            if let Some(exact_seqs) = query.seqs.filter(|s| !s.is_empty()) {
                filtered
                    .into_iter()
                    .filter(|e| exact_seqs.contains(&e.seq))
                    .collect()
            } else if let Some(cursor) = query.since {
                filtered
                    .into_iter()
                    .filter(|e| e.seq > cursor)
                    .take(bounded_limit)
                    .collect()
            } else {
                let start = filtered.len().saturating_sub(bounded_limit);
                filtered[start..].to_vec()
            };

        let messages: Vec<Value> = selected
            .into_iter()
            .map(|e| {
                json!({
                    "seq": e.seq,
                    "ts": e.ts,
                    "scope": e.data.get("scope").cloned().unwrap_or_else(|| json!(scope_label)),
                    "projectId": e.data.get("projectId").cloned().unwrap_or_else(|| json!(canon)),
                    "rootTaskId": e.data.get("rootTaskId").cloned().unwrap_or(Value::Null),
                    "ticketId": e.data.get("ticketId").cloned().unwrap_or(Value::Null),
                    "fromTaskId": e.data.get("fromTaskId").cloned().unwrap_or(Value::Null),
                    "fromName": e.data.get("fromName").cloned().unwrap_or_else(|| json!("unknown")),
                    "fromRole": e.data.get("fromRole").cloned().unwrap_or_else(|| json!("member")),
                    "kind": e.data.get("kind").cloned().unwrap_or_else(|| json!("progress")),
                    "text": e.data.get("text").cloned().unwrap_or_else(|| json!("")),
                    "mentions": e.data.get("mentions").cloned().unwrap_or_else(|| json!([])),
                    "screenshots": e.data.get("screenshots").cloned().unwrap_or_else(|| json!([])),
                    "issuer": e.data.get("issuer").cloned().unwrap_or(Value::Null),
                    "goal": e.data.get("goal").cloned().unwrap_or(Value::Null),
                    "outcome": e.data.get("outcome").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();

        let mut screenshots = Vec::new();
        for e in &all_entries {
            if let Some(arr) = e.data.get("screenshots").and_then(Value::as_array) {
                for shot in arr {
                    screenshots.push(json!({
                        "seq": e.seq,
                        "ts": e.ts,
                        "fromName": e.data.get("fromName").cloned().unwrap_or_else(|| json!("member")),
                        "path": shot.get("path").cloned().unwrap_or_else(|| json!("")),
                        "caption": shot.get("caption").cloned().unwrap_or_else(|| json!("")),
                    }));
                }
            }
        }

        let ticket_idx = self.load_ticket_ledger_index();
        let active_tickets: Vec<Value> = ticket_idx
            .all
            .iter()
            .filter(|t| {
                if t.status.is_terminal() {
                    return false;
                }
                if is_global {
                    true
                } else {
                    canonical_scope_key(&t.project_id) == canon
                        || t.from_project_id
                            .as_deref()
                            .is_some_and(|fp| canonical_scope_key(fp) == canon)
                }
            })
            .take(50)
            .map(|t| {
                json!({
                    "ticketId": t.ticket_id,
                    "projectId": t.project_id,
                    "fromProjectId": t.from_project_id,
                    "title": t.title,
                    "kind": t.kind,
                    "status": t.status,
                    "assigneeAgentKey": t.assignee_agent_key,
                    "fromAgentKey": t.from_agent_key,
                    "issuer": t.from_agent_key,
                    "linkedTaskId": t.linked_task_id,
                    "fromTaskId": t.from_task_id,
                    "updatedAt": t.updated_at,
                })
            })
            .collect();

        let mut out = json!({
            "ok": true,
            "scope": scope_label,
            "projectId": canon,
            "filter": norm_filter,
            "rootTaskId": primary_root,
            "headSeq": head_seq,
            "totalMessages": all_entries.len(),
            "messages": messages,
            "screenshots": screenshots,
            "tickets": active_tickets,
            "latestNotesByTask": Value::Object(latest_notes_by_task.clone()),
        });

        if query.include_roster {
            let st = self.read_scheduler();
            let mut members: Vec<TaskSnapshot> = st
                .tasks
                .values()
                .filter(|t| {
                    if t.archived {
                        return false;
                    }
                    if is_global {
                        t.stage != Some(TaskStage::Closed)
                            || canonical_scope_key(
                                t.project_id
                                    .as_deref()
                                    .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                            ) == canon
                    } else {
                        canonical_scope_key(
                            t.project_id
                                .as_deref()
                                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                        ) == canon
                    }
                })
                .map(|v| v.as_ref().clone())
                .collect();
            let alias_root = primary_root.as_deref().unwrap_or("");
            members.sort_by(|a, b| {
                let a_live = a.stage != Some(TaskStage::Closed) && !a.status.is_terminal();
                let b_live = b.stage != Some(TaskStage::Closed) && !b.status.is_terminal();
                let a_root = a.task_id == alias_root;
                let b_root = b.task_id == alias_root;
                b_root
                    .cmp(&a_root)
                    .then_with(|| b_live.cmp(&a_live))
                    .then_with(|| b.updated_at.cmp(&a.updated_at))
                    .then_with(|| a.task_id.cmp(&b.task_id))
            });
            members.truncate(64);
            let mut alias_members: Vec<TaskSnapshot> = st
                .tasks
                .values()
                .filter(|t| {
                    if alias_root.is_empty() {
                        canonical_scope_key(
                            t.project_id
                                .as_deref()
                                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                        ) == canon
                    } else {
                        t.task_id == alias_root
                            || self.is_task_under_root(&st.tasks, t, alias_root)
                    }
                })
                .map(|v| v.as_ref().clone())
                .collect();
            alias_members.sort_by(|a, b| {
                let a_root = a.task_id == alias_root;
                let b_root = b.task_id == alias_root;
                b_root
                    .cmp(&a_root)
                    .then_with(|| a.created_at.cmp(&b.created_at))
                    .then_with(|| a.task_id.cmp(&b.task_id))
            });
            let aliases = assign_swarm_member_aliases(&alias_members, alias_root);
            let roster: Vec<Value> = members
                .iter()
                .map(|m| {
                    let eff_status = Self::effective_task_status_in_state(&st, m);
                    let active = st.active.contains(&m.task_id);
                    let state_str = if m.stage == Some(TaskStage::Closed) || m.archived {
                        "closed"
                    } else if active
                        || eff_status == TaskStatus::Queued
                        || eff_status == TaskStatus::Running
                    {
                        "working"
                    } else if matches!(
                        eff_status,
                        TaskStatus::Waiting | TaskStatus::Blocked | TaskStatus::ReadyForReview
                    ) {
                        "waiting"
                    } else if eff_status == TaskStatus::Succeeded {
                        "done"
                    } else {
                        "stopped"
                    };
                    let last_post = all_entries.iter().rev().find(|e| {
                        e.data.get("fromTaskId").and_then(Value::as_str) == Some(m.task_id.as_str())
                    });
                    let latest_note = latest_notes_by_task
                        .get(&m.task_id)
                        .cloned()
                        .unwrap_or(Value::Null);
                    let alias_tag = aliases
                        .get(&m.task_id)
                        .map(|a| format!("@{a}"))
                        .unwrap_or_else(|| format!("@{}", m.task_id));
                    let ticket_rec = m
                        .ticket_id
                        .as_deref()
                        .and_then(|tid| ticket_idx.get(tid));
                    let issuer = ticket_rec
                        .map(|t| t.from_agent_key.clone())
                        .or_else(|| {
                            m.parent_task_id
                                .as_deref()
                                .and_then(|pid| aliases.get(pid).map(|a| format!("@{a}")))
                        })
                        .or_else(|| m.creator_id.clone());
                    let goal = ticket_rec
                        .map(|t| t.title.clone())
                        .unwrap_or_else(|| m.title.clone());
                    json!({
                        "taskId": m.task_id,
                        "alias": alias_tag,
                        "title": m.title,
                        "goal": goal,
                        "role": role_tag_for_member(m, alias_root),
                        "writeScope": m.write_scope,
                        "agentKey": m.agent_key,
                        "ticketId": m.ticket_id,
                        "issuer": issuer,
                        "state": state_str,
                        "status": eff_status,
                        "providerId": m.provider_id,
                        "model": m.model_override,
                        "parkedOn": m.waiting_question.clone().or(m.progress_note.clone()),
                        "lastBoardSeq": m.last_board_seq,
                        "wakeOnBoard": m.wake_on_board.clone().unwrap_or_else(|| "mentions".into()),
                        "lastPostSeq": last_post.map(|e| e.seq),
                        "latestNote": latest_note,
                    })
                })
                .collect();
            if let Some(obj) = out.as_object_mut() {
                obj.insert("roster".into(), Value::Array(roster));
            }
        }
        out
    }

    pub fn read_project_swarm_board_filtered(
        &self,
        project_id: &str,
        root_task_id: Option<&str>,
        since: Option<u64>,
        seqs: Option<&[u64]>,
        limit: usize,
        include_roster: bool,
        kind_filter: Option<&str>,
        from_task_id_filter: Option<&str>,
    ) -> Value {
        self.read_scoped_board_filtered(ScopedBoardQuery {
            project_id,
            root_task_id,
            since,
            seqs,
            limit,
            include_roster,
            kind_filter,
            from_task_id_filter,
            board_filter: None,
            viewer_mentions: None,
        })
    }

    pub fn unseen_matching_board_messages(
        &self,
        root_task_id: &str,
        member: &TaskSnapshot,
        since_seq: u64,
    ) -> Vec<ha_types::JournalEntry> {
        let clean_root = self.resolve_swarm_root_task_id(root_task_id);
        let resolved_project_id = member
            .project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(canonical_scope_key)
            .or_else(|| {
                (!clean_root.is_empty())
                    .then(|| self.get_task(&clean_root).and_then(|t| t.snapshot.project_id))
                    .flatten()
                    .map(|p| canonical_scope_key(&p))
            })
            .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string());
        let members = if !clean_root.is_empty() {
            self.collect_swarm_member_tasks(&clean_root)
        } else {
            Vec::new()
        };
        let aliases = assign_swarm_member_aliases(&members, &clean_root);
        let alias_opt = aliases.get(&member.task_id).map(String::as_str);
        let scope_path = self.scoped_board_path(&resolved_project_id);
        let entries = if scope_path.exists() {
            self.store.replay(&scope_path)
        } else if !clean_root.is_empty() {
            self.store.replay(&self.swarm_board_path(&clean_root))
        } else {
            Vec::new()
        };
        entries
            .into_iter()
            .filter(|e| e.seq > since_seq && entry_matches_member(e, member, &clean_root, alias_opt))
            .collect()
    }

    pub fn format_board_entries_digest(entries: &[ha_types::JournalEntry]) -> String {
        entries
            .iter()
            .map(|e| {
                let title = ["fromName", "fromRole", "kind"].into_iter()
                    .filter_map(|key| e.data.get(key)?.as_str()?.lines().next())
                    .collect::<Vec<_>>().join(" · ").chars()
                    .take(ha_operators::context_op::layers::INBOX_TITLE_CHARS)
                    .collect::<String>();
                format!("{title} · {}", Self::board_notice(e.seq))
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub(crate) fn board_notice(seq: u64) -> String {
        format!("Swarm Board #{seq} · swarm.board(seqs=[{seq}])")
    }

    pub fn switch_task_model(
        self: &Arc<Self>,
        task_id: &str,
        actor: &str,
        provider_id: Option<&str>,
        model_override: Option<&str>,
        reason: Option<&str>,
        resume: bool,
    ) -> Result<Value, KernelError> {
        let existing = self
            .get_task(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        let snap = &existing.snapshot;
        let clean_pid = parse_gate::first_non_empty(&[provider_id.as_deref()]);
        let clean_model = parse_gate::first_non_empty(&[model_override.as_deref()]);

        let is_closed = snap.archived || snap.stage == Some(TaskStage::Closed);
        let eff_status = {
            let st = self.read_scheduler();
            Self::effective_task_status_in_state(&st, snap)
        };
        match evaluate_swarm_model_switch(SwarmModelSwitchFacts {
            status: eff_status,
            is_closed,
            has_target_provider_or_model: clean_pid.is_some() || clean_model.is_some(),
        })
        .map_err(KernelError::Invalid)?
        {
            SwarmModelSwitchAction::Allow => {}
            SwarmModelSwitchAction::Deny { reason: deny } => {
                return Err(KernelError::Invalid(deny.to_string()));
            }
        }

        if let Some(pid) = clean_pid {
            let exists_in_pool = {
                let st = self.read_provider();
                let canon = ha_config::canonical_provider_id(pid);
                st.provider_pool.contains_key(pid) || st.provider_pool.contains_key(canon)
            };
            if !exists_in_pool && self.config.provider_mode != "fake" {
                return Err(KernelError::Invalid(format!(
                    "未在 Provider 池中找到 `{pid}`"
                )));
            }
        }

        let clean_reason = reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("按切换策略调整执行模型");
        let mut data = BTreeMap::new();
        if let Some(pid) = clean_pid {
            data.insert("providerId".into(), Value::String(pid.to_string()));
        }
        if let Some(m) = clean_model {
            data.insert("modelOverride".into(), Value::String(m.to_string()));
        }
        data.insert("reason".into(), Value::String(clean_reason.to_string()));
        data.insert("switchedBy".into(), Value::String(actor.to_string()));
        data.insert(
            "overrideSource".into(),
            Value::String("explicit_task".to_string()),
        );

        self.store
            .append(&self.store.journal_path(task_id), "task.model_switched", data)?;
        let rebuilt = self
            .store
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        self.write_scheduler()
            .tasks
            .insert(task_id.to_string(), Arc::new(rebuilt.clone()));
        self.bump_tasks_version();
        self.bump_provider_routing_epoch();
        self.emit_task_model_switched(
            task_id,
            json!({
                "providerId": rebuilt.provider_id,
                "modelOverride": rebuilt.model_override,
                "reason": clean_reason,
            }),
        );

        let root_id = self.resolve_swarm_root_task_id(task_id);
        if self.swarm_board_path(&root_id).exists() || task_id != root_id {
            if let Err(err) = self.post_swarm_board_message(
                &root_id,
                (Some(task_id), actor, "coordinator"),
                (
                    "note",
                    &format!(
                        "已将 @{} 切换至 provider={} model={}（原因：{}）",
                        task_id,
                        rebuilt.provider_id.as_deref().unwrap_or("default"),
                        rebuilt.model_override.as_deref().unwrap_or("default"),
                        clean_reason
                    ),
                ),
                &[],
            ) {
                eprintln!("[swarm-board] post switch_task_model note {task_id}: {err}");
            }
        }

        let mut resumed = false;
        if resume {
            let msg = format!(
                "[模型热切换通知] 已保留原有对话并切换执行配置（provider={} model={}，原因：{}），请从上次中断处继续完成。",
                rebuilt.provider_id.as_deref().unwrap_or("default"),
                rebuilt.model_override.as_deref().unwrap_or("default"),
                clean_reason
            );
            resumed = self.wake_task_with_correlated_input(
                task_id,
                &msg,
                "swarm_model_switched",
                Some("已切换模型并恢复执行"),
                "swarm_model_switch",
                None,
            )?;
        }

        Ok(json!({
            "ok": true,
            "taskId": task_id,
            "providerId": rebuilt.provider_id,
            "modelOverride": rebuilt.model_override,
            "reason": clean_reason,
            "resumed": resumed,
            "snapshot": rebuilt,
        }))
    }

    pub fn resolve_project_swarm_root_task_id(&self, project_id: &str) -> Option<String> {
        let canon = ha_types::canonical_project_id(project_id);
        let st = self.read_scheduler();
        let mut roots: Vec<&TaskSnapshot> = st
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.parent_task_id.is_none()
                    && !ha_operators::shared_chips::shared_main_session_classifier(t)
                    && ha_types::canonical_project_id(
                        t.project_id
                            .as_deref()
                            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                    ) == canon
            })
            .map(|v| v.as_ref())
            .collect();
        if roots.is_empty() {
            roots = st
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.parent_task_id.is_none()
                        && ha_types::canonical_project_id(
                            t.project_id
                                .as_deref()
                                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                        ) == canon
                })
                .map(|v| v.as_ref())
                .collect();
        }
        roots.sort_by(|a, b| {
            let a_active = a.stage != Some(TaskStage::Closed) && a.status.is_live();
            let b_active = b.stage != Some(TaskStage::Closed) && b.status.is_live();
            b_active
                .cmp(&a_active)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        roots.first().map(|t| t.task_id.clone())
    }

    pub fn post_project_swarm_board_message(
        self: &Arc<Self>,
        project_id: &str,
        root_task_id: Option<&str>,
        text: &str,
        explicit_mentions: &[String],
    ) -> Result<Value, KernelError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(KernelError::Invalid(
                "向 Swarm Board 发送消息时 text 不能为空".into(),
            ));
        }
        let canon = canonical_scope_key(project_id);
        let target_root = parse_gate::first_non_empty(&[root_task_id.as_deref()])
            .map(str::to_string);
        if let Some(ref rid) = target_root {
            if let Some(root_task) = self.get_task(rid) {
                let root_proj = root_task
                    .snapshot
                    .project_id
                    .as_deref()
                    .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
                if canonical_scope_key(root_proj) != canon {
                    return Err(KernelError::Invalid(format!(
                        "Swarm 根任务 `{rid}` 不属于项目 `{project_id}`"
                    )));
                }
            }
        }
        self.post_scoped_board_message(ScopedBoardPostInput {
            project_id: &canon,
            root_task_id: target_root.as_deref(),
            ticket_id: None,
            from_task_id: None,
            from_name: "用户控制台",
            from_role: "human",
            kind: "status",
            text: trimmed,
            explicit_mentions,
            issuer: Some("user"),
            goal: None,
            outcome: None,
            is_cross_project_ticket: false,
            wake_targets: true,
        })
    }
}

#[cfg(test)]
mod scoped_board_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{agent_key_for_project, ConsoleAgentRole, SubagentRole, DEFAULT_CEO_AGENT_KEY};

    fn mk_runtime() -> (tempfile::TempDir, Arc<KernelRuntime>, String, String, String, PathBuf) {
        let base_tmp = PathBuf::from(ha_types::test_tmp_root());
        std::fs::create_dir_all(&base_tmp).expect("create temp root");
        let tmp = tempfile::tempdir_in(&base_tmp).expect("create tempdir");
        let ws_a = tmp.path().join("ws-a");
        let ws_b = tmp.path().join("ws-b");
        std::fs::create_dir_all(&ws_a).expect("ws_a");
        std::fs::create_dir_all(&ws_b).expect("ws_b");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let p_a = rt
            .create_workspace_with_machine("ProjA", ws_a.to_str().unwrap(), None, None)
            .projects[0]
            .id
            .clone();
        let p_b = rt
            .create_workspace_with_machine("ProjB", ws_b.to_str().unwrap(), None, None)
            .projects[0]
            .id
            .clone();
        (tmp, rt, p_a, p_b, ws_a.to_string_lossy().into(), ws_b)
    }

    #[test]
    fn scoped_board_mirrors_cross_project_and_wakes_target_directly() {
        let (_tmp, rt, p_a, p_b, ws_a, ws_b) = mk_runtime();
        let exp_a = agent_key_for_project(&p_a, ConsoleAgentRole::Explicit);
        let exp_b = agent_key_for_project(&p_b, ConsoleAgentRole::Explicit);
        let ceo = DEFAULT_CEO_AGENT_KEY.to_string();

        let root_a = rt
            .create_task(
                TaskCreateInput {
                    title: "Root A".into(),
                    directive: "work a".into(),
                    project_id: Some(p_a.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(exp_a.clone()),
                    agent_key: Some(exp_a.clone()),
                    workspace_cwd: Some(ws_a),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("root_a")
            .snapshot;

        let root_b = rt
            .create_task(
                TaskCreateInput {
                    title: "Root B".into(),
                    directive: "work b".into(),
                    project_id: Some(p_b.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(exp_b.clone()),
                    agent_key: Some(exp_b.clone()),
                    workspace_cwd: Some(ws_b.to_string_lossy().into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("root_b")
            .snapshot;

        let ceo_task = rt
            .create_task(
                TaskCreateInput {
                    title: "CEO Root".into(),
                    directive: "oversee".into(),
                    project_id: Some("global".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(ceo.clone()),
                    agent_key: Some(ceo.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("ceo_task")
            .snapshot;

        let res = rt
            .post_swarm_board_message(
                &root_a.task_id,
                (Some(&root_a.task_id), "Root A", "explicit"),
                ("question", &format!("@{exp_b} @ceo 需要跨项目协调接口变更")),
                &[],
            )
            .expect("post cross-scope");
        assert_eq!(res["scope"], "project");
        assert_eq!(res["globalMirrored"], true);
        let woken: Vec<String> = res["wokenTaskIds"]
            .as_array()
            .expect("woken")
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        assert!(
            woken.contains(&root_b.task_id),
            "target project explicit must be woken directly: {woken:?}"
        );
        assert!(
            woken.contains(&ceo_task.task_id),
            "ceo must be woken directly: {woken:?}"
        );

        assert!(rt.scoped_board_path(&p_a).exists());
        assert!(rt.scoped_board_path("global").exists());

        let g_board = rt.read_scoped_board_filtered(ScopedBoardQuery {
            project_id: "global",
            root_task_id: None,
            since: None,
            seqs: None,
            limit: 20,
            include_roster: true,
            kind_filter: None,
            from_task_id_filter: None,
            board_filter: Some("all"),
            viewer_mentions: None,
        });
        assert_eq!(g_board["scope"], "global");
        assert!(g_board["messages"].as_array().is_some_and(|m| m.len() == 1));
        assert!(g_board["roster"].as_array().is_some_and(|r| !r.is_empty()));
        assert!(g_board["tickets"].is_array());
    }

    #[test]
    fn scoped_board_filters_and_delta_tail_only_include_matching_unseen_entries() {
        let (_tmp, rt, p_a, _p_b, ws_a, _ws_b) = mk_runtime();
        let exp_a = agent_key_for_project(&p_a, ConsoleAgentRole::Explicit);
        let imp_a = agent_key_for_project(&p_a, ConsoleAgentRole::Implicit);

        let root = rt
            .create_task(
                TaskCreateInput {
                    title: "Root".into(),
                    directive: "lead".into(),
                    project_id: Some(p_a.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(exp_a.clone()),
                    agent_key: Some(exp_a.clone()),
                    workspace_cwd: Some(ws_a.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("root")
            .snapshot;

        let worker = rt
            .create_task(
                TaskCreateInput {
                    title: "Worker 1".into(),
                    directive: "work".into(),
                    project_id: Some(p_a.clone()),
                    creator_id: Some(exp_a.clone()),
                    initial_owner: Some(imp_a.clone()),
                    agent_key: Some(imp_a.clone()),
                    parent_task_id: Some(root.task_id.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    ticket_id: Some("tkt-delta-1".into()),
                    workspace_cwd: Some(ws_a),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("worker")
            .snapshot;

        // Irrelevant chatter (no mention, different ticket, non-assign/done).
        rt.post_scoped_board_message(ScopedBoardPostInput {
            project_id: &p_a,
            root_task_id: Some(&root.task_id),
            ticket_id: Some("tkt-other"),
            from_task_id: Some(&root.task_id),
            from_name: "Root",
            from_role: "explicit",
            kind: "note",
            text: "unrelated status chatter",
            explicit_mentions: &[],
            issuer: None,
            goal: None,
            outcome: None,
            is_cross_project_ticket: false,
            wake_targets: false,
        })
        .expect("chatter");
        assert!(
            rt.build_swarm_board_delta_tail(&worker.task_id, &worker)
                .is_none(),
            "irrelevant chatter must not pollute prompt tail"
        );

        // Matching entry (same ticket).
        rt.post_scoped_board_message(ScopedBoardPostInput {
            project_id: &p_a,
            root_task_id: Some(&root.task_id),
            ticket_id: Some("tkt-delta-1"),
            from_task_id: Some(&root.task_id),
            from_name: "Root",
            from_role: "explicit",
            kind: "assign",
            text: "please finish tkt-delta-1",
            explicit_mentions: &[],
            issuer: Some(&exp_a),
            goal: Some("Finish Delta"),
            outcome: None,
            is_cross_project_ticket: false,
            wake_targets: false,
        })
        .expect("assign");

        let (head, delta) = rt
            .build_swarm_board_delta_tail(&worker.task_id, &worker)
            .expect("matching delta");
        assert_eq!(head, 2);
        assert!(delta.contains("please finish tkt-delta-1"));
        assert!(!delta.contains("unrelated status chatter"));

        let assign_done = rt.read_scoped_board_filtered(ScopedBoardQuery {
            project_id: &p_a,
            root_task_id: None,
            since: None,
            seqs: None,
            limit: 20,
            include_roster: true,
            kind_filter: None,
            from_task_id_filter: None,
            board_filter: Some("assign_done"),
            viewer_mentions: None,
        });
        assert_eq!(assign_done["messages"].as_array().unwrap().len(), 1);
        assert_eq!(assign_done["messages"][0]["kind"], "assign");
        let w_row = assign_done["roster"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["taskId"] == worker.task_id)
            .expect("worker in roster");
        assert_eq!(w_row["ticketId"], "tkt-delta-1");
        assert!(w_row["issuer"].is_string());
        assert!(w_row["goal"].is_string());
    }

    #[test]
    fn scoped_board_falls_back_to_legacy_root_board_reads() {
        let (_tmp, rt, p_a, _p_b, ws_a, _ws_b) = mk_runtime();
        let exp_a = agent_key_for_project(&p_a, ConsoleAgentRole::Explicit);
        let root = rt
            .create_task(
                TaskCreateInput {
                    title: "Legacy Root".into(),
                    directive: "legacy".into(),
                    project_id: Some(p_a.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(exp_a.clone()),
                    agent_key: Some(exp_a),
                    workspace_cwd: Some(ws_a),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("root")
            .snapshot;

        let mut data = BTreeMap::new();
        data.insert("rootTaskId".into(), Value::String(root.task_id.clone()));
        data.insert("projectId".into(), Value::String(p_a.clone()));
        data.insert("fromName".into(), Value::String("Legacy".into()));
        data.insert("fromRole".into(), Value::String("leader".into()));
        data.insert("kind".into(), Value::String("note".into()));
        data.insert("text".into(), Value::String("legacy board entry".into()));
        data.insert("mentions".into(), json!([]));
        rt.store
            .append(&rt.swarm_board_path(&root.task_id), "swarm.board_message", data)
            .expect("append legacy");

        let board = rt.read_project_swarm_board_filtered(
            &p_a,
            Some(&root.task_id),
            None,
            None,
            20,
            true,
            None,
            None,
        );
        assert_eq!(board["messages"].as_array().unwrap().len(), 1);
        assert_eq!(board["messages"][0]["text"], "legacy board entry");
    }

    #[test]
    fn unseen_matching_board_messages_reads_scoped_board_with_scope_seq() {
        let (_tmp, rt, p_a, _p_b, ws_a, _ws_b) = mk_runtime();
        let exp_a = agent_key_for_project(&p_a, ConsoleAgentRole::Explicit);
        let imp_a = agent_key_for_project(&p_a, ConsoleAgentRole::Implicit);

        let root = rt
            .create_task(
                TaskCreateInput {
                    title: "Root".into(),
                    directive: "lead".into(),
                    project_id: Some(p_a.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(exp_a.clone()),
                    agent_key: Some(exp_a.clone()),
                    workspace_cwd: Some(ws_a.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("root")
            .snapshot;

        let worker = rt
            .create_task(
                TaskCreateInput {
                    title: "Worker".into(),
                    directive: "work".into(),
                    project_id: Some(p_a.clone()),
                    creator_id: Some(exp_a.clone()),
                    initial_owner: Some(imp_a.clone()),
                    agent_key: Some(imp_a.clone()),
                    parent_task_id: Some(root.task_id.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    workspace_cwd: Some(ws_a),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("worker")
            .snapshot;

        // Post directly on scoped board (not legacy per-root board).
        rt.post_scoped_board_message(ScopedBoardPostInput {
            project_id: &p_a,
            root_task_id: Some(&root.task_id),
            ticket_id: Some("tkt-scope-1"),
            from_task_id: Some(&root.task_id),
            from_name: "Root",
            from_role: "explicit",
            kind: "assign",
            text: &format!("@{} please handle tkt-scope-1", worker.task_id),
            explicit_mentions: &[worker.task_id.clone()],
            issuer: Some(&exp_a),
            goal: Some("Scope Check"),
            outcome: None,
            is_cross_project_ticket: false,
            wake_targets: false,
        })
        .expect("post scoped");

        let unseen = rt.unseen_matching_board_messages(&root.task_id, &worker, 0);
        assert_eq!(unseen.len(), 1);
        assert_eq!(unseen[0].data["ticketId"], "tkt-scope-1");
        assert!(rt.unseen_matching_board_messages(&root.task_id, &worker, unseen[0].seq).is_empty());
    }

    #[test]
    fn short_explicit_and_ceo_mentions_wake_targets_and_advance_cursor() {
        let (_tmp, rt, p_a, _p_b, ws_a, _ws_b) = mk_runtime();
        let exp_a = agent_key_for_project(&p_a, ConsoleAgentRole::Explicit);
        let imp_a = agent_key_for_project(&p_a, ConsoleAgentRole::Implicit);
        let ceo = DEFAULT_CEO_AGENT_KEY.to_string();

        let exp_task = rt
            .create_task(
                TaskCreateInput {
                    title: "Explicit".into(),
                    directive: "explicit".into(),
                    project_id: Some(p_a.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(exp_a.clone()),
                    agent_key: Some(exp_a.clone()),
                    workspace_cwd: Some(ws_a.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("exp_task")
            .snapshot;

        let worker = rt
            .create_task(
                TaskCreateInput {
                    title: "Worker".into(),
                    directive: "work".into(),
                    project_id: Some(p_a.clone()),
                    creator_id: Some(exp_a.clone()),
                    initial_owner: Some(imp_a.clone()),
                    agent_key: Some(imp_a.clone()),
                    parent_task_id: Some(exp_task.task_id.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    workspace_cwd: Some(ws_a),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("worker")
            .snapshot;

        let res_exp = rt
            .post_scoped_board_message(ScopedBoardPostInput {
                project_id: &p_a,
                root_task_id: Some(&exp_task.task_id),
                ticket_id: None,
                from_task_id: Some(&worker.task_id),
                from_name: "Worker",
                from_role: "worker",
                kind: "question",
                text: "@explicit 请确认方案",
                explicit_mentions: &[],
                issuer: None,
                goal: None,
                outcome: None,
                is_cross_project_ticket: false,
                wake_targets: true,
            })
            .expect("post @explicit");
        let woken_exp: Vec<String> = res_exp["wokenTaskIds"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        assert!(
            woken_exp.contains(&exp_task.task_id),
            "short @explicit must wake :explicit task; got {woken_exp:?}"
        );
        let scope_seq = res_exp["scopeSeq"].as_u64().unwrap();
        assert_eq!(
            rt.get_task(&worker.task_id).unwrap().snapshot.last_board_seq,
            Some(scope_seq),
            "sender cursor must advance to scope_seq"
        );
        assert_eq!(
            rt.get_task(&exp_task.task_id).unwrap().snapshot.last_board_seq,
            Some(scope_seq),
            "woken target cursor must advance to scope_seq"
        );

        let ceo_task = rt
            .create_task(
                TaskCreateInput {
                    title: "CEO".into(),
                    directive: "ceo".into(),
                    project_id: Some("global".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(ceo.clone()),
                    agent_key: Some(ceo.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("ceo_task")
            .snapshot;

        let res_ceo = rt
            .post_scoped_board_message(ScopedBoardPostInput {
                project_id: "global",
                root_task_id: None,
                ticket_id: None,
                from_task_id: None,
                from_name: "用户控制台",
                from_role: "human",
                kind: "status",
                text: "@ceo 请审阅全局看板",
                explicit_mentions: &[],
                issuer: Some("user"),
                goal: None,
                outcome: None,
                is_cross_project_ticket: false,
                wake_targets: true,
            })
            .expect("post same-scope @ceo");
        let woken_ceo: Vec<String> = res_ceo["wokenTaskIds"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        assert!(
            woken_ceo.contains(&ceo_task.task_id),
            "same-scope @ceo on Global Board must wake global:ceo; got {woken_ceo:?}"
        );
    }

    #[test]
    fn post_project_swarm_board_message_works_without_root_task() {
        let (_tmp, rt, p_a, _p_b, _ws_a, _ws_b) = mk_runtime();
        let res = rt
            .post_project_swarm_board_message(&p_a, None, "项目尚无根任务时的广播", &[])
            .expect("post without root task");
        assert_eq!(res["ok"], true);
        assert_eq!(res["scope"], "project");
        assert_eq!(res["projectId"], p_a);
        assert!(rt.scoped_board_path(&p_a).exists());
    }
}
