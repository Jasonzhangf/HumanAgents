use crate::KernelRuntime;
use ha_types::{BugKind, BugRecord, BugStatus, KernelError, DEFAULT_GLOBAL_PROJECT_ID};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

impl KernelRuntime {
    pub(crate) fn bugs_journal_path(&self) -> PathBuf {
        self.config.data_root.join("bugs.jsonl")
    }

    fn project_bug_slug(&self, project_id: &str) -> String {
        if project_id.trim().is_empty() || ha_types::is_global_project(project_id) {
            return "global".to_string();
        }
        let cleaned: String = project_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .take(18)
            .collect();
        if cleaned.is_empty() {
            "proj".to_string()
        } else {
            cleaned
        }
    }

    fn next_bug_id(&self, project_id: &str, kind: &BugKind) -> String {
        let prefix_kind = match kind {
            BugKind::Bug => "BUG",
            BugKind::Feature => "FEAT",
        };
        let slug = self.project_bug_slug(project_id);
        let prefix = format!("{prefix_kind}-{slug}-");
        let existing = self.list_bugs(None, None, true);
        let mut max_seq: usize = 0;
        for b in existing {
            if let Some(rest) = b.bug_id.strip_prefix(&prefix) {
                if let Ok(n) = rest.parse::<usize>() {
                    if n > max_seq {
                        max_seq = n;
                    }
                }
            }
        }
        format!("{prefix}{:04}", max_seq + 1)
    }

