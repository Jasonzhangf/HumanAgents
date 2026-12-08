//! Pure deterministic operators for Multi-Model Collaborative Design Mode.
//! Owns round-robin baton selection, participant validation, author/reviewer prompt assembly,
//! structured review parsing (pros, cons, alternative proposal, verdict), and unanimous approval gating.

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
    reviews.iter().all(|r| r.error.is_none() && r.verdict == DesignVerdict::Approve)
}

/// Builds the system + user prompts for the current round's author agent.
pub fn build_author_prompts(
    session: &DesignSession,
    round: u32,
    author: &DesignParticipant,
) -> (String, String) {
    let system_prompt = format!(
        "你是 HumanAgent 多模型协同设计群聊中的【本轮主笔】：{}（模型：{}）。\n\
         你的职责是基于设计目标、项目真实代码库（只读权限）以及之前轮次所有评审意见与人类指导，产出一份结构清晰、可直接落地实施的完整设计方案（版本 v{}）。\n\
         规则：\n\
         1. 如需了解项目现有架构或接口，可使用只读工具查阅代码，严禁修改任何文件。\n\
         2. 方案必须是自包含的完整 Markdown 文档（包含：架构与模块边界、核心数据/状态流、关键接口与配置、边界与容错、实施与验证步骤）。\n\
         3. 若这不是第 1 轮，必须逐条回应上一轮评审中的反面意见与替代建议，明确采纳了什么、为何取舍。\n\
         4. 直接输出完整的 Markdown 设计方案正文，不要输出多余寒暄。",
        author.name, author.model, round
    );

    let mut user_prompt = String::new();
    user_prompt.push_str(&format!("# 设计主题：{}\n\n", session.title));
    user_prompt.push_str(&format!("## 原始设计目标\n{}\n\n", session.goal));
    if let Some(cwd) = session.workspace_cwd.as_deref().filter(|s| !s.trim().is_empty()) {
        user_prompt.push_str(&format!("## 项目工作区（只读）\n{}\n\n", cwd));
    }

    let roster: Vec<String> = session
        .participants
        .iter()
        .map(|p| format!("- {} ({}/{})", p.name, p.provider_id, p.model))
        .collect();
    user_prompt.push_str(&format!("## 参与设计成员\n{}\n\n", roster.join("\n")));

    if !session.rounds.is_empty() {
        // Include the latest completed draft and its full reviews, plus brief history of earlier rounds.
        if let Some(last_round) = session.rounds.last() {
            user_prompt.push_str(&format!(
                "## 上一轮设计方案（v{} · 主笔：{}）\n{}\n\n",
                last_round.round, last_round.author_name, last_round.draft_markdown
            ));
            if !last_round.reviews.is_empty() {
                user_prompt.push_str("## 上一轮各成员评审意见（请逐条吸收并改进）\n");
                for rev in &last_round.reviews {
                    let verdict_label = match rev.verdict {
                        DesignVerdict::Approve => "APPROVE（通过）",
                        DesignVerdict::Revise => "REVISE（需修订）",
                    };
                    user_prompt.push_str(&format!(
                        "### 评审员：{} ({}) — 结论：{}\n",
                        rev.reviewer_name, rev.model, verdict_label
                    ));
                    if !rev.pros.trim().is_empty() {
                        user_prompt.push_str(&format!("- 正面意见：{}\n", rev.pros.trim()));
                    }
                    if !rev.cons.trim().is_empty() {
                        user_prompt.push_str(&format!("- 反面意见与风险：{}\n", rev.cons.trim()));
                    }
                    if !rev.alternative_proposal.trim().is_empty() {
                        user_prompt.push_str(&format!(
                            "- 替代/改进设计建议：{}\n",
                            rev.alternative_proposal.trim()
                        ));
                    }
                    user_prompt.push('\n');
                }
            }
        }
    }

    if !session.human_messages.is_empty() {
        user_prompt.push_str("## 人类用户最新补充与指导（高优先级）\n");
        for msg in &session.human_messages {
            user_prompt.push_str(&format!("- [第 {} 轮期间] {}\n", msg.round, msg.content.trim()));
        }
        user_prompt.push('\n');
    }

    user_prompt.push_str(&format!(
        "现在请你作为第 {} 轮主笔（{}），生成完整、收敛、高质量的设计方案 v{}：",
        round, author.name, round
    ));

    (system_prompt, user_prompt)
}

