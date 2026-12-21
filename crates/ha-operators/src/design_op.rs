//! Pure deterministic operators for Multi-Model Collaborative Design Mode.
//! Owns participant validation, round-robin baton selection, shared-document + patch prompt assembly,
//! full lightweight group-chat history compaction, structured review parsing, and unanimous approval gating.

use ha_types::{
    DesignParticipant, DesignReviewEntry, DesignSession, DesignVerdict,
    DEFAULT_DESIGN_ROUND_BUDGET, MAX_DESIGN_ROUND_BUDGET_INCREMENT, MIN_DESIGN_PARTICIPANTS,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDesignReview {
    pub verdict: DesignVerdict,
    pub pros: String,
    pub cons: String,
    pub alternative_proposal: String,
}

/// Validates and normalizes participants for a Design session.
/// Enforces at least 3 participants, non-empty providerId & model, and unique IDs.
pub fn validate_and_normalize_participants(
    raw: &[DesignParticipant],
) -> Result<Vec<DesignParticipant>, String> {
    if raw.len() < MIN_DESIGN_PARTICIPANTS {
        return Err(format!(
            "Design 模式至少需要选择 {} 个独立 Agent（当前仅 {} 个）。",
            MIN_DESIGN_PARTICIPANTS,
            raw.len()
        ));
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut seen_ids = std::collections::HashSet::new();
    for (idx, p) in raw.iter().enumerate() {
        let provider_id = p.provider_id.trim().to_string();
        let model = p.model.trim().to_string();
        if provider_id.is_empty() {
            return Err(format!("第 {} 位设计成员缺少 Provider 配置。", idx + 1));
        }
        if model.is_empty() {
            return Err(format!("第 {} 位设计成员缺少模型配置。", idx + 1));
        }
        let mut id = p.id.trim().to_string();
        if id.is_empty() || seen_ids.contains(&id) {
            id = format!("agent-{}", idx + 1);
            while seen_ids.contains(&id) {
                id.push_str("_x");
            }
        }
        seen_ids.insert(id.clone());
        let name = if p.name.trim().is_empty() {
            let letter = char::from_u32('A' as u32 + (idx as u32 % 26)).unwrap_or('A');
            format!("成员 {letter}")
        } else {
            p.name.trim().to_string()
        };
        let effort = p
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        out.push(DesignParticipant {
            id,
            name,
            provider_id,
            model,
            effort,
        });
    }
    Ok(out)
}

/// Clamps requested round budget to a safe positive range.
pub fn normalize_round_budget(raw: Option<u32>) -> u32 {
    raw.unwrap_or(DEFAULT_DESIGN_ROUND_BUDGET)
        .clamp(1, MAX_DESIGN_ROUND_BUDGET_INCREMENT)
}

/// Round-robin baton selection: Round 1 -> index 0 (A), Round 2 -> index 1 (B), Round 3 -> index 2 (C), etc.
pub fn select_round_author_index(round: u32, participant_count: usize) -> usize {
    if participant_count == 0 {
        return 0;
    }
    ((round.saturating_sub(1)) as usize) % participant_count
}

/// Returns true iff every non-author participant reviewed the round without error and approved it.
pub fn is_round_unanimously_approved(
    reviews: &[DesignReviewEntry],
    expected_reviewers: usize,
) -> bool {
    if expected_reviewers == 0 || reviews.len() < expected_reviewers {
        return false;
    }
    reviews
        .iter()
        .all(|r| r.error.is_none() && r.verdict == DesignVerdict::Approve)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    crate::shared_chips::shared_clip_chars_with_suffix(s.trim(), max_chars, "…").0
}

/// Builds the static, KV-cache-friendly prefix shared across all rounds of a Design session.
fn build_shared_static_prefix(session: &DesignSession) -> String {
    let mut out = String::new();
    out.push_str(&format!("# 多模型协同设计群聊：{}\n\n", session.title));
    out.push_str(&format!("## 原始设计目标\n{}\n\n", session.goal.trim()));
    if let Some(cwd) = session.workspace_cwd.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!("## 项目代码库（严格只读）\n`{}`\n\n", cwd));
    }
    if let Some(doc_path) = session.doc_path.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!(
            "## 唯一共享设计文档（所有人共用此文件，按补丁演进）\n`{}`\n\n",
            doc_path
        ));
    }
    if !session.seed_docs.is_empty() {
        out.push_str("## 初始种子参考文档（此前已有推理成果，请优先通过 `read_file` 吸收，不要丢弃已有共识）\n");
        for sd in &session.seed_docs {
            out.push_str(&format!("- `{}`\n", sd));
        }
        out.push('\n');
    }
    let roster: Vec<String> = session
        .participants
        .iter()
        .map(|p| format!("- {} ({}/{})", p.name, p.provider_id, p.model))
        .collect();
    out.push_str(&format!("## 群聊成员\n{}\n\n", roster.join("\n")));
    out.push_str(&format!(
        "## 群聊协作规则与结束条件\n\
         1. 按时间顺序串行接力：每轮由 1 位主笔在唯一共享文档 `design.md` 上起草或打局部补丁，随后其余评审成员按顺序依次发言；后发言的评审员直接看到主笔本轮变更及本轮前面评审员的意见，并在此基础上继续增量讨论。\n\
         2. 独立立场与正反评估：每位成员必须站在自己的独立工程视角评估，既肯定可保留的优点，也指出具体风险与缺口；对前面成员已经提出且你认同的观点只需简短附议，不要从头重复评论，重点补充新视角、新风险或对前人意见的修正。\n\
         3. 讨论结束条件（满足任一即停机）：\n\
            - 全票会签通过：本轮所有评审员全部给出 `VERDICT: APPROVE`，系统自动生成最终设计文档与人类可读会签变更单；\n\
            - 达到最高轮数上限：本会话最高轮数为 {} 轮，达到上限后自动停机交由人类用户裁决（继续追加轮数、换模型或直接定稿）。\n\n",
        session.round_budget
    ));
    out
}