    pub fn list_bugs(
        &self,
        project_id: Option<&str>,
        kind: Option<BugKind>,
        include_closed: bool,
    ) -> Vec<BugRecord> {
        let entries = self.store.replay(&self.bugs_journal_path());
        let mut by_id: HashMap<String, BugRecord> = HashMap::new();
        for e in entries {
            let d = &e.data;
            let str_f = |k: &str| d.get(k).and_then(|v| v.as_str()).map(ToString::to_string);
            match e.kind.as_str() {
                "bug.created" => {
                    let obj = Value::Object(d.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
                    if let Ok(rec) = serde_json::from_value::<BugRecord>(obj) {
                        by_id.insert(rec.bug_id.clone(), rec);
                    }
                }
                "bug.reopened" => {
                    if let Some(bid) = str_f("bugId") {
                        if let Some(rec) = by_id.get_mut(&bid) {
                            rec.status = BugStatus::Reopened;
                            rec.reopen_count = rec.reopen_count.saturating_add(1);
                            if let Some(reason) = str_f("reason").filter(|s| !s.trim().is_empty()) {
                                rec.evidence.push(format!("[Reopen #{}] {}", rec.reopen_count, reason.trim()));
                            }
                            if let Some(ev) = str_f("evidence").filter(|s| !s.trim().is_empty()) {
                                rec.evidence.push(ev.trim().to_string());
                            }
                            rec.updated_at = e.ts;
                        }
                    }
                }
                "bug.updated" => {
                    if let Some(bid) = str_f("bugId") {
                        if let Some(rec) = by_id.get_mut(&bid) {
                            if let Some(st) = d
                                .get("status")
                                .and_then(|v| serde_json::from_value::<BugStatus>(v.clone()).ok())
                            {
                                rec.status = st;
                            }
                            if let Some(res) = str_f("resolution").filter(|s| !s.trim().is_empty()) {
                                rec.resolution = Some(res.trim().to_string());
                            }
                            if let Some(note) = str_f("note").filter(|s| !s.trim().is_empty()) {
                                rec.evidence.push(note.trim().to_string());
                            }
                            if let Some(ev) = str_f("evidence").filter(|s| !s.trim().is_empty()) {
                                rec.evidence.push(ev.trim().to_string());
                            }
                            if let Some(tid) = str_f("linkedTicketId").filter(|s| !s.trim().is_empty()) {
                                if !rec.linked_ticket_ids.iter().any(|x| x == tid.trim()) {
                                    rec.linked_ticket_ids.push(tid.trim().to_string());
                                }
                            }
                            rec.updated_at = e.ts;
                        }
                    }
                }
                _ => {}
            }
        }
        let mut out: Vec<BugRecord> = by_id
            .into_values()
            .filter(|b| project_id.map(|p| b.project_id == p).unwrap_or(true))
            .filter(|b| kind.as_ref().map(|k| &b.kind == k).unwrap_or(true))
            .filter(|b| include_closed || !b.status.is_closed_like())
            .collect();
        out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        out
    }

    pub fn get_bug(&self, bug_id: &str) -> Option<BugRecord> {
        let needle = bug_id.trim();
        if needle.is_empty() {
            return None;
        }
        self.list_bugs(None, None, true)
            .into_iter()
            .find(|b| b.bug_id.eq_ignore_ascii_case(needle))
    }

    pub fn search_bugs(
        &self,
        project_id: Option<&str>,
        query: &str,
        kind: Option<BugKind>,
        include_closed: bool,
    ) -> Vec<BugRecord> {
        let all = self.list_bugs(project_id, kind, include_closed);
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return all;
        }
        let tokens: Vec<&str> = q
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '/' | ':' | '|' | '，' | '。' | '、'))
            .filter(|s| s.chars().count() >= 2)
            .collect();

        let mut scored: Vec<(usize, BugRecord)> = Vec::new();
        for b in all {
            let haystack = format!(
                "{} {} {} {} {}",
                b.bug_id.to_lowercase(),
                b.title.to_lowercase(),
                b.description.to_lowercase(),
                b.tags.join(" ").to_lowercase(),
                b.evidence.join(" ").to_lowercase(),
            );
            let mut score = 0usize;
            if b.bug_id.to_lowercase() == q {
                score += 100;
            } else if b.title.to_lowercase().contains(&q) {
                score += 40;
            } else if haystack.contains(&q) {
                score += 20;
            }
            for tok in &tokens {
                if b.title.to_lowercase().contains(tok) {
                    score += 8;
                } else if haystack.contains(tok) {
                    score += 3;
                }
            }
            if score > 0 {
                scored.push((score, b));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.updated_at.cmp(&a.1.updated_at)));
        scored.into_iter().map(|(_, b)| b).collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_bug(
        &self,
        project_id: Option<&str>,
        kind: BugKind,
        title: &str,
        description: &str,
        severity: Option<&str>,
        source: Option<&str>,
        tags: Vec<String>,
        evidence: Vec<String>,
        created_by: &str,
    ) -> Result<BugRecord, KernelError> {
        let title_trimmed = title.trim();
        let desc_trimmed = description.trim();
        if title_trimmed.is_empty() {
            return Err(KernelError::Invalid("title is required for bug.create".into()));
        }
        let pid = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
            .to_string();
        if !ha_types::is_global_project(&pid) && !self.project_exists(&pid) {
            return Err(KernelError::Invalid(format!(
                "目标项目不存在：{pid}，无法创建 Bug/Feature"
            )));
        }
        let norm_title = title_trimmed.to_lowercase();
        if let Some(dup) = self
            .list_bugs(Some(&pid), None, false)
            .into_iter()
            .find(|b| b.title.trim().to_lowercase() == norm_title)
        {
            return Err(KernelError::Invalid(format!(
                "防重复建单：项目「{pid}」已存在相同标题的活跃记录（{}：「{}」）。请使用 bug.update 补充证据并复用该 ID。",
                dup.bug_id, dup.title
            )));
        }
        let bug_id = self.next_bug_id(&pid, &kind);
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let rec = BugRecord {
            bug_id: bug_id.clone(),
            project_id: pid,
            kind,
            title: title_trimmed.to_string(),
            description: if desc_trimmed.is_empty() {
                title_trimmed.to_string()
            } else {
                desc_trimmed.to_string()
            },
            status: BugStatus::Open,
            severity: severity
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_ascii_lowercase()),
            source: source
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("agent")
                .to_string(),
            reopen_count: 0,
            tags: tags
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            evidence: evidence
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            linked_ticket_ids: Vec::new(),
            resolution: None,
            created_by: created_by.to_string(),
            created_at: now.clone(),
            updated_at: now,
        };
        let obj = serde_json::to_value(&rec)?;
        let data: BTreeMap<String, Value> = obj
            .as_object()
            .cloned()
            .map(|m| m.into_iter().collect())
            .unwrap_or_default();
        self.store
            .append(&self.bugs_journal_path(), "bug.created", data)?;
        self.broadcast_update("bug.created", json!({ "bug": rec }));
        Ok(rec)
    }

    pub fn reopen_bug(
        &self,
        bug_id: &str,
        reason: &str,
        evidence: Option<&str>,
        source: Option<&str>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        let Some(existing) = self.get_bug(bug_id) else {
            return Err(KernelError::Invalid(format!("bug not found: {bug_id}")));
        };
        let mut data = BTreeMap::new();
        data.insert("bugId".into(), Value::String(existing.bug_id.clone()));
        data.insert("reason".into(), Value::String(reason.trim().to_string()));
        if let Some(ev) = evidence.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("evidence".into(), Value::String(ev.to_string()));
        }
        if let Some(src) = source.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("source".into(), Value::String(src.to_string()));
        }
        data.insert("updatedBy".into(), Value::String(updated_by.to_string()));
        self.store
            .append(&self.bugs_journal_path(), "bug.reopened", data)?;
        let updated = self.get_bug(&existing.bug_id).unwrap_or(existing);
        self.broadcast_update("bug.reopened", json!({ "bug": updated }));
        Ok(updated)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_bug(
        &self,
        bug_id: &str,
        status: Option<BugStatus>,
        note: Option<&str>,
        evidence: Option<&str>,
        resolution: Option<&str>,
        linked_ticket_id: Option<&str>,
        updated_by: &str,
    ) -> Result<BugRecord, KernelError> {
        let Some(existing) = self.get_bug(bug_id) else {
            return Err(KernelError::Invalid(format!("bug not found: {bug_id}")));
        };
        let mut data = BTreeMap::new();
        data.insert("bugId".into(), Value::String(existing.bug_id.clone()));
        if let Some(st) = status {
            data.insert("status".into(), json!(st));
        }
        if let Some(n) = note.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("note".into(), Value::String(n.to_string()));
        }
        if let Some(ev) = evidence.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("evidence".into(), Value::String(ev.to_string()));
        }
        if let Some(res) = resolution.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("resolution".into(), Value::String(res.to_string()));
        }
        if let Some(tid) = linked_ticket_id.map(str::trim).filter(|s| !s.is_empty()) {
            data.insert("linkedTicketId".into(), Value::String(tid.to_string()));
        }
        data.insert("updatedBy".into(), Value::String(updated_by.to_string()));
        self.store
            .append(&self.bugs_journal_path(), "bug.updated", data)?;
        let updated = self.get_bug(&existing.bug_id).unwrap_or(existing);
        self.broadcast_update("bug.updated", json!({ "bug": updated }));
        Ok(updated)
    }

    /// Build a compact structured truth block from `bug_ids` to inject into a dispatched Ticket
    /// so agents pass `bugIds` instead of duplicating verbose problem prose.
    pub fn format_bugs_context_for_ticket(&self, bug_ids: &[String]) -> String {
        let mut sections = Vec::new();
        for bid in bug_ids {
            if let Some(b) = self.get_bug(bid) {
                let kind_label = match b.kind {
                    BugKind::Bug => "Bug",
                    BugKind::Feature => "Feature",
                };
                let mut lines = vec![format!(
                    "- [{} | {} | {:?}{}] {}",
                    b.bug_id,
                    kind_label,
                    b.status,
                    if b.reopen_count > 0 {
                        format!(" | 重开 {} 次", b.reopen_count)
                    } else {
                        String::new()
                    },
                    b.title
                )];
                if !b.description.trim().is_empty() && b.description.trim() != b.title.trim() {
                    lines.push(format!("  描述：{}", b.description.trim()));
                }
                if let Some(res) = b.resolution.as_deref().filter(|s| !s.trim().is_empty()) {
                    lines.push(format!("  上次结案记录：{}", res.trim()));
                }
                if !b.evidence.is_empty() {
                    let tail: Vec<String> = b.evidence.iter().rev().take(3).rev().cloned().collect();
                    lines.push(format!("  最近证据/记录：{}", tail.join(" ; ")));
                }
                sections.push(lines.join("\n"));
            }
        }
        if sections.is_empty() {
            String::new()
        } else {
            format!("\n\n[关联 Bug/Feature 真源]\n{}", sections.join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn bug_lifecycle_search_reopen_and_ticket_injection() {
        let dir = std::env::temp_dir().join(format!("ha-bugs-{}", uuid::Uuid::new_v4().simple()));
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        // 1) Create bug and feature separately
        let bug = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Bug,
                "SSE 断线后未自动重连",
                "前端长连接断开后 UI 停留在旧状态",
                Some("p1"),
                Some("reviewer"),
                vec!["sse".into(), "ui".into()],
                vec!["docs/ui/api/client.js:42".into()],
                "reviewer",
            )
            .unwrap();
        assert!(bug.bug_id.starts_with("BUG-"));
        assert_eq!(bug.kind, BugKind::Bug);
        assert_eq!(bug.status, BugStatus::Open);

        let feat = rt
            .create_bug(
                Some(&proj_id),
                BugKind::Feature,
                "支持独立记忆审计按钮",
                "在记忆审批卡片上增加独立审计按钮",
                None,
                Some("user"),
                vec!["memory".into()],
                vec![],
                "user",
            )
            .unwrap();
        assert!(feat.bug_id.starts_with("FEAT-"));
        assert_eq!(feat.kind, BugKind::Feature);

        // 2) Resolve, then search with include_closed=true and reopen
        let resolved = rt
            .update_bug(
                &bug.bug_id,
                Some(BugStatus::Resolved),
                None,
                None,
                Some("已加指数退避重连"),
                None,
                "explicit",
            )
            .unwrap();
        assert_eq!(resolved.status, BugStatus::Resolved);

        let hits = rt.search_bugs(Some(&proj_id), "SSE 重连", Some(BugKind::Bug), true);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].bug_id, bug.bug_id);

        let reopened = rt
            .reopen_bug(
                &bug.bug_id,
                "弱网切换后仍偶发停滞",
                Some("patrol log #9"),
                Some("patrol"),
                "patrol",
            )
            .unwrap();
        assert_eq!(reopened.status, BugStatus::Reopened);
        assert_eq!(reopened.reopen_count, 1);

        // 3) Create Ticket referencing bug_id -> links ticket, transitions bug to in_progress, injects bug context
        let tkt = rt
            .create_structured_ticket_with_bugs(
                &proj_id,
                "bug",
                "修复 SSE 重连回归",
                "按关联 Bug 修复并补回归测试",
                None,
                ha_types::DEFAULT_CEO_AGENT_KEY,
                None,
                &[bug.bug_id.clone()],
            )
            .unwrap();
        assert_eq!(tkt.bug_ids, vec![bug.bug_id.clone()]);
        let after_tkt = rt.get_bug(&bug.bug_id).unwrap();
        assert_eq!(after_tkt.status, BugStatus::InProgress);
        assert!(after_tkt.linked_ticket_ids.contains(&tkt.ticket_id));

        let linked_task_id = tkt.linked_task_id.expect("ticket should create triage task");
        let task = rt.get_task(&linked_task_id).unwrap();
        assert!(task.snapshot.directive.contains(&bug.bug_id));
        assert!(task.snapshot.directive.contains("重开 1 次"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