/// Builds the system + user prompts for a parallel reviewer agent evaluating the current round's draft.
pub fn build_reviewer_prompts(
    session: &DesignSession,
    round: u32,
    author: &DesignParticipant,
    draft_markdown: &str,
    reviewer: &DesignParticipant,
) -> (String, String) {
    let system_prompt = format!(
        "你是 HumanAgent 多模型协同设计群聊中的【独立评审成员】：{}（模型：{}）。\n\
         你需要严格审视本轮主笔（{}）提交的设计方案 v{}，结合项目真实代码（只读权限）从正面和反面给出客观、具体的意见，并给出你自己的设计建议。\n\
         你的回复必须严格包含以下 4 个部分（标题保持一致以便结构化解析）：\n\
         ## 正面意见\n\
         （列出该方案的合理之处、亮点与可保留设计）\n\n\
         ## 反面意见与风险\n\
         （列出架构缺陷、边界遗漏、过度设计、落地风险或与代码现状冲突之处；若无阻塞性问题请明确说明）\n\n\
         ## 我的设计建议\n\
         （给出你认为更优的具体设计或修订方案）\n\n\
         ## 审批结论\n\
         最后一行必须单独输出以下两行之一（不要加粗或反引号）：\n\
         VERDICT: APPROVE\n\
         或\n\
         VERDICT: REVISE\n\
         仅当方案已清晰、完整、无阻塞性缺陷、可以直接作为最终交付方案实施时，才输出 VERDICT: APPROVE。",
        reviewer.name, reviewer.model, author.name, round
    );

    let mut user_prompt = String::new();
    user_prompt.push_str(&format!("# 设计主题：{}\n\n", session.title));
    user_prompt.push_str(&format!("## 原始设计目标\n{}\n\n", session.goal));
    if let Some(cwd) = session.workspace_cwd.as_deref().filter(|s| !s.trim().is_empty()) {
        user_prompt.push_str(&format!("## 项目工作区（只读）\n{}\n\n", cwd));
    }
    if !session.human_messages.is_empty() {
        user_prompt.push_str("## 人类用户补充与约束\n");
        for msg in &session.human_messages {
            user_prompt.push_str(&format!("- [第 {} 轮期间] {}\n", msg.round, msg.content.trim()));
        }
        user_prompt.push('\n');
    }
    user_prompt.push_str(&format!(
        "## 待评审设计方案（第 {} 轮 · v{} · 主笔：{} / {}）\n{}\n\n",
        round, round, author.name, author.model, draft_markdown
    ));
    user_prompt.push_str("请严格按要求的 4 个章节给出评审意见，并在末尾给出明确的 VERDICT 行。");

    (system_prompt, user_prompt)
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
            let lower = heading_probe.to_ascii_lowercase();
            if heading_probe.contains("正面") || lower.contains("pros") {
                section = "pros";
                continue;
            } else if heading_probe.contains("反面")
                || heading_probe.contains("风险")
                || lower.contains("cons")
            {
                section = "cons";
                continue;
            } else if heading_probe.contains("设计建议")
                || heading_probe.contains("我的设计")
                || heading_probe.contains("替代")
                || lower.contains("proposal")
                || lower.contains("suggestion")
            {
                section = "proposal";
                continue;
            } else if heading_probe.contains("审批")
                || heading_probe.contains("结论")
                || lower.contains("verdict")
            {
                section = "verdict";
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

    let pros = pros.trim().to_string();
    let cons = cons.trim().to_string();
    let alternative_proposal = proposal.trim().to_string();

    ParsedDesignReview {
        verdict,
        pros,
        cons,
        alternative_proposal,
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
