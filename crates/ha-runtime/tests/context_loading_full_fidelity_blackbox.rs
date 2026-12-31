//! End-to-end blackbox verification for full-fidelity context loading:
//! - Global & Project `AGENTS.md` > 20,000 chars are injected verbatim into ALL roles
//!   (including `ceo`, `memory`, `patrol`, `explicit`, `implicit`) with zero `...(truncated)`.
//! - Global and workspace skills are unfiltered and unbounded (25 global + 2 workspace visible),
//!   while built-in `humanagent` skills remain role-routed.
//! - YAML multiline `description: >` (including indented colons) resolves into full text.
//! - `inspect_workspace_instructions_for_role` matches the role's actual policy view.
//! - `$skill` bodies > 16,384 chars are injected verbatim without truncation in BOTH initial
//!   task directive and follow-up live `task.input` messages over a mock HTTP provider.

use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{agent_key_for_project, ConsoleAgentRole, TaskStatus};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct TempRunDir {
    path: PathBuf,
    home_dir: PathBuf,
    data_root: PathBuf,
    ws_dir: PathBuf,
}

impl TempRunDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let path = base.join(format!("ha-ctx-full-{label}-{}", uuid::Uuid::new_v4().simple()));
        let home_dir = path.join("home");
        let data_root = path.join("data");
        let ws_dir = path.join("ws");
        std::fs::create_dir_all(&home_dir).expect("create temp home");
        std::fs::create_dir_all(&data_root).expect("create temp data_root");
        std::fs::create_dir_all(&ws_dir).expect("create temp ws_dir");
        Self { path, home_dir, data_root, ws_dir }
    }
}

impl Drop for TempRunDir {
    fn drop(&mut self) {
        if self.path.exists() {
            if let Err(err) = std::fs::remove_dir_all(&self.path) {
                eprintln!("cleanup {}: {err}", self.path.display());
            }
        }
    }
}

struct HomeEnvGuard {
    prev: Option<OsString>,
}

impl HomeEnvGuard {
    fn set(new_home: &Path) -> Self {
        let prev = std::env::var_os("HOME");
        // Safety: this test file contains a single sequential test case.
        unsafe {
            std::env::set_var("HOME", new_home);
        }
        Self { prev }
    }
}

impl Drop for HomeEnvGuard {
    fn drop(&mut self) {
        unsafe {
            match self.prev.take() {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
        }
    }
}

fn write_skill(root: &Path, name: &str, body: &str) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).expect("create skill dir");
    std::fs::write(dir.join("SKILL.md"), body).expect("write SKILL.md");
}

fn sse_tool_call(resp_id: &str, call_id: &str, tool_name: &str, args: Value) -> String {
    let args_str = serde_json::to_string(&args).unwrap();
    format!(
        "event: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "name": tool_name,
                "arguments": args_str,
            }
        }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": { "input_tokens": 120, "output_tokens": 30, "total_tokens": 150 }
            }
        })
    )
}

fn sse_text(resp_id: &str, text: &str) -> String {
    format!(
        "event: response.output_text.delta\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({ "type": "response.output_text.delta", "delta": text }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": { "input_tokens": 40, "output_tokens": 10, "total_tokens": 50 }
            }
        })
    )
}

async fn spawn_scripted_server<F>(
    handler: F,
) -> (
    String,
    Arc<Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
)
where
    F: Fn(usize, &Value) -> String + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let seq = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);
    let captured_ref = Arc::clone(&captured);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let captured = Arc::clone(&captured_ref);
            let seq = Arc::clone(&seq);
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let mut content_len = 0usize;
                let mut header_end = None;
                loop {
                    let Ok(n) = socket.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let hdr = String::from_utf8_lossy(&buf[..pos]);
                            for line in hdr.lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(hend) = header_end {
                        if buf.len() >= hend + content_len {
                            break;
                        }
                    }
                }
                let body = if let Some(hend) = header_end {
                    serde_json::from_slice::<Value>(&buf[hend..buf.len().min(hend + content_len)])
                        .unwrap_or(Value::Null)
                } else {
                    Value::Null
                };
                let idx = seq.fetch_add(1, Ordering::SeqCst);
                captured.lock().unwrap().push(body.clone());
                let sse = handler(idx, &body);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                drop(socket.write_all(resp.as_bytes()).await);
            });
        }
    });
    (format!("http://{addr}/v1"), captured, handle)
}