/// Builds the compact, full-history chronological group-chat log (Round 1..current)
/// containing ONLY Checkpoint conclusions, revision summaries, diff stats, structured review points,
/// and human interjections — NEVER stuffing the 30KB full design body into chat history.
pub fn build_compact_group_chat_history(session: &DesignSession, up_to_round: u32) -> String {
    let mut out = String::new();
    let mut has_any = false;

    for r in &session.rounds {
        if r.round >= up_to_round {
            continue;
        }
        has_any = true;
        out.push_str(&format!(
            "### 第 {} 轮 · 主笔：{} ({}) [+{}/-{} 行]\n",
            r.round, r.author_name, r.author_model, r.diff_added, r.diff_removed
        ));
        if let Some(dp) = r.diff_path.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(&format!("- 本轮 Diff 文件：`{}`\n", dp));
        }
        let summary_src = r
            .revision_summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&r.draft_markdown);
        out.push_str(&format!("- 主笔变更摘要：{}\n", truncate_chars(summary_src, 500)));

        for rev in &r.reviews {
            let v_label = match rev.verdict {
                DesignVerdict::Approve => "APPROVE（通过）",
                DesignVerdict::Revise => "REVISE（需修订）",
            };
            out.push_str(&format!(
                "- 评审 {} ({}) — {}：\n",
                rev.reviewer_name, rev.model, v_label
            ));
            if !rev.pros.trim().is_empty() {
                out.push_str(&format!("  - 正面：{}\n", truncate_chars(&rev.pros, 280)));
            }
            if !rev.cons.trim().is_empty() {
                out.push_str(&format!("  - 反面/风险：{}\n", truncate_chars(&rev.cons, 420)));
            }
            if !rev.alternative_proposal.trim().is_empty() {
                out.push_str(&format!(
                    "  - 建议改动：{}\n",
                    truncate_chars(&rev.alternative_proposal, 420)
                ));
            }
        }
        out.push('\n');
    }

    if !session.human_messages.is_empty() {
        has_any = true;
        out.push_str("### 人类用户全程指导（最高优先级）\n");
        for hm in &session.human_messages {
            out.push_str(&format!("- [第 {} 轮] {}\n", hm.round, hm.content.trim()));
        }
        out.push('\n');
    }

    if !has_any {
        String::new()
    } else {
        format!("## 群聊历史决议（全轮次压缩摘要，绝不含整篇方案全文）\n\n{out}")
    }
}

