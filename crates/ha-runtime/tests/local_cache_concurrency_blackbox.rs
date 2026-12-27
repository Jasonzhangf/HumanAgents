//! Blackbox tests for local-model KV-cache & concurrency optimizations (`BUG-HA-LOCAL-CACHE-01`):
//! 1. Worktree-relative `## Workspace Skills` paths keep concurrent sibling worker prompts identical
//!    while preserving real filesystem paths in `SkillSummaryItem.path` for `$skill` auto-loading.
//! 2. `tool_fold` enforces the `60_000` default minimum context watermark.
//! 3. `set_provider_max_inflight` persists `maxInFlight` in `config.toml`, survives unrelated
//!    `upsert_provider_pool_entry` writes, and projects cleanly via `get_provider_pool_config`.

use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_operators::context_op::{
    assemble_static_system_prompt_from_scan, normalize_workspace_skill_prompt_paths,
    scan_workspace_instructions_from_disk_with_options,
};
use ha_runtime::{
    fold_old_tool_outputs_aligned_with_tunables, KernelRuntime, ToolFoldCacheAnchorState,
};
use ha_types::{ContextTunables, MessageRole, ModelMessage, ToolCall};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent/tests").join(format!(
            "{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_temp_runtime(dir: &std::path::Path) -> Arc<KernelRuntime> {
    let ws = dir.join("workspace");
    std::fs::create_dir_all(&ws).expect("create ws");
    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.to_path_buf()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    cfg.agent_cwd = ws;
    KernelRuntime::new(cfg, false)
}

#[test]
fn sibling_worktree_workers_share_identical_workspace_skills_prompt_and_keep_disk_paths() {
    let tmp = TempDirGuard::new("ws-skills-rel");
    let wt1 = tmp.0.join("wt-alpha");
    let wt2 = tmp.0.join("wt-beta");
    for wt in [&wt1, &wt2] {
        let skill_dir = wt.join(".agents/skills/demo-skill");
        std::fs::create_dir_all(&skill_dir).expect("create skill dir");
        std::fs::write(
            wt.join("AGENTS.md"),
            "# Project Rules\nKeep workspace skills deterministic.\n",
        )
        .expect("write AGENTS.md");
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: demo-skill\ndescription: Demo skill description\n---\nBody content.\n",
        )
        .expect("write SKILL.md");
    }

    let wt1_str = wt1.to_string_lossy().to_string();
    let wt2_str = wt2.to_string_lossy().to_string();
    let scan1 = scan_workspace_instructions_from_disk_with_options(None, &[], Some(&wt1_str));
    let scan2 = scan_workspace_instructions_from_disk_with_options(None, &[], Some(&wt2_str));

    // Disk path on SkillSummaryItem stays absolute so `$skill` auto-loading still reads the file.
    let s1 = scan1.all_skills.iter().find(|s| s.name == "demo-skill").expect("skill 1");
    let s2 = scan2.all_skills.iter().find(|s| s.name == "demo-skill").expect("skill 2");
    assert!(s1.path.starts_with(&wt1_str), "expected absolute path, got {}", s1.path);
    assert!(s2.path.starts_with(&wt2_str), "expected absolute path, got {}", s2.path);
    assert!(std::fs::read_to_string(&s1.path).unwrap().contains("Body content."));

    let raw1 = assemble_static_system_prompt_from_scan("worker", "Role body", &scan1, None)
        .expect("assemble 1");
    let raw2 = assemble_static_system_prompt_from_scan("worker", "Role body", &scan2, None)
        .expect("assemble 2");
    assert_ne!(raw1, raw2, "unnormalized worktree paths diverge");

    let norm1 = normalize_workspace_skill_prompt_paths(&raw1, Some(&wt1_str));
    let norm2 = normalize_workspace_skill_prompt_paths(&raw2, Some(&wt2_str));
    assert_eq!(norm1, norm2, "normalized sibling prompts must be byte-identical");
    assert!(
        norm1.contains("`.agents/skills/demo-skill/SKILL.md`"),
        "expected relative skill path in:\n{norm1}"
    );
}