fn setup_runtime(tmp: &TempRunDir, mock_url: String) -> Arc<KernelRuntime> {
    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.data_root.clone()),
        provider: Some("mock-responses".into()),
        model: Some("mock-model".into()),
        ..Default::default()
    }));
    cfg.default_provider_id = Some("mock-responses".into());
    cfg.context_window_tokens = 200_000;
    let rt = KernelRuntime::new(cfg, true);
    rt.upsert_provider_pool_entry(ProviderPoolEntry {
        id: "mock-responses".into(),
        kind: "http".into(),
        label: Some("Mock Responses".into()),
        enabled: true,
        protocol: Some("responses".into()),
        base_url: Some(mock_url),
        api_key: Some("mock-key".into()),
        profile: None,
        model: Some("mock-model".into()),
        models: vec!["mock-model".into()],
        headers: BTreeMap::new(),
        effort: None,
        prompt_mode: None,
        custom_system_prompt: None,
        timeout_ms: None,
        first_response_timeout_ms: 45_000,
        max_tokens: 16_384,
        send_prompt_cache_key: None,
        prompt_cache_retention: None,
        anthropic_cache_ttl: None,
    })
    .expect("upsert provider");
    rt.update_provider_defaults(
        Some("mock-responses".into()),
        Some("mock-model".into()),
        None,
        None,
        BTreeMap::new(),
    )
    .expect("set default provider");
    rt
}