/// Builds the directive prompt for the current round's Author agent (single shared `design.md` + surgical patch workflow).
pub fn build_author_prompts(
    session: &DesignSession,
    round: u32,
    author: &DesignParticipant,
) -> (String, String) {
    let doc_path = session
        .doc_path
        .as_deref()
        .unwrap_or("design.md");
    let is_first_round = round <= 1 && session.rounds.is_empty();

    let system_prompt = format!(
        "你是 HumanAgent 多模型协同设计群聊第 {} 轮的【本轮主笔（持有构建权）】：{}（模型：{}）。\n\
         核心协作铁律：\n\
         1. 全员共用唯一设计文档 `{}`，严禁另建新文档，严禁修改项目源码目录中的任何文件（项目代码严格只读）。\n\
         2. {} \n\
         3. 必须在共享文档末尾维护 `## 修订记录 (Revision Log)`，每次修订追加 3-6 行可读变更条目（写明 v{} 主笔、修改了哪些章节、采纳/回应了哪些评审意见）。\n\
         4. 修改完 `{}` 后，不要在群聊回复里粘贴整篇方案全文！只需在最终回复（及 `turn.end` 摘要）中输出精炼的【本轮修订摘要】（200-500 字，列出改了哪些章节、如何回应上一轮反面意见），以便群聊上下文保持极简窄上下文。",
        round,
        author.name,
        author.model,
        doc_path,
        if is_first_round {
            format!("本轮为第 1 轮：请先按需用 `read_file` 阅读初始种子文档（如有）与项目关键源码，然后用 `write_file` 创建结构清晰、带编号章节（`## 1. 目标与边界`、`## 2. 架构与模块拆分`、`## 3. 状态流与数据契约`、`## 4. 接口与配置`、`## 5. 容错与边界`、`## 6. 实施与验证`、`## 修订记录 (Revision Log)`）的共享设计文档 `{doc_path}`。")
        } else {
            format!("本轮为第 {round} 轮修订：请用 `read_file` 查阅 `{doc_path}` 中受评审影响的章节，并使用 `edit_file` 对 `{doc_path}` 进行精准局部打补丁（严禁无故全文重写，保留已达成共识的章节）。")
        },
        round,
        doc_path
    );

    let mut user_prompt = build_shared_static_prefix(session);
    let history = build_compact_group_chat_history(session, round);
    if !history.is_empty() {
        user_prompt.push_str(&history);
    }

    user_prompt.push_str(&format!(
        "## 本轮任务（第 {} 轮 · 主笔：{}）\n",
        round, author.name
    ));
    if is_first_round {
        user_prompt.push_str(&format!(
            "1. 若上方列出了初始种子文档，请先调用 `read_file` 吸收其中已有成果。\n\
             2. 按需用 `read_file` / `code.search` 核实项目源码。\n\
             3. 调用 `write_file` 将完整初稿写入唯一共享文档 `{}`。\n\
             4. 写完后，在最终回复中只输出精炼的【v1 方案结构与核心设计摘要】（不要重复粘贴全文），然后调用 `turn.end` 收口。",
            doc_path
        ));
    } else {
        user_prompt.push_str(&format!(
            "1. 结合上方群聊历史决议与上一轮反面意见，调用 `read_file` 查看 `{}` 对应章节。\n\
             2. 调用 `edit_file` 对 `{}` 打精准补丁，并在末尾 `## 修订记录 (Revision Log)` 追加 v{} 的可读变更条目。\n\
             3. 改完后，在最终回复中只输出精炼的【v{} 补丁修订摘要】（逐条回应反面意见与取舍，不要粘贴整篇文档），然后调用 `turn.end` 收口。",
            doc_path, doc_path, round, round
        ));
    }

    (system_prompt, user_prompt)
}