#[test]
fn tool_fold_skips_below_60k_and_folds_at_62k_with_default_tunables() {
    let tmp = TempDirGuard::new("tool-fold-60k");
    let spill_dir = tmp.0.join(".ha-tmp").join("spills");
    let ctx = ContextTunables::default();
    assert_eq!(ctx.tool_fold_min_context_tokens, 60_000);

    let mut msgs = vec![
        ModelMessage {
            role: MessageRole::System,
            content: "sys".into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        },
        ModelMessage {
            role: MessageRole::User,
            content: "dir".into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
            images: Vec::new(),
        },
    ];
    let mut state = ToolFoldCacheAnchorState::default();
    for i in 0..10usize {
        let cid = format!("c-{i}");
        msgs.push(ModelMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            tool_call_id: None,
            tool_calls: vec![ToolCall {
                call_id: cid.clone(),
                name: "exec.op".into(),
                arguments: BTreeMap::new(),
            }],
            images: Vec::new(),
        });
        msgs.push(ModelMessage {
            role: MessageRole::Tool,
            content: "X".repeat(5_000),
            tool_call_id: Some(cid),
            tool_calls: Vec::new(),
            images: Vec::new(),
        });
        state.record_server_usage(msgs.len(), 20_000 + i * 3_800);
    }
    // Latest server anchor = 54,200 < 60,000 -> must NOT fold.
    for i in 0..4usize {
        let cid = format!("r-{i}");
        msgs.push(ModelMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            tool_call_id: None,
            tool_calls: vec![ToolCall {
                call_id: cid.clone(),
                name: "exec.op".into(),
                arguments: BTreeMap::new(),
            }],
            images: Vec::new(),
        });
        msgs.push(ModelMessage {
            role: MessageRole::Tool,
            content: "R".repeat(500),
            tool_call_id: Some(cid),
            tool_calls: Vec::new(),
            images: Vec::new(),
        });
    }
    let before = msgs.clone();
    let skip_report = fold_old_tool_outputs_aligned_with_tunables(
        "task-60k",
        &spill_dir,
        2,
        &mut msgs,
        &ctx,
        &mut state,
    );
    assert_eq!(skip_report.folded_count, 0);
    assert_eq!(msgs, before);

    // Advance latest server anchor to 62,000 >= 60,000 -> must fold cleanly.
    state.record_server_usage(msgs.len(), 62_000);
    let fold_report = fold_old_tool_outputs_aligned_with_tunables(
        "task-60k",
        &spill_dir,
        2,
        &mut msgs,
        &ctx,
        &mut state,
    );
    assert!(
        fold_report.folded_count > 0,
        "expected folding once context reaches 62,000 tokens"
    );
}

#[tokio::test]
async fn provider_max_inflight_persists_and_survives_entry_upsert() {
    let tmp = TempDirGuard::new("max-inflight-persist");
    let rt = make_temp_runtime(&tmp.0);
    rt.upsert_provider_pool_entry(ProviderPoolEntry {
        id: "rcc-10000".into(),
        kind: "http".into(),
        label: Some("RCC 10000 (oMLX)".into()),
        enabled: true,
        protocol: Some("responses".into()),
        base_url: Some("http://100.66.1.82:10000".into()),
        api_key: None,
        profile: None,
        model: Some("omlx/Qwen4-35B-A3B-oQ8e-mtp".into()),
        models: vec![],
        headers: BTreeMap::new(),
        effort: None,
        prompt_mode: None,
        custom_system_prompt: None,
        timeout_ms: None,
        first_response_timeout_ms: 90_000,
        max_tokens: 32_768,
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    })
    .expect("upsert provider");

    rt.set_provider_max_inflight("rcc-10000", Some(2))
        .expect("set maxInFlight");

    // Re-upserting other provider fields must preserve maxInFlight in config.toml.
    rt.upsert_provider_pool_entry(ProviderPoolEntry {
        id: "rcc-10000".into(),
        kind: "http".into(),
        label: Some("RCC 10000 Updated".into()),
        enabled: true,
        protocol: Some("responses".into()),
        base_url: Some("http://100.66.1.82:10000".into()),
        api_key: None,
        profile: None,
        model: Some("omlx/Qwen4-35B-A3B-oQ8e-mtp".into()),
        models: vec![],
        headers: BTreeMap::new(),
        effort: None,
        prompt_mode: None,
        custom_system_prompt: None,
        timeout_ms: None,
        first_response_timeout_ms: 90_000,
        max_tokens: 32_768,
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    })
    .expect("re-upsert provider");

    let reloaded = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        ..Default::default()
    }));
    assert_eq!(reloaded.provider_max_inflight.get("rcc-10000"), Some(&2));

    let view = rt.get_provider_pool_config();
    let pool = view["pool"].as_array().expect("pool array");
    let entry = pool.iter().find(|v| v["id"] == "rcc-10000").expect("rcc-10000");
    assert_eq!(entry["maxInFlight"], 2);
}
