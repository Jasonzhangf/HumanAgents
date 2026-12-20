use super::*;

pub(crate) fn normalize_ticket_kind(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "simple" => "simple",
        "fast" => "fast",
        "search" => "search",
        "discussion" => "discussion",
        "bug" => "bug",
        "debug" => "debug",
        "feature" => "feature",
        "dev" => "dev",
        "work" => "work",
        _ => "feature",
    }
}

/// Unified table-aligned dispatcher for V1 parity domain operations across all panels and settings.
pub fn on_generic_backend_op(
    store: &mut UiV2AppStore,
    resource: &str,
    target_id: &str,
    op: &str,
    arg1: &str,
    arg2: &str,
    arg3: &str,
) {
    match (resource, op) {
        ("runtime", "resolve_startup_gate") => {
            let allow = arg1 == "true" || arg1 == "1";
            store.startup_gate_reason = None;
            store.remote_flags.status_notice = Some(
                if allow {
                    "已放行启动推理门禁，恢复自动推理"
                } else {
                    "已确认保持暂停空闲模式"
                }
                .to_string(),
            );
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:runtime.resolve_startup_gate",
                    "runtime",
                    "global",
                    "resolve_startup_gate",
                    &format!("\"allowInference\":{}", if allow { "true" } else { "false" }),
                );
            }
        }
        ("runtime", "stop_agent") => {
            let ak = if target_id.is_empty() {
                store.active_agent_key.clone()
            } else {
                target_id.to_string()
            };
            store.remote_flags.status_notice = Some(format!("已发送停止指令给会话 `{ak}`"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    &format!("op:runtime.stop_agent:{ak}"),
                    "runtime",
                    &ak,
                    "stop_agent",
                    &format!("\"agentKey\":{},\"reason\":\"ui-v2-stop\"", q(&ak)),
                );
            }
        }
        ("runtime", "set_busy_input_mode") => {
            let mode = if arg1 == "steer" { "steer" } else { "queue" };
            store.busy_input_mode = mode.to_string();
            store.remote_flags.status_notice =
                Some(format!("忙碌输入策略已切换为 `{mode}`"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:runtime.set_busy_input_mode",
                    "runtime",
                    "global",
                    "set_busy_input_mode",
                    &format!("\"mode\":{}", q(mode)),
                );
            }
        }
        ("agent", "session_fork") => {
            if let Ok(seq) = arg1.parse::<u64>() {
                let ak = store.active_agent_key.clone();
                store.remote_flags.status_notice =
                    Some(format!("已从序号 #{seq} 创建分叉会话分支"));
                if store.live_sync_enabled {
                    push_op_json(
                        store,
                        &format!("op:agent.session_fork:{ak}"),
                        "agent",
                        &ak,
                        "session_fork",
                        &format!("\"seq\":{seq}"),
                    );
                }
            }
        }
        ("agent", "remove_path") => {
            let clean = arg1.trim();
            if !clean.is_empty() {
                store.allowed_paths.retain(|p| p != clean);
                store.remote_flags.status_notice =
                    Some(format!("已移除免审批目录 `{clean}`"));
                if store.live_sync_enabled {
                    let ak = store.active_agent_key.clone();
                    push_op_json(
                        store,
                        "op:agent.remove_path",
                        "agent",
                        &ak,
                        "remove_path",
                        &format!("\"path\":{}", q(clean)),
                    );
                }
            }
        }
        ("agent", "pause") => {
            let paused = arg1 == "true" || arg1 == "1";
            store.remote_flags.status_notice = Some(format!(
                "已{} Agent `{target_id}`",
                if paused { "暂停" } else { "恢复" }
            ));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    &format!("op:agent.pause:{target_id}"),
                    "agent",
                    target_id,
                    "pause",
                    &format!("\"paused\":{}", if paused { "true" } else { "false" }),
                );
            }
        }
        ("agent", "comm") => {
            let to_ak = arg1.trim();
            let body = arg2.trim();
            if !to_ak.is_empty() && !body.is_empty() {
                let from_ak = store.active_agent_key.clone();
                let subj = if arg3.trim().is_empty() {
                    "UI V2 跨会话协同指令"
                } else {
                    arg3.trim()
                };
                store.remote_flags.status_notice =
                    Some(format!("已向 `{to_ak}` 发送跨 Agent 协同消息"));
                if store.live_sync_enabled {
                    push_op_json(
                        store,
                        "op:agent.comm",
                        "agent",
                        &from_ak,
                        "comm",
                        &format!(
                            "\"toAgentKey\":{},\"subject\":{},\"body\":{}",
                            q(to_ak),
                            q(subj),
                            q(body)
                        ),
                    );
                }
            }
        }
        ("agent", "add_ticket") => {
            let title = arg1.trim();
            let kind = normalize_ticket_kind(arg2);
            if !title.is_empty() {
                let ak = if store.active_agent_key.starts_with("global:")
                    && !store.active_project_id.is_empty()
                    && store.active_project_id != "global"
                {
                    store
                        .active_project()
                        .map(|p| p.explicit_agent_key.clone())
                        .unwrap_or_else(|| format!("{}:explicit", store.active_project_id))
                } else {
                    store.active_agent_key.clone()
                };
                if store.live_sync_enabled {
                    store.remote_flags.status_notice =
                        Some(format!("正在向守护进程提交 `{kind}` 工单：{title}..."));
                    push_op_json(
                        store,
                        "op:agent.add_ticket",
                        "agent",
                        &ak,
                        "add_ticket",
                        &format!(
                            "\"title\":{},\"ticket\":{},\"kind\":{}",
                            q(title),
                            q(title),
                            q(kind)
                        ),
                    );
                } else {
                    store.tickets.insert(
                        0,
                        TicketLedgerRow {
                            ticket_id: "NEW".to_string(),
                            title: title.to_string(),
                            status: "open".to_string(),
                            owner_agent_key: Some(ak),
                            task_id: None,
                            summary: format!("{kind} · 新建结构化工单"),
                        },
                    );
                    store.remote_flags.status_notice = Some(format!("已创建工单：{title}"));
                }
            }
        }
        ("ticket", "resolve") => {
            let note = if arg1.trim().is_empty() {
                "UI V2 确认完结"
            } else {
                arg1.trim()
            };
            for t in &mut store.tickets {
                if t.ticket_id == target_id {
                    t.status = "resolved".to_string();
                }
            }
            store.remote_flags.status_notice = Some(format!("工单 `{target_id}` 已完结"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    &format!("op:ticket.resolve:{target_id}"),
                    "ticket",
                    target_id,
                    "resolve",
                    &format!("\"resolution\":{}", q(note)),
                );
            }
        }
        ("ticket", "audit") => {
            store.remote_flags.status_notice =
                Some(format!("已对工单 `{target_id}` 发起独立审计"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    &format!("op:ticket.audit:{target_id}"),
                    "ticket",
                    target_id,
                    "audit",
                    "",
                );
            }
        }
        ("workspace", "create_project") => {
            let ws_id = if target_id.is_empty() {
                store
                    .workspaces
                    .first()
                    .map(|w| w.id.clone())
                    .unwrap_or_else(|| "global".to_string())
            } else {
                target_id.to_string()
            };
            let proj_name = arg1.trim();
            store.remote_flags.status_notice =
                Some(format!("正在工作区 `{ws_id}` 下新建项目 `{proj_name}`..."));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:workspace.create_project",
                    "workspace",
                    &ws_id,
                    "create_project",
                    &format!("\"name\":{}", q(proj_name)),
                );
            }
        }
        ("workspace", "delete") => {
            store.workspaces.retain(|w| w.id != target_id);
            store.remote_flags.status_notice =
                Some(format!("已从列表移除工作区 `{target_id}`（不删磁盘文件）"));
            if store.live_sync_enabled {
                let extra = if arg1 == "force" {
                    "\"force\":true"
                } else {
                    ""
                };
                push_op_json(
                    store,
                    "op:workspace.delete",
                    "workspace",
                    target_id,
                    "delete",
                    extra,
                );
            }
        }
        ("project", "pause") => {
            let paused = arg1 == "true" || arg1 == "1";
            if let Some(p) = store.projects.iter_mut().find(|p| p.id == target_id) {
                p.paused = paused;
            }
            store.remote_flags.status_notice = Some(format!(
                "项目 `{target_id}` 已{}",
                if paused { "暂停调度" } else { "恢复调度" }
            ));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:project.pause",
                    "project",
                    target_id,
                    "pause",
                    &format!("\"paused\":{}", if paused { "true" } else { "false" }),
                );
            }
        }
        ("bug", "create") => {
            let sev = if arg1.trim().is_empty() {
                "P1"
            } else {
                arg1.trim()
            };
            let title = arg2.trim();
            let kind = if arg3.trim().is_empty() {
                "bug"
            } else {
                arg3.trim()
            };
            if !title.is_empty() {
                let pid = if store.active_project_id.is_empty() {
                    "global".to_string()
                } else {
                    store.active_project_id.clone()
                };
                if store.live_sync_enabled {
                    store.remote_flags.status_notice =
                        Some(format!("正在登记新 {kind} ({sev})：{title}..."));
                    push_op_json(
                        store,
                        "op:bug.create",
                        "bug",
                        "new",
                        "create",
                        &format!(
                            "\"projectId\":{},\"severity\":{},\"kind\":{},\"title\":{}",
                            q(&pid),
                            q(sev),
                            q(kind),
                            q(title)
                        ),
                    );
                } else {
                    store.bugs.insert(
                        0,
                        BugLedgerItem {
                            id: "NEW".to_string(),
                            severity: sev.to_ascii_uppercase(),
                            title: title.to_string(),
                            source_note: format!("{kind} · open"),
                            dispatched: false,
                        },
                    );
                    store.remote_flags.status_notice =
                        Some(format!("已登记新 {kind} ({sev})：{title}"));
                }
            }
        }
        ("daemon", "permission_activate") => {
            let perm_id = if target_id.trim().is_empty() {
                arg1.trim()
            } else {
                target_id.trim()
            };
            if !perm_id.is_empty() {
                store.remote_flags.status_notice =
                    Some(format!("正在请求系统权限 `{perm_id}` 授权引导..."));
                if store.live_sync_enabled {
                    push_op_json(
                        store,
                        &format!("op:daemon.permission_activate:{perm_id}"),
                        "daemon",
                        perm_id,
                        "permission_activate",
                        &format!("\"id\":{}", q(perm_id)),
                    );
                }
            }
        }
        ("daemon", "restart") => {
            store.remote_flags.status_notice =
                Some("正在向守护进程发起无损冻结并自重启...".to_string());
            if store.live_sync_enabled {
                let tid = if target_id.trim().is_empty() {
                    "local"
                } else {
                    target_id.trim()
                };
                push_op_json(store, "op:daemon.restart", "daemon", tid, "restart", "");
            }
        }
        ("bug", "reopen") => {
            for b in &mut store.bugs {
                if b.id == target_id {
                    b.dispatched = false;
                }
            }
            store.remote_flags.status_notice = Some(format!("已重新打开缺陷 `{target_id}`"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:bug.reopen",
                    "bug",
                    target_id,
                    "reopen",
                    "\"reason\":\"reopened from UI V2\"",
                );
            }
        }
        ("patrol", "trigger") => {
            store.remote_flags.status_notice =
                Some(format!("已立即触发巡检任务 `{target_id}`"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:patrol.trigger",
                    "patrol",
                    target_id,
                    "trigger",
                    "",
                );
            }
        }
        ("memory", "reconcile_run") => {
            let pid = if store.active_project_id.is_empty() {
                "global".to_string()
            } else {
                store.active_project_id.clone()
            };
            store.remote_flags.status_notice =
                Some("已触发全局长期记忆对账与冲突归并任务".to_string());
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:memory.reconcile_run",
                    "memory",
                    &pid,
                    "reconcile_run",
                    &format!("\"projectId\":{}", q(&pid)),
                );
            }
        }
        ("design", "create") => {
            let title = arg1.trim();
            let goal = arg2.trim();
            if !goal.is_empty() {
                let pid = if store.active_project_id.is_empty() {
                    "global".to_string()
                } else {
                    store.active_project_id.clone()
                };
                store.remote_flags.status_notice =
                    Some("正在创建并启动多模型协同设计会话...".to_string());
                if store.live_sync_enabled {
                    let mut parts_json = String::from("[");
                    for idx in 0..3usize {
                        if idx > 0 {
                            parts_json.push(',');
                        }
                        let (prov_id, model_id) = if !store.provider_pool.is_empty() {
                            let p = &store.provider_pool[idx % store.provider_pool.len()];
                            let m = p
                                .models
                                .get(idx / store.provider_pool.len())
                                .or_else(|| p.models.first())
                                .map(String::as_str)
                                .unwrap_or(store.provider_model.active_model.as_str());
                            (p.id.as_str(), m)
                        } else {
                            (
                                store.provider_model.active_provider.as_str(),
                                store.provider_model.active_model.as_str(),
                            )
                        };
                        parts_json.push_str(&format!(
                            "{{\"id\":\"agent-{}\",\"name\":\"成员 {}\",\"providerId\":{},\"model\":{}}}",
                            idx + 1,
                            idx + 1,
                            q(prov_id),
                            q(model_id)
                        ));
                    }
                    parts_json.push(']');
                    let title_field = if title.is_empty() {
                        "null".to_string()
                    } else {
                        q(title)
                    };
                    push_op_json(
                        store,
                        "op:design.create",
                        "design",
                        "new",
                        "create",
                        &format!(
                            "\"projectId\":{},\"title\":{title_field},\"goal\":{},\"roundBudget\":6,\"autoStart\":true,\"participants\":{parts_json}",
                            q(&pid),
                            q(goal)
                        ),
                    );
                }
            }
        }
        ("design", "continue") | ("design", "interject") => {
            let text = arg1.trim();
            store.remote_flags.status_notice =
                Some(format!("已向设计群聊 `{target_id}` 注入指导并推进"));
            if store.live_sync_enabled {
                if op == "interject" && !text.is_empty() {
                    push_op_json(
                        store,
                        "op:design.interject",
                        "design",
                        target_id,
                        "interject",
                        &format!("\"content\":{}", q(text)),
                    );
                } else {
                    push_op_json(
                        store,
                        "op:design.continue",
                        "design",
                        target_id,
                        "continue",
                        &format!("\"extraRounds\":3,\"guidance\":{}", q(text)),
                    );
                }
            }
        }
        ("design", "stop") | ("design", "finalize") | ("design", "delete") => {
            store.remote_flags.status_notice =
                Some(format!("已对设计会话 `{target_id}` 执行 `{op}`"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    &format!("op:design.{op}"),
                    "design",
                    target_id,
                    op,
                    "",
                );
            }
        }
        ("design", "deliver_bug") => {
            let kind = if arg1.is_empty() { "feature" } else { arg1 };
            store.remote_flags.status_notice =
                Some(format!("已将定稿设计 `{target_id}` 转化为 `{kind}` 需求单"));
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:design.deliver_bug",
                    "design",
                    target_id,
                    "deliver_bug",
                    &format!("\"kind\":{}", q(kind)),
                );
            }
        }
        ("provider", "set_defaults") => {
            let pid = target_id.trim();
            let model = arg1.trim();
            if let Some(p) = store.provider_pool.iter().find(|x| x.id == pid) {
                store.provider_model.active_provider = p.label.clone();
                if !model.is_empty() {
                    store.provider_model.active_model = model.to_string();
                } else if let Some(m) = p.models.first() {
                    store.provider_model.active_model = m.clone();
                }
            } else if !pid.is_empty() {
                store.provider_model.active_provider = pid.to_string();
                if !model.is_empty() {
                    store.provider_model.active_model = model.to_string();
                }
            }
            let eff_m = if !model.is_empty() {
                model.to_string()
            } else if store.provider_model.active_model == "加载中..." {
                String::new()
            } else {
                store.provider_model.active_model.clone()
            };
            store.remote_flags.status_notice = if eff_m.is_empty() {
                Some(format!("已切换全局默认路由至 `{pid}`"))
            } else {
                Some(format!("已切换全局默认路由至 `{pid}` ({eff_m})"))
            };
            on_provider_defaults_changed(store, pid, &eff_m);
        }
        ("provider", "health_probe") => {
            store.remote_flags.status_notice =
                Some("已向守护进程发起全部 Provider 实时探活...".to_string());
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:provider.health_probe",
                    "provider",
                    "all",
                    "health_probe",
                    "",
                );
            }
        }
        ("qqbot", "pair_code") => {
            store.remote_flags.status_notice =
                Some("正在生成 QQ Bot 一次性绑定配对码...".to_string());
            if store.live_sync_enabled {
                push_op_json(
                    store,
                    "op:qqbot.pair_code",
                    "qqbot",
                    "global",
                    "pair_code",
                    "",
                );
            }
        }
        ("vault", "save") => {
            let dk = target_id.trim();
            let user = arg1.trim();
            let pw = arg2;
            let kind = if arg3.is_empty() { "login" } else { arg3 };
            if !dk.is_empty() && !pw.is_empty() {
                store.remote_flags.status_notice = Some(format!(
                    "已加密保存 `{dk}` 凭证至本机 0600 密码保险箱"
                ));
                if store.live_sync_enabled {
                    let mut extra = format!("\"label\":{}", q(dk));
                    if !user.is_empty() {
                        extra.push_str(&format!(",\"username\":{}", q(user)));
                    }
                    if kind == "sudo" || kind == "login" {
                        extra.push_str(&format!(",\"sudoPassword\":{}", q(pw)));
                    }
                    if kind == "ssh" || kind == "login" {
                        extra.push_str(&format!(",\"sshPassword\":{}", q(pw)));
                    }
                    push_op_json(store, "op:vault.save", "vault", dk, "save", &extra);
                }
            }
        }
        ("vault", "delete") => {
            store.vault_entries.retain(|v| v.device_key != target_id);
            store.remote_flags.status_notice =
                Some(format!("已从本机保险箱删除 `{target_id}` 凭证"));
            if store.live_sync_enabled {
                push_op_json(store, "op:vault.delete", "vault", target_id, "delete", "");
            }
        }
        ("browser", "open") => {
            let raw_url = arg1.trim();
            let target_url = if raw_url.is_empty() {
                "about:blank"
            } else {
                raw_url
            };
            let sid = if store.browser_state.session_id.is_empty() {
                "ui-v2-live".to_string()
            } else {
                store.browser_state.session_id.clone()
            };
            store.browser_state.session_id = sid.clone();
            store.browser_state.url = target_url.to_string();
            store.remote_flags.status_notice =
                Some(format!("正在浏览器视口会话 `{sid}` 打开 `{target_url}`..."));
            if store.live_sync_enabled {
                let dev = store.browser_state.device.clone();
                let body = format!(
                    "{{\"device\":{},\"requestId\":\"ui-v2-open\",\"sessionId\":{},\"op\":\"open\",\"url\":{}}}",
                    q(&dev),
                    q(&sid),
                    q(target_url)
                );
                push_post_raw(store, "browser_op", "api/browser/op", "browser.open", body);
            }
        }
        ("browser", "close") => {
            let sid = store.browser_state.session_id.clone();
            if !sid.is_empty() && store.live_sync_enabled {
                let dev = store.browser_state.device.clone();
                let body = format!(
                    "{{\"device\":{},\"requestId\":\"ui-v2-close\",\"sessionId\":{},\"op\":\"close\"}}",
                    q(&dev),
                    q(&sid)
                );
                push_post_raw(store, "browser_op", "api/browser/op", "browser.close", body);
            }
            store.browser_state.session_id.clear();
            store.browser_state.frame_data_url = None;
        }
        ("browser", "takeover") => {
            let is_human = store.browser_state.control_mode == "human_control";
            let action = if is_human {
                "release_to_agent"
            } else {
                "request_takeover"
            };
            store.browser_state.control_mode = if is_human {
                "agent_active".to_string()
            } else {
                "human_control".to_string()
            };
            if !store.browser_state.session_id.is_empty() && store.live_sync_enabled {
                let body = format!(
                    "{{\"device\":{},\"action\":{},\"sessionId\":{},\"streamTargetId\":\"\",\"leaseRevision\":{}}}",
                    q(&store.browser_state.device),
                    q(action),
                    q(&store.browser_state.session_id),
                    store.browser_state.lease_revision
                );
                push_post_raw(
                    store,
                    "browser_takeover",
                    "api/browser/takeover-intent",
                    "browser.takeover",
                    body,
                );
            }
        }
        ("browser", "frame") => {
            if store.live_sync_enabled {
                push_get_effect(store, "browser_nodes", "api/browser/nodes");
                queue_browser_frame_refresh(store);
            }
        }
        ("browser", "click")
            if store.browser_state.control_mode == "human_control"
                && !store.browser_state.session_id.is_empty()
                && store.live_sync_enabled =>
        {
            let x = arg1.parse::<u32>().unwrap_or(0);
            let y = arg2.parse::<u32>().unwrap_or(0);
            let body = format!(
                "{{\"device\":{},\"sessionId\":{},\"event\":{{\"kind\":\"click\",\"x\":{x},\"y\":{y},\"button\":\"left\",\"clickCount\":1}}}}",
                q(&store.browser_state.device),
                q(&store.browser_state.session_id)
            );
            push_post_raw(
                store,
                "browser_input",
                "api/browser/input",
                "browser.input",
                body,
            );
        }
        _ => {}
    }
}