async fn wait_for_req_and_idle(
    rt: &KernelRuntime,
    captured: &Arc<Mutex<Vec<Value>>>,
    task_id: &str,
    min_reqs: usize,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let req_count = captured.lock().unwrap().len();
        let status = rt.get_task(task_id).map(|t| t.snapshot.status);
        if req_count >= min_reqs
            && matches!(
                status,
                Some(TaskStatus::Waiting | TaskStatus::Succeeded | TaskStatus::Failed)
            )
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for task {task_id} (reqs={req_count}, min_reqs={min_reqs}, status={status:?})"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_fidelity_agents_md_skills_yaml_and_dollar_skill_body_blackbox() {
    let tmp = TempRunDir::new("e2e");
    let _home_guard = HomeEnvGuard::set(&tmp.home_dir);

    let global_agents_dir = tmp.home_dir.join(".agents");
    let global_skills_dir = global_agents_dir.join("skills");
    let ws_skills_dir = tmp.ws_dir.join(".agents").join("skills");
    let builtin_skills_dir = tmp.data_root.join("skills");
    std::fs::create_dir_all(&global_skills_dir).unwrap();
    std::fs::create_dir_all(&ws_skills_dir).unwrap();
    std::fs::create_dir_all(&builtin_skills_dir).unwrap();

    let global_agents_body = format!(
        "# Global Rules\n{}\nGLOBAL_TAIL_22K\n",
        "G".repeat(22_000)
    );
    let project_agents_body = format!(
        "# Project Rules\n{}\nPROJECT_TAIL_22K\n",
        "P".repeat(22_000)
    );
    std::fs::write(global_agents_dir.join("AGENTS.md"), &global_agents_body).unwrap();
    std::fs::write(tmp.ws_dir.join("AGENTS.md"), &project_agents_body).unwrap();

    // 25 global skills: index 0 has YAML multiline folded description with colons;
    // index 1 is `big-skill` with a 24,000-char body ending with `BIG_SKILL_TAIL_24K`.
    write_skill(
        &global_skills_dir,
        "multiline-skill",
        "---\nname: multiline-skill\ndescription: >\n  Reverse engineering helper: supports ELF and Mach-O.\n  Activate when asked: inspect binary.\n---\n# Multiline Body\n",
    );
    let big_skill_body = format!(
        "---\nname: big-skill\ndescription: Large skill body regression fixture.\n---\n# Big Skill\n{}\nBIG_SKILL_TAIL_24K\n",
        "S".repeat(24_000)
    );
    write_skill(&global_skills_dir, "big-skill", &big_skill_body);
    for i in 2..25 {
        write_skill(
            &global_skills_dir,
            &format!("global-extra-{i:02}"),
            &format!("---\nname: global-extra-{i:02}\ndescription: Global extra skill {i}.\n---\n# Extra {i}\n"),
        );
    }

    // 2 workspace skills.
    write_skill(
        &ws_skills_dir,
        "ws-one",
        "---\nname: ws-one\ndescription: Workspace skill one.\n---\n# WS One\n",
    );
    write_skill(
        &ws_skills_dir,
        "ws-two",
        "---\nname: ws-two\ndescription: Workspace skill two.\n---\n# WS Two\n",
    );

    // 3 builtin humanagent skills: `internal-tools` is routed for explicit,
    // `cua` and `fsm-operator-architecture` are NOT routed for explicit.
    write_skill(
        &builtin_skills_dir,
        "internal-tools",
        "---\nname: internal-tools\ndescription: Builtin internal tool catalog.\n---\n# Internal Tools\n",
    );
    write_skill(
        &builtin_skills_dir,
        "cua",
        "---\nname: cua\ndescription: Builtin CUA skill.\n---\n# CUA\n",
    );
    write_skill(
        &builtin_skills_dir,
        "fsm-operator-architecture",
        "---\nname: fsm-operator-architecture\ndescription: Builtin FSM skill.\n---\n# FSM\n",
    );

    let (mock_url, captured, srv) = spawn_scripted_server(move |idx, body| {
        let is_intake = body
            .get("tools")
            .and_then(Value::as_array)
            .is_none_or(|tools| tools.is_empty());
        if is_intake {
            return sse_text(
                &format!("resp-intake-{idx}"),
                r#"{"kind":"dispatch","title":"Follow-up $big-skill","directive":"run $big-skill again","sessionTitle":"Follow-up"}"#,
            );
        }
        sse_tool_call(
            &format!("resp-{idx}"),
            &format!("call_end_{idx}"),
            "turn.end",
            json!({
                "outcome": "succeeded",
                "deliveryOutcome": "investigated_only",
                "summary": "checked full context loading",
                "userSummary": "Done."
            }),
        )
    })
    .await;

    let rt = setup_runtime(&tmp, mock_url);
    let ws = rt.create_workspace_with_machine(
        "FullCtxWS",
        tmp.ws_dir.to_str().unwrap(),
        None,
        None,
    );
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let implicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);
    let patrol_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Patrol);

    // 1. All roles receive full Global AGENTS.md; project-scoped roles plus global:ceo receive full
    //    Project AGENTS.md. `global:memory` keeps a cross-project byte-identical static Layer::System
    //    prefix (pinned by lifecycle_audit_fixes_blackbox), so its workspace AGENTS stays out of it.
    for key in [
        "global:ceo".to_string(),
        "global:memory".to_string(),
        patrol_key,
        explicit_key.clone(),
        implicit_key,
    ] {
        // Attach a synthetic task carrying ws_dir so global:ceo/global:memory resolve project AGENTS.md too.
        let sample_task = rt
            .create_task(
                TaskCreateInput {
                    title: format!("Probe {key}"),
                    directive: "probe".into(),
                    agent_key: Some(key.clone()),
                    project_id: Some(proj_id.clone()),
                    workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into_owned()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let proj = rt.debug_context_projection(&key, Some(&sample_task));
        assert!(
            proj.system_prompt.contains("GLOBAL_TAIL_22K"),
            "{key} missing full Global AGENTS.md tail"
        );
        if key == "global:memory" {
            assert!(
                !proj.system_prompt.contains("PROJECT_TAIL_22K"),
                "{key} must keep global static prefix free of per-project workspace AGENTS.md"
            );
        } else {
            assert!(
                proj.system_prompt.contains("PROJECT_TAIL_22K"),
                "{key} missing full Project AGENTS.md tail"
            );
        }
        assert!(
            !proj.system_prompt.contains("...(truncated)"),
            "{key} unexpectedly contains ...(truncated)"
        );
    }

    // 2. Explicit prompt contains all 25 global skills (multiline YAML resolved), both workspace
    //    skills, and routed builtin `internal-tools`, while excluding unrouted builtins.
    let exp_sample_task = rt
        .create_task(
            TaskCreateInput {
                title: "Probe explicit skills".into(),
                directive: "probe skills".into(),
                agent_key: Some(explicit_key.clone()),
                project_id: Some(proj_id.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let exp_proj = rt.debug_context_projection(&explicit_key, Some(&exp_sample_task));
    let ws_bd = rt.inspect_workspace_instructions_for_role(
        ConsoleAgentRole::Explicit,
        None,
        exp_proj.effective_cwd.as_deref(),
    );
    assert!(
        exp_proj.system_prompt.contains("Reverse engineering helper: supports ELF and Mach-O. Activate when asked: inspect binary."),
        "multiline YAML description not resolved:\n{}",
        exp_proj.system_prompt
    );
    assert!(!exp_proj.system_prompt.contains("- multiline-skill: >"));
    for name in ["multiline-skill", "big-skill", "ws-one", "ws-two", "internal-tools"] {
        assert!(
            exp_proj.system_prompt.contains(&format!("- {name}:")),
            "explicit prompt missing skill {name}"
        );
        assert!(
            ws_bd.skills.iter().any(|s| s.name == name),
            "inspect_workspace_instructions_for_role missing skill {name}"
        );
    }
    for i in 2..25 {
        let name = format!("global-extra-{i:02}");
        assert!(
            exp_proj.system_prompt.contains(&format!("- {name}:")),
            "explicit prompt dropped global skill {name}"
        );
    }
    for hidden in ["cua", "fsm-operator-architecture"] {
        assert!(
            !exp_proj.system_prompt.contains(&format!("- {hidden}:")),
            "explicit prompt leaked unrouted builtin skill {hidden}"
        );
        assert!(
            !ws_bd.skills.iter().any(|s| s.name == hidden),
            "inspect_workspace_instructions_for_role leaked unrouted builtin skill {hidden}"
        );
    }

    // 3. Real end-to-end turn with `$big-skill` in initial directive -> full 24K body on wire.
    let created = rt
        .create_task(
            TaskCreateInput {
                title: "Apply big skill".into(),
                directive: "please apply $big-skill".into(),
                agent_key: Some(explicit_key.clone()),
                project_id: Some(proj_id.clone()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )
        .expect("create task with $big-skill")
        .snapshot;
    wait_for_req_and_idle(&rt, &captured, &created.task_id, 1).await;

    let req0 = captured.lock().unwrap()[0].to_string();
    assert!(req0.contains("GLOBAL_TAIL_22K"), "wire req0 missing Global AGENTS.md tail");
    assert!(req0.contains("PROJECT_TAIL_22K"), "wire req0 missing Project AGENTS.md tail");
    assert!(
        req0.contains("BIG_SKILL_TAIL_24K"),
        "wire req0 truncated $big-skill directive body"
    );

    // 4. Follow-up chat referencing `$big-skill` -> full 24K body on wire.
    // Terminal task convergence closes the first turn task, so a new chat turn dispatches a
    // fresh task rather than steering a Closed task_id.
    let follow = rt
        .receive_chat(
            "run $big-skill again",
            Some(&explicit_key),
            None,
            vec![],
        )
        .await
        .expect("send follow-up input with $big-skill");
    let follow_task_id = follow["task"]["taskId"]
        .as_str()
        .expect("follow-up dispatch returns taskId")
        .to_string();
    wait_for_req_and_idle(&rt, &captured, &follow_task_id, 2).await;

    // Async semantic-compaction requests may interleave after the first turn.end;
    // locate the actual follow-up model request by its user directive instead of
    // assuming a fixed capture index.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let req1 = loop {
        if let Some(req) = captured
            .lock()
            .unwrap()
            .iter()
            .map(|v| v.to_string())
            .find(|s| {
                s.contains("run $big-skill again") && s.contains("BIG_SKILL_TAIL_24K")
            })
        {
            break req;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for follow-up wire request containing `run $big-skill again`"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        req1.contains("BIG_SKILL_TAIL_24K"),
        "wire follow-up request truncated live $big-skill body"
    );

    srv.abort();
}

#[tokio::test]
async fn worktree_agents_md_and_skills_win_over_empty_or_stale_registered_root() {
    let tmp = TempRunDir::new("wt-agents");
    let rt = setup_runtime(&tmp, "http://127.0.0.1:1".into());

    // Scenario 1: registered project cwd is a container directory with NO AGENTS.md,
    // while the task's workspace_cwd is a worktree subdirectory containing AGENTS.md + skill.
    let container_dir = tmp.path.join("container-no-agents");
    let wt_dir = container_dir.join("wt-feature");
    std::fs::create_dir_all(wt_dir.join(".agents/skills/wt-skill")).unwrap();
    std::fs::write(
        wt_dir.join("AGENTS.md"),
        "# Worktree Rules\nWORKTREE_ONLY_AGENTS_MARKER\n",
    )
    .unwrap();
    std::fs::write(
        wt_dir.join(".agents/skills/wt-skill/SKILL.md"),
        "---\nname: wt-skill\ndescription: Worktree-only test skill\n---\n# wt-skill\n",
    )
    .unwrap();

    let ws1 = rt.create_workspace_with_machine(
        "ContainerWS",
        container_dir.to_str().unwrap(),
        None,
        None,
    );
    let proj1 = ws1.projects[0].id.clone();
    let key1 = agent_key_for_project(&proj1, ConsoleAgentRole::Implicit);
    let t1 = rt
        .create_task(
            TaskCreateInput {
                title: "WT only AGENTS".into(),
                directive: "verify".into(),
                agent_key: Some(key1.clone()),
                project_id: Some(proj1),
                workspace_cwd: Some(wt_dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let p1 = rt.debug_context_projection(&key1, Some(&t1));
    assert!(
        p1.system_prompt.contains("WORKTREE_ONLY_AGENTS_MARKER"),
        "worktree AGENTS.md missing when registered container lacks AGENTS.md:\n{}",
        p1.system_prompt
    );
    assert!(
        p1.system_prompt.contains("- wt-skill:"),
        "worktree skill missing when registered container lacks skills:\n{}",
        p1.system_prompt
    );

    // Scenario 2: registered root has stale AGENTS.md, while worktree has updated AGENTS.md.
    let stale_root = tmp.path.join("stale-main-root");
    let updated_wt = stale_root.join("wt-updated");
    std::fs::create_dir_all(&updated_wt).unwrap();
    std::fs::write(stale_root.join("AGENTS.md"), "# Main\nMAIN_STALE_MARKER\n").unwrap();
    std::fs::write(
        updated_wt.join("AGENTS.md"),
        "# Branch\nBRANCH_UPDATED_MARKER\n",
    )
    .unwrap();

    let ws2 = rt.create_workspace_with_machine(
        "StaleMainWS",
        stale_root.to_str().unwrap(),
        None,
        None,
    );
    let proj2 = ws2.projects[0].id.clone();
    let key2 = agent_key_for_project(&proj2, ConsoleAgentRole::Implicit);
    let t2 = rt
        .create_task(
            TaskCreateInput {
                title: "Branch updated AGENTS".into(),
                directive: "verify".into(),
                agent_key: Some(key2.clone()),
                project_id: Some(proj2.clone()),
                workspace_cwd: Some(updated_wt.to_string_lossy().into_owned()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let p2 = rt.debug_context_projection(&key2, Some(&t2));
    assert!(
        p2.system_prompt.contains("BRANCH_UPDATED_MARKER"),
        "worktree branch AGENTS.md must win over stale registered root"
    );
    assert!(
        !p2.system_prompt.contains("MAIN_STALE_MARKER"),
        "stale registered root AGENTS.md must not override worktree AGENTS.md"
    );

    // Scenario 3: task workspace_cwd is a plain subdir with NO AGENTS.md or skills,
    // so resolution cleanly falls back to registered_cwd's AGENTS.md.
    let plain_sub = stale_root.join("plain-subdir");
    std::fs::create_dir_all(&plain_sub).unwrap();
    let t3 = rt
        .create_task(
            TaskCreateInput {
                title: "Fallback registered AGENTS".into(),
                directive: "verify".into(),
                agent_key: Some(key2.clone()),
                project_id: Some(proj2),
                workspace_cwd: Some(plain_sub.to_string_lossy().into_owned()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let p3 = rt.debug_context_projection(&key2, Some(&t3));
    assert!(
        p3.system_prompt.contains("MAIN_STALE_MARKER"),
        "must fall back to registered root AGENTS.md when task subdir has none"
    );
}