/// Builds the directive prompt for a sequential Reviewer agent evaluating the current round's shared doc / diff.
pub fn build_reviewer_prompts(
    session: &DesignSession,
    round: u32,
    author: &DesignParticipant,
    round_summary: &str,
    diff_path: Option<&str>,
    diff_preview: Option<&str>,
    reviewer: &DesignParticipant,
) -> (String, String) {
    let doc_path = session.doc_path.as_deref().unwrap_or("design.md");
    let system_prompt = format!(
        "你是 HumanAgent 多模型协同设计群聊第 {} 轮的【独立评审成员】：{}（模型：{}）。\n\
         你需要审视本轮主笔（{}）对共享文档 `{}` 所做的 v{} 变更，结合项目真实代码（只读权限）给出客观、精炼的正反面意见与具体修改建议。\n\
         规则：\n\
         1. 严禁修改任何文件（包括 `{}` 和项目代码）；如需核对细节请用 `read_file` / `code.search` 只读查看。\n\
         2. 必须站在你自己的独立视角，从正面与反面两个方向客观评估本轮变更。\n\
         3. 增量评审、不要从头重评：第 2 轮起优先审阅本轮 Diff；若本轮已有其他评审员先发言，或上一轮已有评论，直接承接他们的评论继续讨论——认同的点一句带过即可，重点补充新遗漏、不同看法或反驳，给出可直接用于 `edit_file` 打补丁的精确建议。\n\
         4. 你的最终回复（及 `turn.end` 摘要）必须严格包含以下 4 个章节：\n\
         ## 正面意见\n\
         （列出亮点与可保留部分）\n\n\
         ## 反面意见与风险\n\
         （列出具体缺陷、遗漏或冲突；若无阻塞性问题请明确说明）\n\n\
         ## 我的设计建议\n\
         （指出应修改 `design.md` 哪一节及具体改法）\n\n\
         ## 审批结论\n\
         最后一行必须单独输出以下两行之一（不要加粗或反引号）：\n\
         VERDICT: APPROVE\n\
         或\n\
         VERDICT: REVISE\n\
         仅当当前共享文档已清晰、完整、无阻塞性缺陷、可直接定稿交付时，才输出 VERDICT: APPROVE。",
        round, reviewer.name, reviewer.model, author.name, doc_path, round, doc_path
    );

    let mut user_prompt = build_shared_static_prefix(session);
    let history = build_compact_group_chat_history(session, round);
    if !history.is_empty() {
        user_prompt.push_str(&history);
    }

    user_prompt.push_str(&format!(
        "## 本轮待评审变更（第 {} 轮 · v{} · 主笔：{} / {}）\n",
        round, round, author.name, author.model
    ));
    user_prompt.push_str(&format!("- 共享设计文档：`{}`\n", doc_path));
    if let Some(dp) = diff_path.filter(|s| !s.is_empty()) {
        user_prompt.push_str(&format!("- 本轮完整 Diff 文件：`{}`\n", dp));
    }
    if !round_summary.trim().is_empty() {
        user_prompt.push_str(&format!(
            "\n### 主笔本轮修订摘要\n{}\n",
            truncate_chars(round_summary, 1200)
        ));
    }
    if let Some(diff_snip) = diff_preview.filter(|s| !s.trim().is_empty()) {
        user_prompt.push_str(&format!(
            "\n### 本轮 Diff 变更片段（第 2 轮起优先审阅此 Diff，按需用 `read_file` 查看 `{}` 上下文）\n```diff\n{}\n```\n",
            doc_path,
            truncate_chars(diff_snip, 6000)
        ));
    } else {
        user_prompt.push_str(&format!(
            "\n请使用 `read_file` 阅读共享设计文档 `{}` 并结合项目源码进行评审。\n",
            doc_path
        ));
    }
    user_prompt.push_str("\n请按 4 个固定章节输出精炼评审意见，末尾给出明确的 VERDICT 行，并通过 `turn.end` 收口。");

    (system_prompt, user_prompt)
}

/// Builds a human-readable countersignature changelog document upon unanimous approval or manual finalize.
pub fn build_human_readable_changelog(session: &DesignSession) -> String {
    let mut doc = String::new();
    doc.push_str(&format!("# 会签定稿变更单：{}\n\n", session.title));
    doc.push_str(&format!("- Design ID：`{}`\n", session.design_id));
    doc.push_str(&format!("- 所属项目：`{}`\n", session.project_id));
    if let Some(p) = session.doc_path.as_deref() {
        doc.push_str(&format!("- 最终共享设计文档：`{}`\n", p));
    }
    doc.push_str(&format!("- 总讨论轮次：{} 轮\n", session.rounds.len()));
    doc.push_str(&format!("- 定稿时间：{}\n\n", chrono::Utc::now().to_rfc3339()));

    doc.push_str("## 参与会签成员\n\n");
    for p in &session.participants {
        doc.push_str(&format!("- {}（`{}/{}`）\n", p.name, p.provider_id, p.model));
    }
    doc.push('\n');

    doc.push_str("## 逐轮演进与会签记录\n\n");
    for r in &session.rounds {
        let status_label = if r.unanimous_approved {
            "全票通过"
        } else {
            "继续演进"
        };
        doc.push_str(&format!(
            "### 第 {} 轮（v{}）· 主笔：{}（`{}`）· +{} / -{} 行 · {}\n\n",
            r.round, r.round, r.author_name, r.author_model, r.diff_added, r.diff_removed, status_label
        ));
        if let Some(summary) = r.revision_summary.as_deref().filter(|s| !s.trim().is_empty()) {
            doc.push_str(&format!("**本轮修订摘要**\n{}\n\n", summary.trim()));
        }
        if let Some(dp) = r.diff_path.as_deref().filter(|s| !s.is_empty()) {
            doc.push_str(&format!("- 差异补丁文件：`{}`\n", dp));
        }
        if !r.reviews.is_empty() {
            doc.push_str("- 评审结论：\n");
            for rev in &r.reviews {
                let v = match rev.verdict {
                    DesignVerdict::Approve => "通过 (APPROVE)",
                    DesignVerdict::Revise => "需修订 (REVISE)",
                };
                doc.push_str(&format!(
                    "  - {}（`{}`）：{}\n",
                    rev.reviewer_name, rev.model, v
                ));
            }
        }
        doc.push('\n');
    }
    doc
}

