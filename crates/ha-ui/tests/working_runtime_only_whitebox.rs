use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call(cmd: Value) -> Value {
    let raw = dispatch_ui_command_json(&cmd.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse json")
}

fn render_surface(surface: &str) -> String {
    let res = call(json!({
        "cmd": "render_surface",
        "surface": surface
    }));
    assert_eq!(res["ok"], true, "render_surface({surface}) must succeed");
    res["payload"]["html"]
        .as_str()
        .expect("surface html")
        .to_string()
}

fn count_occurrences(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

fn hydrate_real_screenshot_fixture() {
    let boot = call(json!({
        "cmd": "boot",
        "viewport_width_px": 1280,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);

    let workspaces_body = json!({
        "globalProjects": [
            {
                "id": "global",
                "name": "全局总控",
                "agents": [
                    { "key": "global:ceo", "role": "ceo", "name": "CEO" }
                ]
            }
        ],
        "workspaces": [
            {
                "id": "ws-nn",
                "name": "NNAnything",
                "machineId": "local",
                "cwd": "/srv/NNAnything",
                "projects": [
                    {
                        "id": "proj-cb4a27fd",
                        "name": "NNAnything",
                        "cwd": "/srv/NNAnything",
                        "agents": [
                            { "key": "proj-cb4a27fd:explicit", "role": "explicit", "name": "交互 Agent" },
                            { "key": "proj-cb4a27fd:tech_master", "role": "tech_master", "name": "技术大师" },
                            { "key": "proj-cb4a27fd:implicit", "role": "implicit", "name": "隐式编排" }
                        ]
                    }
                ]
            },
            {
                "id": "ws-fi",
                "name": "FIClash",
                "machineId": "local",
                "cwd": "/srv/FIClash",
                "projects": [
                    {
                        "id": "proj-48522357",
                        "name": "FIClash",
                        "cwd": "/srv/FIClash",
                        "agents": [
                            { "key": "proj-48522357:explicit", "role": "explicit", "name": "交互 Agent" },
                            { "key": "proj-48522357:tech_master", "role": "tech_master", "name": "技术大师" },
                            { "key": "proj-48522357:implicit", "role": "implicit", "name": "隐式编排" }
                        ]
                    }
                ]
            }
        ]
    });

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": workspaces_body.to_string()
        }
    }));

    let snapshot_body = json!({
        "tasksVersion": 100,
        "projection": {
            "global": { "activeProjectCount": 2, "liveCount": 3, "waitingCount": 0 },
            "projects": {
                "proj-cb4a27fd": { "isBusy": true, "liveCount": 2, "waitingCount": 0 },
                "proj-48522357": { "isBusy": true, "liveCount": 1, "waitingCount": 0 }
            },
            "agents": {
                "proj-cb4a27fd:explicit": { "runtimeStatus": "busy", "liveCount": 1, "reasoningCount": 1, "waitingCount": 0 },
                "proj-cb4a27fd:tech_master": { "runtimeStatus": "busy", "liveCount": 1, "reasoningCount": 1, "waitingCount": 0 },
                "proj-cb4a27fd:implicit": { "runtimeStatus": "idle", "liveCount": 0, "reasoningCount": 0, "waitingCount": 0 },
                "proj-48522357:explicit": { "runtimeStatus": "idle", "liveCount": 0, "reasoningCount": 0, "waitingCount": 0 },
                "proj-48522357:tech_master": { "runtimeStatus": "idle", "liveCount": 0, "reasoningCount": 0, "waitingCount": 0 },
                "proj-48522357:implicit": { "runtimeStatus": "busy", "liveCount": 1, "reasoningCount": 1, "waitingCount": 0 }
            }
        },
        "activeTasks": [
            {
                "taskId": "nn-exp",
                "title": "新需求（命名中）",
                "status": "running",
                "runtimeStatus": "busy",
                "projectId": "proj-cb4a27fd",
                "agentKey": "proj-cb4a27fd:explicit",
                "turnCount": 2
            },
            {
                "taskId": "nn-tm",
                "title": "阶段进展：新需求（命名中）",
                "status": "running",
                "runtimeStatus": "busy",
                "projectId": "proj-cb4a27fd",
                "agentKey": "proj-cb4a27fd:tech_master",
                "turnCount": 3
            },
            {
                "taskId": "fi-exp-wait",
                "title": "鸿蒙双机安装验证后提交",
                "status": "waiting",
                "runtimeStatus": "idle",
                "projectId": "proj-48522357",
                "agentKey": "proj-48522357:explicit",
                "turnCount": 1
            },
            {
                "taskId": "fi-lead-wait",
                "title": "定位并修复 86 真机新版启动闪退",
                "status": "waiting",
                "runtimeStatus": "idle",
                "projectId": "proj-48522357",
                "agentKey": "proj-48522357:implicit",
                "turnCount": 4
            },
            {
                "taskId": "fi-worker-run",
                "parentTaskId": "fi-lead-wait",
                "subagentRole": "worker",
                "title": "重建 debug HAP",
                "status": "running",
                "runtimeStatus": "busy",
                "projectId": "proj-48522357",
                "agentKey": "proj-48522357:implicit",
                "turnCount": 2
            },
            {
                "taskId": "fi-timer-idle",
                "parentTaskId": "fi-lead-wait",
                "subagentRole": "worker",
                "title": "后台定时器等待任务",
                "status": "running",
                "runtimeStatus": "idle",
                "projectId": "proj-48522357",
                "agentKey": "proj-48522357:implicit",
                "turnCount": 1
            }
        ]
    });

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": snapshot_body.to_string()
        }
    }));
}

#[test]
fn expanded_space_index_shows_running_only_on_genuinely_working_task_rows() {
    hydrate_real_screenshot_fixture();
    let c2 = render_surface("c2");

    // Total exact "运行中" badges in expanded rail must be ONLY the 3 genuinely working task rows:
    // nn-exp, nn-tm, and fi-worker-run. Zero on project headers, zero on role headers, zero on idle/waiting tasks.
    assert_eq!(
        count_occurrences(&c2, "运行中"),
        3,
        "Only genuinely working task rows (3) should render 运行中; got:\n{c2}"
    );

    // The task with status=running but runtimeStatus=idle MUST render 等待中 and edge-wait (not edge-live).
    let timer_pos = c2.find("后台定时器等待任务").expect("timer task present");
    let timer_slice = &c2[timer_pos..timer_pos.saturating_add(160).min(c2.len())];
    assert!(
        timer_slice.contains("等待中") && !timer_slice.contains("运行中"),
        "status=running with runtimeStatus=idle must render 等待中, got: {timer_slice}"
    );

    // Collapse FIClash: collapsed header summarizes genuine working count ("1 运行"), NOT inflated counts.
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "space_proj:proj-48522357" }
    }));
    let c2_collapsed = render_surface("c2");
    assert!(
        c2_collapsed.contains("1 运行"),
        "Collapsed FIClash header must show `1 运行`, got:\n{c2_collapsed}"
    );
}

#[test]
fn ceo_overview_counts_only_genuinely_working_runtimes() {
    hydrate_real_screenshot_fixture();
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "overview" }
    }));
    let ov = render_surface("c6");
    let fi_pos = ov.find("FIClash").expect("FIClash tile present");
    let fi_slice: String = ov[fi_pos..].chars().take(400).collect();
    assert!(
        fi_slice.contains("1 运行"),
        "CEO Overview FIClash tile must show `1 运行` (only busy Worker), got: {fi_slice}"
    );
}