/// Accepted section headings, in evaluation order. For each row: a heading is claimed by the
/// first row whose Chinese marker is contained in the heading, or whose ASCII marker appears in
/// the lower-cased heading. This list is the single owner of section routing (audit R7).
const DESIGN_SECTION_ALIASES: &[(&str, &[&str], &[&str])] = &[
    ("pros", &["正面", "优点", "优势"], &["pros", "advantages"]),
    ("cons", &["反面", "风险", "缺点", "劣势"], &["cons", "risks", "disadvantages"]),
    ("proposal", &["设计建议", "我的设计", "替代方案", "替代"], &["proposal", "suggestion", "suggestions"]),
    ("verdict", &["审批", "结论"], &["verdict", "conclusion"]),
];

fn design_section_for_heading(heading: &str) -> Option<&'static str> {
    let lower = heading.to_ascii_lowercase();
    for (section, cjk_markers, ascii_markers) in DESIGN_SECTION_ALIASES {
        if cjk_markers.iter().any(|marker| heading.contains(marker))
            || ascii_markers.iter().any(|marker| lower.contains(marker))
        {
            return Some(section);
        }
    }
    None
}

/// Deterministically parses a reviewer's Markdown output into structured Pros, Cons, Proposal, and Verdict.
/// Fail-safe: if no unambiguous `VERDICT: APPROVE` marker is found, defaults to `DesignVerdict::Revise`.
pub fn parse_design_review_output(raw: &str) -> ParsedDesignReview {
    let mut verdict = DesignVerdict::Revise;
    for line in raw.lines().rev() {
        let cleaned = line
            .trim()
            .trim_matches('*')
            .trim_matches('`')
            .trim()
            .to_ascii_uppercase();
        if cleaned.is_empty() {
            continue;
        }
        if cleaned.contains("VERDICT:") || cleaned.contains("VERDICT：") {
            let after = cleaned
                .split_once("VERDICT:")
                .or_else(|| cleaned.split_once("VERDICT："))
                .map(|(_, rhs)| rhs.trim())
                .unwrap_or("");
            if after.starts_with("APPROVE") {
                verdict = DesignVerdict::Approve;
            } else {
                verdict = DesignVerdict::Revise;
            }
            break;
        }
    }

    let mut pros = String::new();
    let mut cons = String::new();
    let mut proposal = String::new();
    let mut section = "";

    for line in raw.lines() {
        let trimmed = line.trim();
        let heading_probe = trimmed.trim_start_matches('#').trim();
        if trimmed.starts_with('#') {
            // Heading → section is a declarative alias list, not a hand-written `contains` chain:
            // one row per accepted heading, evaluated in order, so a new alias is a data edit
            // (audit R7). Unknown headings keep the current section instead of being re-bucketed.
            if let Some(resolved) = design_section_for_heading(heading_probe) {
                section = resolved;
                continue;
            }
        }
        match section {
            "pros" => {
                pros.push_str(line);
                pros.push('\n');
            }
            "cons" => {
                cons.push_str(line);
                cons.push('\n');
            }
            "proposal" => {
                proposal.push_str(line);
                proposal.push('\n');
            }
            _ => {}
        }
    }

    ParsedDesignReview {
        verdict,
        pros: pros.trim().to_string(),
        cons: cons.trim().to_string(),
        alternative_proposal: proposal.trim().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_participant(id: &str, name: &str, model: &str) -> DesignParticipant {
        DesignParticipant {
            id: id.to_string(),
            name: name.to_string(),
            provider_id: "rcc-responses".to_string(),
            model: model.to_string(),
            effort: None,
        }
    }

    #[test]
    fn validates_minimum_three_participants() {
        let two = vec![
            mk_participant("a", "A", "m1"),
            mk_participant("b", "B", "m2"),
        ];
        assert!(validate_and_normalize_participants(&two).is_err());

        let three = vec![
            mk_participant("a", "A", "m1"),
            mk_participant("b", "B", "m2"),
            mk_participant("c", "C", "m3"),
        ];
        let ok = validate_and_normalize_participants(&three).unwrap();
        assert_eq!(ok.len(), 3);
    }

    #[test]
    fn round_robin_rotates_author_across_all_participants() {
        assert_eq!(select_round_author_index(1, 3), 0);
        assert_eq!(select_round_author_index(2, 3), 1);
        assert_eq!(select_round_author_index(3, 3), 2);
        assert_eq!(select_round_author_index(4, 3), 0);
        assert_eq!(select_round_author_index(5, 4), 0);
        assert_eq!(select_round_author_index(4, 4), 3);
    }

    #[test]
    fn parses_structured_review_and_approve_verdict() {
        let raw = r#"
## 正面意见
模块边界清晰，状态机无环。

## 反面意见与风险
无阻塞性风险。

## 我的设计建议
可以按此直接实施，建议补充单测。

## 审批结论
VERDICT: APPROVE
"#;
        let parsed = parse_design_review_output(raw);
        assert_eq!(parsed.verdict, DesignVerdict::Approve);
        assert!(parsed.pros.contains("模块边界清晰"));
        assert!(parsed.cons.contains("无阻塞性风险"));
        assert!(parsed.alternative_proposal.contains("补充单测"));
    }

    #[test]
    fn defaults_to_revise_when_verdict_missing_or_revise() {
        let missing = "## 正面意见\n还不错\n## 反面意见与风险\n缺少超时处理";
        assert_eq!(
            parse_design_review_output(missing).verdict,
            DesignVerdict::Revise
        );

        let explicit_revise = "## 审批结论\nVERDICT: REVISE";
        assert_eq!(
            parse_design_review_output(explicit_revise).verdict,
            DesignVerdict::Revise
        );
    }

    #[test]
    fn unanimous_approval_requires_all_reviewers_to_approve_without_errors() {
        let mk_rev = |verdict, err: Option<&str>| DesignReviewEntry {
            round: 1,
            reviewer_id: "b".into(),
            reviewer_name: "B".into(),
            provider_id: "p".into(),
            model: "m".into(),
            verdict,
            pros: String::new(),
            cons: String::new(),
            alternative_proposal: String::new(),
            raw_markdown: String::new(),
            error: err.map(ToString::to_string),
            task_id: None,
            created_at: String::new(),
        };

        assert!(is_round_unanimously_approved(
            &[mk_rev(DesignVerdict::Approve, None), mk_rev(DesignVerdict::Approve, None)],
            2
        ));
        assert!(!is_round_unanimously_approved(
            &[mk_rev(DesignVerdict::Approve, None), mk_rev(DesignVerdict::Revise, None)],
            2
        ));
        assert!(!is_round_unanimously_approved(
            &[mk_rev(DesignVerdict::Approve, None)],
            2
        ));
        assert!(!is_round_unanimously_approved(
            &[mk_rev(DesignVerdict::Approve, Some("timeout")), mk_rev(DesignVerdict::Approve, None)],
            2
        ));
    }
}

#[cfg(test)]
mod design_section_alias_tests {
    use super::*;

    // White-box reproduction for audit R7: heading routing must be data-driven and must not
    // re-bucket an unknown heading into a neighbouring section.
    #[test]
    fn design_heading_aliases_route_each_section_and_ignore_unknown_headings() {
        assert_eq!(design_section_for_heading("反面对照"), Some("cons"));
        assert_eq!(design_section_for_heading("Risks"), Some("cons"));
        assert_eq!(design_section_for_heading("替代方案"), Some("proposal"));
        assert_eq!(design_section_for_heading("Conclusion"), Some("verdict"));
        assert_eq!(design_section_for_heading("背景"), None);
        assert_eq!(design_section_for_heading(""), None);
    }

    #[test]
    fn unknown_heading_keeps_the_current_section_stream() {
        let parsed = parse_design_review_output(
            "## 正面\n安全\n## 背景说明\n不是正反面的内容\n## 反面\n有风险\nVERDICT: APPROVE\n",
        );
        // `背景说明` is not an alias: its body must stay inside `pros`, never leak into `cons`.
        assert!(parsed.pros.contains("不是正反面的内容"), "{:?}", parsed.pros);
        assert!(!parsed.cons.contains("不是正反面的内容"), "{:?}", parsed.cons);
        assert!(parsed.cons.contains("有风险"));
    }
}
