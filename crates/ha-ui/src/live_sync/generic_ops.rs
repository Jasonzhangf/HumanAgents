// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::mux;
use ha_types::circuit_ops::{mux2_lazy, mux_opt_lazy, on_ok, on_some, value_into_object, when};

pub(crate) fn normalize_ticket_kind(raw: &str) -> &'static str {
    let key = raw.trim().to_ascii_lowercase();
    let kinds = [
        "simple",
        "fast",
        "search",
        "discussion",
        "bug",
        "debug",
        "feature",
        "dev",
        "work",
    ];
    kinds
        .iter()
        .find(|k| **k == key.as_str())
        .copied()
        .unwrap_or("feature")
}

fn notify_push_op(
    store: &mut UiV2AppStore,
    notice: impl Into<String>,
    tag: &str,
    resource: &str,
    target_id: &str,
    op: &str,
    extra: &str,
) {
    store.remote_flags.status_notice = Some(notice.into());
    when(store.live_sync_enabled, || {
        push_op_json(store, tag, resource, target_id, op, extra);
    });
}

fn active_or_global_pid(store: &UiV2AppStore) -> String {
    mux2_lazy(
        store.active_project_id.is_empty(),
        || "global".to_string(),
        || store.active_project_id.clone(),
    )
}

fn resolve_provider_kind(store: &UiV2AppStore, pid: &str, raw_kind: &str) -> String {
    let Some(()) = raw_kind.trim().is_empty().then_some(()) else {
        return raw_kind.trim().to_string();
    };
    store
        .provider_pool
        .iter()
        .find(|p| p.id == pid)
        .map(|p| p.kind.clone())
        .filter(|k| !k.is_empty())
        .unwrap_or_else(|| "http".to_string())
}

pub(crate) fn serialize_role_routing_map(map: &BTreeMap<String, RoleRoutingSlot>) -> String {
    serialize_role_routing_map_inner(map, false)
}

pub(crate) fn serialize_role_routing_map_with_effort(
    map: &BTreeMap<String, RoleRoutingSlot>,
) -> String {
    serialize_role_routing_map_inner(map, true)
}

fn serialize_role_routing_map_inner(
    map: &BTreeMap<String, RoleRoutingSlot>,
    include_empty_effort: bool,
) -> String {
    let mut out = String::from("{");
    for (idx, (role, slot)) in map.iter().enumerate() {
        when(idx > 0, || {
            out.push(',');
        });
        out.push_str(&q(role));
        out.push_str(":{");
        let mut sep = false;
        let mut push_kv = |k: &str, v: &str, allow_empty: bool| {
            let Some(()) = (allow_empty || !v.trim().is_empty()).then_some(()) else {
                return;
            };
            when(sep, || {
                out.push(',');
            });
            sep = true;
            out.push_str(&q(k));
            out.push(':');
            out.push_str(&q(v.trim()));
        };
        push_kv("provider", &slot.provider, false);
        push_kv("model", &slot.model, false);
        push_kv("effort", &slot.effort, include_empty_effort);
        push_kv("failoverStrategy", &slot.failover_strategy, false);
        push_kv("fallbackProvider", &slot.fallback_provider, false);
        push_kv("fallbackModel", &slot.fallback_model, false);
        out.push('}');
    }
    out.push('}');
    out
}

fn serialize_mcp_server_config(srv: &McpServerRow) -> String {
    let args_json = format!(
        "[{}]",
        srv.args.iter().map(|a| q(a)).collect::<Vec<_>>().join(",")
    );
    let mut body = format!(
        "{{\"transport\":{},\"enabled\":{},\"args\":{args_json}",
        q(&srv.transport),
        mux2_lazy(srv.enabled, || "true", || "false")
    );
    for (k, v) in [
        ("command", srv.command.trim()),
        ("url", srv.url.trim()),
        ("description", srv.description.trim()),
    ] {
        when(!v.is_empty(), || {
            body.push_str(&format!(",\"{k}\":{}", q(v)));
        });
    }
    body.push('}');
    body
}

fn serialize_android_storage_policy(store: &UiV2AppStore) -> String {
    let p = &store.android_storage_policy;
    let dirs_json = p
        .writable_allowlist
        .iter()
        .map(|d| q(d))
        .collect::<Vec<_>>()
        .join(",");
    let mounted = mux2_lazy(
        !p.raw_mounted_folders_json.trim().is_empty(),
        || p.raw_mounted_folders_json.trim(),
        || "[]",
    );
    format!(
        "{{\"readOnlyByDefault\":{},\"rootEnabled\":{},\"writableAllowlist\":[{dirs_json}],\"mountedFolders\":{mounted}}}",
        mux2_lazy(p.read_only_by_default, || "true", || "false"),
        mux2_lazy(p.root_enabled, || "true", || "false"),
    )
}

fn push_android_bridge_cmd(store: &mut UiV2AppStore, cmd: BridgeCommand, notice: &str) {
    let supported = is_bridge_command_supported(&store.bootstrap, &cmd);
    when(supported, || {
        store.pending_bridge_commands.push(cmd);
    });
    store.remote_flags.status_notice = Some(notice.to_string());
}

fn push_android_storage_policy_put(store: &mut UiV2AppStore, notice: &str) {
    store.remote_flags.status_notice = Some(notice.to_string());
    when(store.live_sync_enabled, || {
        let body = serialize_android_storage_policy(store);
        push_put_raw(
            store,
            "put:android_storage_policy",
            "api/android/storage-policy",
            "android.storage_policy.put",
            body,
        );
    });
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
    when(resource == "client" && op == "status_notice", || {
        let msg = arg1.trim();
        when(!msg.is_empty(), || {
            store.remote_flags.status_notice = Some(msg.to_string());
        });
    });
    when(resource == "client" && op == "dismiss", || {
        store.remote_flags.status_error_notice = None;
        store.remote_flags.status_notice = None;
    });
    when(resource == "android" && op == "restart_daemon", || {
        push_android_bridge_cmd(
            store,
            BridgeCommand::RestartLocalDaemon,
            "正在重启本机 Android 内核服务...",
        );
    });
    when(resource == "android" && op == "get_kernel_status", || {
        push_android_bridge_cmd(
            store,
            BridgeCommand::GetLocalKernelStatus,
            "正在查询本机 Android 内核状态...",
        );
    });
    when(resource == "android" && op == "request_storage_permission", || {
        push_android_bridge_cmd(
            store,
            BridgeCommand::RequestStoragePermission,
            "正在请求外部存储所有文件访问权限...",
        );
    });
    when(resource == "android" && op == "open_permission_setup", || {
        push_android_bridge_cmd(
            store,
            BridgeCommand::OpenPermissionSetup,
            "正在打开权限向导页面...",
        );
    });
    when(resource == "android" && op == "get_storage_status", || {
        push_android_bridge_cmd(
            store,
            BridgeCommand::GetStorageStatus,
            "正在刷新 Android 存储权限状态...",
        );
    });
    when(resource == "android" && op == "refresh_storage_policy", || {
        when(store.live_sync_enabled, || {
            push_get_effect(store, "android_storage_policy", "api/android/storage-policy");
        });
        push_android_bridge_cmd(
            store,
            BridgeCommand::GetStorageStatus,
            "正在同步存储读写策略...",
        );
    });
    when(resource == "android" && op == "toggle_storage_ro", || {
        let next = !store.android_storage_policy.read_only_by_default;
        store.android_storage_policy.read_only_by_default = next;
        let msg = mux2_lazy(
            next,
            || "已开启外部存储默认只读保护",
            || "已关闭外部存储默认只读（仍受 allowlist 与系统目录硬拒约束）",
        );
        push_android_storage_policy_put(store, msg);
    });
    when(resource == "android" && op == "add_storage_allowlist", || {
        let dir = arg1.trim();
        when(!dir.is_empty(), || {
            let exists = store
                .android_storage_policy
                .writable_allowlist
                .iter()
                .any(|d| d == dir);
            when(!exists, || {
                store
                    .android_storage_policy
                    .writable_allowlist
                    .push(dir.to_string());
            });
            push_android_storage_policy_put(
                store,
                &format!("已授权可写目录：{dir}"),
            );
        });
    });
    when(resource == "android" && op == "remove_storage_allowlist", || {
        let dir = mux2_lazy(arg1.trim().is_empty(), || target_id.trim(), || arg1.trim());
        when(!dir.is_empty(), || {
            store
                .android_storage_policy
                .writable_allowlist
                .retain(|d| d != dir);
            push_android_storage_policy_put(
                store,
                &format!("已移除可写目录授权：{dir}"),
            );
        });
    });
    when(resource == "android" && op == "save_storage_allowlist", || {
        let dirs: Vec<String> = arg1
            .split([',', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        store.android_storage_policy.writable_allowlist = dirs;
        push_android_storage_policy_put(store, "已保存可写目录白名单");
    });
    when(resource == "sandbox", || {
        when(op == "refresh_status", || {
            when(store.live_sync_enabled, || {
                push_get_effect(store, "sandbox_status", "api/android/sandbox/status");
            });
            push_android_bridge_cmd(
                store,
                BridgeCommand::GetSandboxStatus,
                "正在刷新 PRoot Alpine 沙箱状态...",
            );
        });
        when(op == "install", || {
            store.sandbox_state.last_error.clear();
            push_android_bridge_cmd(
                store,
                BridgeCommand::InstallSandbox,
                "正在下载并校验 Alpine Linux 沙箱...",
            );
        });
        when(op == "toggle", || {
            let next_enabled = !store.sandbox_state.enabled;
            store.sandbox_state.enabled = next_enabled;
            let notice = mux2_lazy(
                next_enabled,
                || "正在启用 PRoot Alpine 沙箱...",
                || "正在停用 PRoot Alpine 沙箱（切回 system_sh）...",
            );
            when(store.live_sync_enabled, || {
                let body = format!(
                    "{{\"enabled\":{}}}",
                    mux2_lazy(next_enabled, || "true", || "false")
                );
                push_post_raw(
                    store,
                    "op:sandbox.toggle",
                    "api/android/sandbox/toggle",
                    "android.sandbox.toggle",
                    body,
                );
            });
            push_android_bridge_cmd(
                store,
                BridgeCommand::ToggleSandbox { enabled: next_enabled },
                notice,
            );
        });
        when(op == "uninstall", || {
            store.sandbox_state.enabled = false;
            push_android_bridge_cmd(
                store,
                BridgeCommand::UninstallSandbox,
                "正在卸载 PRoot 沙箱（保留工作区数据）...",
            );
        });
        when(op == "run_exec", || {
            let cmd = arg1.trim();
            when(!cmd.is_empty(), || {
                store.sandbox_state.last_command = cmd.to_string();
                store.sandbox_state.exec_in_flight = true;
                store.remote_flags.status_notice = Some(format!("正在沙箱执行：{cmd}"));
                when(store.live_sync_enabled, || {
                    let body = format!("{{\"command\":{}}}", q(cmd));
                    push_post_raw(
                        store,
                        "op:sandbox.exec",
                        "api/android/sandbox/exec",
                        "android.sandbox.exec",
                        body,
                    );
                });
            });
        });
    });
    when(resource == "task" && op == "approve", || {
        let tid = target_id.trim();
        when(!tid.is_empty(), || {
            let decision = mux2_lazy(arg2.trim() == "reject", || "reject", || "approve");
            let note = arg1.trim();
            let extra = mux2_lazy(
                note.is_empty(),
                || format!("\"decision\":{},\"actor\":\"human\"", q(decision)),
                || {
                    format!(
                        "\"decision\":{},\"actor\":\"human\",\"note\":{}",
                        q(decision),
                        q(note)
                    )
                },
            );
            when(store.live_sync_enabled, || {
                push_op_json(
                    store,
                    &format!("op:task.approve:{tid}"),
                    "task",
                    tid,
                    "approve",
                    &extra,
                );
            });
            store.approval_items.retain(|it| it.id != tid);
            store.approval_selection.remove(tid);
            store.approval_audit_advice.remove(tid);
            store.approval_multi_selected.remove(tid);
            let next_st = mux2_lazy(
                decision == "reject",
                || TaskStatus::Failed,
                || TaskStatus::Running,
            );
            let _cleared = store
                .sse_store
                .clear_task_pending_decision_in_place(tid, Some(next_st));
            let action_lbl = mux2_lazy(decision == "reject", || "驳回", || "批准");
            let note_suffix = mux2_lazy(
                note.is_empty(),
                String::new,
                || format!("（{note}）"),
            );
            store.remote_flags.status_notice =
                Some(format!("已{action_lbl}任务 `{tid}`{note_suffix}"));
        });
    });
    when(resource == "task" && op == "approval_audit", || {
        let tid = target_id.trim();
        when(!tid.is_empty(), || {
            store.approval_audit_advice.insert(
                tid.to_string(),
                crate::store::ApprovalAuditAdvice {
                    status: "pending".to_string(),
                    verdict: String::new(),
                    advice: "独立 Reviewer 正在核查上下文与风险边界...".to_string(),
                },
            );
            notify_push_op(
                store,
                format!("已请求独立 Reviewer 审计任务 `{tid}`..."),
                &format!("op:task.approval_audit:{tid}"),
                "task",
                tid,
                "approval_audit",
                "",
            );
        });
    });
    when(resource == "task" && op == "toggle_ask_multi", || {
        let tid = target_id.trim();
        let opt = arg1.trim();
        when(!tid.is_empty() && !opt.is_empty(), || {
            let list = store
                .approval_multi_selected
                .entry(tid.to_string())
                .or_default();
            let exists = list.iter().any(|x| x == opt);
            when(exists, || {
                list.retain(|x| x != opt);
            });
            when(!exists, || {
                list.push(opt.to_string());
            });
        });
    });
    when(resource == "task" && op == "submit_ask_multi", || {
        let tid = target_id.trim();
        when(!tid.is_empty(), || {
            let mut chosen = store
                .approval_multi_selected
                .remove(tid)
                .unwrap_or_default();
            let custom = arg1.trim();
            when(!custom.is_empty(), || {
                chosen.push(custom.to_string());
            });
            let note = chosen.join("；");
            when(!note.is_empty(), || {
                let extra = format!(
                    "\"decision\":\"approve\",\"actor\":\"human\",\"note\":{}",
                    q(&note)
                );
                when(store.live_sync_enabled, || {
                    push_op_json(
                        store,
                        &format!("op:task.approve:{tid}"),
                        "task",
                        tid,
                        "approve",
                        &extra,
                    );
                });
                store.approval_items.retain(|it| it.id != tid);
                store.approval_selection.remove(tid);
                store.approval_audit_advice.remove(tid);
                let _cleared = store
                    .sse_store
                    .clear_task_pending_decision_in_place(tid, Some(TaskStatus::Running));
                store.remote_flags.status_notice =
                    Some(format!("已提交多选裁决 `{tid}`（{note}）"));
            });
        });
    });
    when(resource == "fs" && op == "open", || {
        let p = arg1.trim();
        when(!p.is_empty(), || {
            notify_push_op(
                store,
                format!("正在使用系统默认应用打开 `{p}`..."),
                "op:fs.open",
                "fs",
                "local",
                "open",
                &format!("\"path\":{}", q(p)),
            );
        });
    });
    when(resource == "zterm" && op == "deliver", || {
        let p = arg1.trim();
        when(!p.is_empty(), || {
            notify_push_op(
                store,
                format!("正在推送文件 `{p}` 至移动端..."),
                "op:zterm.deliver",
                "zterm",
                "local",
                "deliver",
                &format!("\"path\":{}", q(p)),
            );
        });
    });
    when(resource == "zterm" && op == "refresh", || {
        store.remote_flags.status_notice = Some("正在刷新 ZTerm 状态与在线机器列表...".to_string());
        queue_zterm_hydration(store);
    });
    when(resource == "zterm" && op == "login", || {
        let relay = arg1.trim();
        let username = arg2.trim();
        let password = arg3;
        let missing = username.is_empty() || password.is_empty();
        when(missing, || {
            store.zterm_state.auth_error = "请输入 ZTerm 用户名与密码".to_string();
        });
        when(!missing, || {
            store.zterm_state.auth_error.clear();
            when(!relay.is_empty(), || {
                store.zterm_state.relay_base_url = relay.to_string();
            });
            store.zterm_state.username = username.to_string();
            store.remote_flags.status_notice = Some("正在登录 ZTerm Relay...".to_string());
            when(store.live_sync_enabled, || {
                let mut body = String::from("{");
                when(!relay.is_empty(), || {
                    body.push_str(&format!("\"relayBaseUrl\":{},", q(relay)));
                });
                body.push_str(&format!(
                    "\"username\":{},\"password\":{}}}",
                    q(username),
                    q(password)
                ));
                push_post_raw(
                    store,
                    "op:zterm.login",
                    "api/zterm/login",
                    "zterm.login",
                    body,
                );
            });
        });
    });
    when(resource == "zterm" && op == "logout", || {
        store.remote_flags.status_notice = Some("正在退出 ZTerm...".to_string());
        when(store.live_sync_enabled, || {
            push_post_raw(
                store,
                "op:zterm.logout",
                "api/zterm/logout",
                "zterm.logout",
                "{}".to_string(),
            );
        });
        when(!store.live_sync_enabled, || {
            store.zterm_state.logged_in = false;
            store.zterm_state.username.clear();
            store.zterm_state.auth_mode = ZTermAuthMode::LoggedOut;
            store.zterm_state.machines.clear();
            store.zterm_state.selected_device_id.clear();
            store.zterm_state.selected_device_name.clear();
            store.zterm_state.last_exec = None;
        });
    });
    when(resource == "zterm" && op == "select_target", || {
        let desired = mux2_lazy(
            target_id.trim().is_empty() || target_id.trim() == "local",
            || arg1.trim(),
            || target_id.trim(),
        );
        when(!desired.is_empty(), || {
            let matched = store
                .zterm_state
                .machines
                .iter()
                .find(|m| m.device_id == desired)
                .map(|m| (m.device_id.clone(), m.device_name.clone()));
            let (dev_id, dev_name) =
                matched.unwrap_or_else(|| (desired.to_string(), desired.to_string()));
            store.zterm_state.selected_device_id = dev_id.clone();
            store.zterm_state.selected_device_name = dev_name.clone();
            store.remote_flags.status_notice =
                Some(format!("已选择 ZTerm 目标机器：{dev_name} ({dev_id})"));
        });
    });
    when(resource == "zterm" && op == "run_exec", || {
        let device = mux2_lazy(
            target_id.trim().is_empty() || target_id.trim() == "local",
            || store.zterm_state.selected_device_id.trim().to_string(),
            || target_id.trim().to_string(),
        );
        let cmd = arg1.trim();
        let timeout_secs = arg2.trim().parse::<u64>().ok().filter(|n| *n > 0);
        let invalid = device.is_empty() || cmd.is_empty();
        when(invalid, || {
            store.remote_flags.status_notice =
                Some("请先选择目标机器并输入待执行命令".to_string());
        });
        when(!invalid, || {
            store.zterm_state.last_command = cmd.to_string();
            store.zterm_state.exec_in_flight = true;
            store.remote_flags.status_notice = Some(format!("正在 `{device}` 执行命令..."));
            when(store.live_sync_enabled, || {
                let mut body = format!(
                    "{{\"device\":{},\"command\":{}",
                    q(&device),
                    q(cmd)
                );
                on_some(timeout_secs, |ts| {
                    body.push_str(&format!(",\"timeoutSecs\":{ts}"));
                });
                body.push('}');
                push_post_raw(
                    store,
                    "op:zterm.exec",
                    "api/zterm/exec",
                    "zterm.exec",
                    body,
                );
            });
        });
    });
    when(resource == "vscreen", || {
        let append_target = |body: &mut String, vs_target: &str| {
            when(!vs_target.is_empty(), || {
                body.push_str(&format!(",\"targetDevice\":{}", q(vs_target)));
            });
        };
        let security_mode_str = |mode: MobileDeviceSecurityMode| {
            mux2_lazy(
                mode == MobileDeviceSecurityMode::SpareUnattended,
                || "spare_unattended",
                || "daily_driver",
            )
        };
        when(op == "refresh_status", || {
            store.remote_flags.status_notice = Some("正在刷新移动设备安全策略与虚拟屏状态...".to_string());
            queue_vscreen_hydration(store);
        });
        when(op == "toggle_security_mode", || {
            let next_mode = mux2_lazy(
                store.vscreen_state.security_mode == MobileDeviceSecurityMode::DailyDriver,
                || MobileDeviceSecurityMode::SpareUnattended,
                || MobileDeviceSecurityMode::DailyDriver,
            );
            store.vscreen_state.security_mode = next_mode;
            let mode_str = security_mode_str(next_mode);
            let mode_label = mux2_lazy(
                next_mode == MobileDeviceSecurityMode::SpareUnattended,
                || "备用机无人值守托管",
                || "主力机分级确认",
            );
            store.remote_flags.status_notice = Some(format!("已切换设备安全模式：{mode_label}"));
            when(store.live_sync_enabled, || {
                let pkgs_json = store
                    .vscreen_state
                    .extra_blocked_packages
                    .iter()
                    .map(|p| q(p))
                    .collect::<Vec<_>>()
                    .join(",");
                let allow_remote = mux2_lazy(
                    store.vscreen_state.allow_remote_control,
                    || "true",
                    || "false",
                );
                let body = format!(
                    "{{\"securityMode\":{},\"allowRemoteControl\":{allow_remote},\"preferredChannel\":{},\"extraBlockedPackages\":[{pkgs_json}]}}",
                    q(mode_str),
                    q(&store.vscreen_state.preferred_channel),
                );
                push_put_raw(
                    store,
                    "put:vscreen_security",
                    "api/android/device-security",
                    "android.device_security.put",
                    body,
                );
            });
        });
        when(op == "select_target", || {
            let raw = target_id.trim();
            let next_target = mux2_lazy(
                raw.is_empty() || raw == "local",
                String::new,
                || raw.to_string(),
            );
            store.vscreen_state.target_device = next_target.clone();
            store.vscreen_state.last_screenshot_jpeg_base64 = None;
            store.vscreen_state.active_display_id = None;
            store.vscreen_state.active_displays.clear();
            let lbl = mux2_lazy(
                next_target.is_empty(),
                || "本机 (Local)".to_string(),
                || next_target.clone(),
            );
            store.remote_flags.status_notice = Some(format!("已切换虚拟屏控制目标：{lbl}"));
            queue_vscreen_hydration(store);
        });
        when(op == "toggle_takeover", || {
            let next_takeover = !store.vscreen_state.takeover_active;
            store.vscreen_state.takeover_active = next_takeover;
            let notice = mux2_lazy(
                next_takeover,
                || "已进入人工接管模式（暂停 Agent 虚拟屏操作）",
                || "已退出接管，恢复虚拟屏托管",
            );
            store.remote_flags.status_notice = Some(notice.to_string());
        });
        when(op == "create", || {
            store.vscreen_state.in_flight = true;
            store.vscreen_state.last_error.clear();
            store.remote_flags.status_notice = Some("正在创建 VirtualDisplay...".to_string());
            when(store.live_sync_enabled, || {
                let target = store.vscreen_state.target_device.trim().to_string();
                let mut body = String::from("{\"width\":720,\"height\":1280,\"dpi\":320,\"name\":\"ha_vscreen\"");
                append_target(&mut body, &target);
                body.push('}');
                push_post_raw(store, "op:vscreen.create", "api/vscreen/create", "vscreen.create", body);
            });
        });
        when(op == "destroy", || {
            let did = target_id
                .trim()
                .parse::<u32>()
                .ok()
                .or(store.vscreen_state.active_display_id);
            on_some(did, |display_id| {
                store.vscreen_state.in_flight = true;
                store.remote_flags.status_notice = Some(format!("正在销毁虚拟屏 #{display_id}..."));
                when(store.live_sync_enabled, || {
                    let target = store.vscreen_state.target_device.trim().to_string();
                    let mut body = format!("{{\"displayId\":{display_id}");
                    append_target(&mut body, &target);
                    body.push('}');
                    push_post_raw(store, "op:vscreen.destroy", "api/vscreen/destroy", "vscreen.destroy", body);
                });
            });
        });
        when(op == "launch_app", || {
            let pkg = arg1.trim();
            let did = target_id
                .trim()
                .parse::<u32>()
                .ok()
                .or(store.vscreen_state.active_display_id)
                .unwrap_or(0);
            when(!pkg.is_empty(), || {
                store.vscreen_state.in_flight = true;
                store.remote_flags.status_notice = Some(format!("正在虚拟屏 #{did} 启动 {pkg}..."));
                when(store.live_sync_enabled, || {
                    let target = store.vscreen_state.target_device.trim().to_string();
                    let activity = arg2.trim();
                    let takeover = store.vscreen_state.takeover_active;
                    let mut body = format!("{{\"displayId\":{did},\"packageName\":{}", q(pkg));
                    when(!activity.is_empty(), || {
                        body.push_str(&format!(",\"activity\":{}", q(activity)));
                    });
                    when(takeover, || {
                        body.push_str(",\"userTakeoverActive\":true");
                    });
                    append_target(&mut body, &target);
                    body.push('}');
                    push_post_raw(store, "op:vscreen.launch_app", "api/vscreen/launch", "vscreen.launch", body);
                });
            });
        });
        when(op == "observe", || {
            let did = target_id
                .trim()
                .parse::<u32>()
                .ok()
                .or(store.vscreen_state.active_display_id)
                .unwrap_or(0);
            store.vscreen_state.in_flight = true;
            store.remote_flags.status_notice = Some(format!("正在抓取虚拟屏 #{did} 画面与节点树..."));
            when(store.live_sync_enabled, || {
                let target = store.vscreen_state.target_device.trim().to_string();
                let mut body = format!(
                    "{{\"displayId\":{did},\"includeScreenshot\":true,\"includeTree\":true,\"maxWidth\":540,\"quality\":70"
                );
                append_target(&mut body, &target);
                body.push('}');
                push_post_raw(store, "op:vscreen.observe", "api/vscreen/observe", "vscreen.observe", body);
            });
        });
        when(op == "tap", || {
            let did = target_id
                .trim()
                .parse::<u32>()
                .ok()
                .or(store.vscreen_state.active_display_id)
                .unwrap_or(0);
            let x = arg1.trim().parse::<u32>().unwrap_or(0);
            let y = arg2.trim().parse::<u32>().unwrap_or(0);
            store.vscreen_state.in_flight = true;
            store.remote_flags.status_notice = Some(format!("正在虚拟屏 #{did} 点击 ({x}, {y})..."));
            when(store.live_sync_enabled, || {
                let target = store.vscreen_state.target_device.trim().to_string();
                let pkg = arg3.trim();
                let takeover = store.vscreen_state.takeover_active;
                let mut body = format!(
                    "{{\"displayId\":{did},\"action\":\"tap\",\"args\":{{\"x\":{x},\"y\":{y}}}"
                );
                when(!pkg.is_empty(), || {
                    body.push_str(&format!(",\"packageName\":{}", q(pkg)));
                });
                when(takeover, || {
                    body.push_str(",\"userTakeoverActive\":true");
                });
                append_target(&mut body, &target);
                body.push('}');
                push_post_raw(store, "op:vscreen.tap", "api/vscreen/act", "vscreen.act", body);
            });
        });
    });
    when(resource == "mcp" && op == "toggle_select", || {
        let name = target_id.trim();
        when(!name.is_empty(), || {
            let is_sel = store.selected_mcp_servers.iter().any(|s| s == name);
            when(is_sel, || {
                store.selected_mcp_servers.retain(|s| s != name);
                store.remote_flags.status_notice = Some(format!("已取消本轮挂载 MCP `{name}`"));
            });
            when(!is_sel, || {
                store.selected_mcp_servers.push(name.to_string());
                store.selected_mcp_servers.sort();
                store.selected_mcp_servers.dedup();
                store.remote_flags.status_notice =
                    Some(format!("已按需勾选 MCP `{name}`（随下一轮指令启用）"));
            });
        });
    });
    when(resource == "mcp" && op == "probe", || {
        let name = target_id.trim();
        when(!name.is_empty(), || {
            store.remote_flags.status_notice =
                Some(format!("正在连接并探活 MCP 服务 `{name}`..."));
            when(store.live_sync_enabled, || {
                let (qs, enc) = (active_workspace_cwd_query(store), urlencode_component(name));
                push_post_raw(
                    store,
                    &format!("mcp_op:probe:{name}"),
                    &format!("api/mcp/servers/{enc}/probe{qs}"),
                    "mcp.probe",
                    "{}".to_string(),
                );
            });
        });
    });
    when(resource == "mcp" && op == "import", || {
        let name = target_id.trim();
        let src = mux2_lazy(arg1.trim().is_empty(), || "claude", || arg1.trim());
        when(!name.is_empty(), || {
            store.remote_flags.status_notice =
                Some(format!("正在从 `{src}` 导入 MCP 服务 `{name}`..."));
            let live = store.live_sync_enabled;
            when(live, || {
                let mut body = format!("{{\"sourceKind\":{},\"name\":{}", q(src), q(name));
                on_some(active_workspace_cwd(store), |cwd| {
                    body.push_str(&format!(",\"workspaceCwd\":{}", q(cwd)));
                });
                body.push('}');
                push_post_raw(
                    store,
                    &format!("mcp_op:import:{name}"),
                    "api/mcp/import",
                    "mcp.import",
                    body,
                );
            });
            when(!live, || {
                for c in &mut store.mcp_candidates {
                    when(c.name == name && c.source_kind == src, || {
                        c.already_configured = true;
                    });
                }
            });
        });
    });
    when(resource == "mcp" && op == "upsert", || {
        let name = target_id.trim();
        let transport = mux2_lazy(
            arg1.trim() == "streamable_http",
            || "streamable_http",
            || "stdio",
        );
        let cmd_or_url = arg2.trim();
        let args: Vec<String> = arg3
            .split_whitespace()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        when(!name.is_empty() && !cmd_or_url.is_empty(), || {
            let row = McpServerRow {
                name: name.to_string(),
                enabled: true,
                transport: transport.to_string(),
                command: mux2_lazy(
                    transport == "stdio",
                    || cmd_or_url.to_string(),
                    String::new,
                ),
                args,
                url: mux2_lazy(
                    transport == "streamable_http",
                    || cmd_or_url.to_string(),
                    String::new,
                ),
                description: String::new(),
                connected: false,
                cached_tool_count: 0,
                last_error: None,
            };
            let body = serialize_mcp_server_config(&row);
            let has_existing = store.mcp_servers.iter().any(|s| s.name == name);
            let mut row_opt = Some(row);
            when(has_existing, || {
                on_some(
                    store.mcp_servers.iter_mut().find(|s| s.name == name),
                    |existing| {
                        on_some(row_opt.take(), |r| *existing = r);
                    },
                );
            });
            when(!has_existing, || {
                on_some(row_opt.take(), |r| store.mcp_servers.push(r));
            });
            store.remote_flags.status_notice =
                Some(format!("已保存 MCP 服务 `{name}` ({transport})"));
            when(store.live_sync_enabled, || {
                let enc = urlencode_component(name);
                push_put_raw(
                    store,
                    &format!("mcp_op:put:{name}"),
                    &format!("api/mcp/servers/{enc}"),
                    "mcp.put",
                    body,
                );
            });
        });
    });
    when(resource == "mcp" && op == "set_enabled", || {
        let name = target_id.trim();
        let en = arg1 == "true" || arg1 == "1";
        let mut body_opt = None;
        on_some(
            store.mcp_servers.iter_mut().find(|s| s.name == name),
            |srv| {
                srv.enabled = en;
                body_opt = Some(serialize_mcp_server_config(srv));
            },
        );
        when(!en, || {
            store.selected_mcp_servers.retain(|s| s != name);
        });
        store.remote_flags.status_notice = Some(format!(
            "MCP 服务 `{name}` 已{}",
            mux2_lazy(en, || "启用", || "停用")
        ));
        when(!name.is_empty() && store.live_sync_enabled, || {
            let enc = urlencode_component(name);
            let body = body_opt.unwrap_or_else(|| {
                format!(
                    "{{\"enabled\":{}}}",
                    mux2_lazy(en, || "true", || "false")
                )
            });
            push_put_raw(
                store,
                &format!("mcp_op:put:{name}"),
                &format!("api/mcp/servers/{enc}"),
                "mcp.put",
                body,
            );
        });
    });
    when(resource == "mcp" && op == "delete", || {
        let name = target_id.trim();
        store.mcp_servers.retain(|s| s.name != name);
        store.selected_mcp_servers.retain(|s| s != name);
        store.remote_flags.status_notice = Some(format!("已删除 MCP 服务 `{name}`"));
        when(!name.is_empty() && store.live_sync_enabled, || {
            let enc = urlencode_component(name);
            push_delete_raw(
                store,
                &format!("mcp_op:del:{name}"),
                &format!("api/mcp/servers/{enc}"),
                "mcp.delete",
            );
        });
    });
    when(resource == "runtime" && op == "resolve_startup_gate", || {
        let allow = arg1 == "true" || arg1 == "1";
        store.startup_gate_reason = None;
        let msg = mux2_lazy(
            allow,
            || "已放行启动推理门禁，恢复自动推理",
            || "已确认保持暂停空闲模式",
        );
        notify_push_op(
            store,
            msg,
            "op:runtime.resolve_startup_gate",
            "runtime",
            "global",
            "resolve_startup_gate",
            &format!(
                "\"allowInference\":{}",
                mux2_lazy(allow, || "true", || "false")
            ),
        );
    });
    when(resource == "intake" && op == "stop", || {
        let rid = target_id.trim();
        when(!rid.is_empty(), || {
            store.active_intakes.retain(|i| i.request_id != rid);
            store.pending_submission = None;
            notify_push_op(
                store,
                "已发送停止接入指令",
                &format!("op:intake.stop:{rid}"),
                "intake",
                rid,
                "stop",
                &format!("\"requestId\":{}", q(rid)),
            );
        });
    });
    when(resource == "runtime" && op == "stop_agent", || {
        let ak = mux2_lazy(
            target_id.is_empty(),
            || store.active_agent_key.clone(),
            || target_id.to_string(),
        );
        notify_push_op(
            store,
            format!("已发送停止指令给会话 `{ak}`"),
            &format!("op:runtime.stop_agent:{ak}"),
            "runtime",
            &ak,
            "stop_agent",
            &format!("\"agentKey\":{},\"reason\":\"ui-v2-stop\"", q(&ak)),
        );
    });
    when(resource == "runtime" && op == "set_busy_input_mode", || {
        let mode = mux2_lazy(arg1 == "steer", || "steer", || "queue");
        store.busy_input_mode = mode.to_string();
        notify_push_op(
            store,
            format!("忙碌输入策略已切换为 `{mode}`"),
            "op:runtime.set_busy_input_mode",
            "runtime",
            "global",
            "set_busy_input_mode",
            &format!("\"mode\":{}", q(mode)),
        );
    });
    when(
        resource == "chat_queue" && matches!(op, "steer" | "delete" | "edit"),
        || {
            let item_id = target_id.trim();
            when(!item_id.is_empty(), || {
                let mut notice = String::new();
                when(op == "edit", || {
                    let next_txt = arg1.trim();
                    on_some(
                        store.queued_prompt_items.iter_mut().find(|x| x.id == item_id),
                        |it| it.text = next_txt.to_string(),
                    );
                    notice = format!("已更新排队指令 `{item_id}`");
                });
                when(op != "edit", || {
                    store.queued_prompt_items.retain(|x| x.id != item_id);
                    notice = mux2_lazy(
                        op == "steer",
                        || format!("已将排队指令 `{item_id}` 立即注入当前运行轮次"),
                        || format!("已移除排队指令 `{item_id}`"),
                    );
                });
                store.queued_prompts = store
                    .queued_prompt_items
                    .iter()
                    .map(|x| x.text.clone())
                    .collect();
                let extra = mux2_lazy(
                    op == "edit",
                    || format!("\"text\":{}", q(arg1.trim())),
                    String::new,
                );
                notify_push_op(
                    store,
                    notice,
                    &format!("op:chat_queue.{op}"),
                    "chat_queue",
                    item_id,
                    op,
                    &extra,
                );
            });
        },
    );
    when(resource == "agent" && op == "session_fork", || {
        on_ok(arg1.parse::<u64>(), |seq| {
            let ak = store.active_agent_key.clone();
            notify_push_op(
                store,
                format!("已从序号 #{seq} 创建分叉会话分支"),
                &format!("op:agent.session_fork:{ak}"),
                "agent",
                &ak,
                "session_fork",
                &format!("\"seq\":{seq}"),
            );
        });
    });
    when(resource == "agent" && op == "session_remove", || {
        on_ok(arg1.trim().parse::<u64>(), |seq| {
            let ak = mux2_lazy(
                target_id.trim().is_empty(),
                || store.active_agent_key.clone(),
                || target_id.trim().to_string(),
            );
            let slot_key =
                ha_types::effective_session_slot_key(&ak, Some(&store.active_session_id));
            on_some(store.session_turns.get_mut(&slot_key), |turns| {
                turns.retain(|t| t.seq != Some(seq));
            });
            when(ha_types::is_main_session_id(&store.active_session_id), || {
                store.ceo_turns.retain(|t| t.seq != Some(seq));
                for turns in store.project_turns.values_mut() {
                    turns.retain(|t| t.seq != Some(seq));
                }
            });
            let sid_json = format!(
                "\"seq\":{seq},\"sessionId\":{}",
                q(&store.active_session_id)
            );
            notify_push_op(
                store,
                format!("已移除会话 `{ak}` 序号 #{seq} 轮次"),
                &format!("op:agent.session_remove:{ak}"),
                "agent",
                &ak,
                "session_remove",
                &sid_json,
            );
        });
    });
    when(resource == "agent" && op == "remove_path", || {
        let clean = arg1.trim();
        when(!clean.is_empty(), || {
            store.allowed_paths.retain(|p| p != clean);
            let ak = store.active_agent_key.clone();
            notify_push_op(
                store,
                format!("已移除免审批目录 `{clean}`"),
                "op:agent.remove_path",
                "agent",
                &ak,
                "remove_path",
                &format!("\"path\":{}", q(clean)),
            );
        });
    });
    when(resource == "agent" && op == "pause", || {
        let paused = arg1 == "true" || arg1 == "1";
        notify_push_op(
            store,
            format!(
                "已{} Agent `{target_id}`",
                mux2_lazy(paused, || "暂停", || "恢复")
            ),
            &format!("op:agent.pause:{target_id}"),
            "agent",
            target_id,
            "pause",
            &format!(
                "\"paused\":{}",
                mux2_lazy(paused, || "true", || "false")
            ),
        );
    });
    when(resource == "agent" && op == "comm", || {
        let (to_ak, body) = (arg1.trim(), arg2.trim());
        when(!to_ak.is_empty() && !body.is_empty(), || {
            let from_ak = store.active_agent_key.clone();
            let subj = mux2_lazy(
                arg3.trim().is_empty(),
                || "UI V2 跨会话协同指令",
                || arg3.trim(),
            );
            notify_push_op(
                store,
                format!("已向 `{to_ak}` 发送跨 Agent 协同消息"),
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
        });
    });
    when(resource == "agent" && op == "add_ticket", || {
        let (title, kind) = (arg1.trim(), normalize_ticket_kind(arg2));
        when(!title.is_empty(), || {
            let ak = mux2_lazy(
                store.active_agent_key.starts_with("global:")
                    && !store.active_project_id.is_empty()
                    && store.active_project_id != "global",
                || {
                    store
                        .active_project()
                        .map(|p| p.explicit_agent_key.clone())
                        .unwrap_or_else(|| format!("{}:explicit", store.active_project_id))
                },
                || store.active_agent_key.clone(),
            );
            let live = store.live_sync_enabled;
            when(live, || {
                notify_push_op(
                    store,
                    format!("正在向守护进程提交 `{kind}` 工单：{title}..."),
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
            });
            when(!live, || {
                store.tickets.insert(
                    0,
                    TicketLedgerRow {
                        ticket_id: "NEW".to_string(),
                        title: title.to_string(),
                        status: "open".to_string(),
                        owner_agent_key: Some(ak.clone()),
                        task_id: None,
                        summary: format!("{kind} · 新建结构化工单"),
                    },
                );
                store.remote_flags.status_notice =
                    Some(format!("已在本地创建工单 `{title}`"));
            });
        });
    });
    when(resource == "ticket" && op == "resolve", || {
        let note = mux2_lazy(arg1.trim().is_empty(), || "UI V2 确认完结", || arg1.trim());
        for t in &mut store.tickets {
            when(t.ticket_id == target_id, || {
                t.status = "resolved".to_string();
            });
        }
        notify_push_op(
            store,
            format!("工单 `{target_id}` 已完结"),
            &format!("op:ticket.resolve:{target_id}"),
            "ticket",
            target_id,
            "resolve",
            &format!("\"resolution\":{}", q(note)),
        );
    });
    when(resource == "ticket" && op == "audit", || {
        notify_push_op(
            store,
            format!("已对工单 `{target_id}` 发起独立审计"),
            &format!("op:ticket.audit:{target_id}"),
            "ticket",
            target_id,
            "audit",
            "",
        );
    });
    when(resource == "workspace" && op == "create_project", || {
        let ws_id = mux2_lazy(
            target_id.is_empty(),
            || {
                store
                    .workspaces
                    .first()
                    .map(|w| w.id.clone())
                    .unwrap_or_else(|| "global".to_string())
            },
            || target_id.to_string(),
        );
        let proj_name = arg1.trim();
        notify_push_op(
            store,
            format!("正在工作区 `{ws_id}` 下新建项目 `{proj_name}`..."),
            "op:workspace.create_project",
            "workspace",
            &ws_id,
            "create_project",
            &format!("\"name\":{}", q(proj_name)),
        );
    });
    when(resource == "workspace" && op == "delete", || {
        store.workspaces.retain(|w| w.id != target_id);
        let extra = mux2_lazy(arg1 == "force", || "\"force\":true", || "");
        notify_push_op(
            store,
            format!("已从列表移除工作区 `{target_id}`（不删磁盘文件）"),
            "op:workspace.delete",
            "workspace",
            target_id,
            "delete",
            extra,
        );
    });
    when(resource == "project" && op == "pause", || {
        let paused = arg1 == "true" || arg1 == "1";
        on_some(
            store.projects.iter_mut().find(|p| p.id == target_id),
            |p| {
                p.paused = paused;
            },
        );
        notify_push_op(
            store,
            format!(
                "项目 `{target_id}` 已{}",
                mux2_lazy(paused, || "暂停调度", || "恢复调度")
            ),
            "op:project.pause",
            "project",
            target_id,
            "pause",
            &format!(
                "\"paused\":{}",
                mux2_lazy(paused, || "true", || "false")
            ),
        );
    });
    when(resource == "project" && op == "update", || {
        let high_c = arg1 == "true" || arg1 == "1";
        let max_c = arg2.trim().parse::<u32>().unwrap_or(4).clamp(1, 32);
        let berserk = arg3 == "true" || arg3 == "1";
        on_some(
            store.projects.iter_mut().find(|p| p.id == target_id),
            |p| {
                p.high_concurrency = high_c;
                p.max_concurrency = max_c;
                p.berserk_mode = berserk;
            },
        );
        let notice = format!(
            "已更新项目 `{target_id}` 并发配置：Swarm {} · 上限 {max_c} · 狂暴模式 {}",
            mux2_lazy(high_c, || "开启", || "关闭"),
            mux2_lazy(berserk, || "开启", || "关闭")
        );
        let extra = format!(
            "\"highConcurrency\":{},\"maxConcurrency\":{max_c},\"berserkMode\":{}",
            mux2_lazy(high_c, || "true", || "false"),
            mux2_lazy(berserk, || "true", || "false")
        );
        notify_push_op(
            store,
            notice,
            "op:project.update",
            "project",
            target_id,
            "update",
            &extra,
        );
    });
    when(resource == "project" && op == "auto_dispatch", || {
        let enabled = arg1 == "true" || arg1 == "1";
        let threshold = arg2.trim().parse::<u32>().unwrap_or(10).clamp(1, 50);
        let cooldown_secs = arg3.trim().parse::<u64>().unwrap_or(300).clamp(60, 3600);
        on_some(
            store.projects.iter_mut().find(|p| p.id == target_id),
            |p| {
                p.auto_dispatch_bugs_enabled = enabled;
                p.auto_dispatch_idle_threshold = threshold;
                p.auto_dispatch_cooldown_secs = cooldown_secs;
            },
        );
        on_some(
            store.auto_dispatch_status.get_mut(target_id),
            |st| {
                st.enabled = enabled;
                st.configured_threshold = threshold;
            },
        );
        let notice = format!(
            "已更新项目 `{target_id}` Bug 自动补齐派发：{} · 处理中 < {threshold} · 冷却 {} 分钟",
            mux2_lazy(enabled, || "开启", || "关闭"),
            cooldown_secs / 60
        );
        let extra = format!(
            "\"autoDispatchBugsEnabled\":{},\"autoDispatchIdleThreshold\":{threshold},\"autoDispatchCooldownSecs\":{cooldown_secs}",
            mux2_lazy(enabled, || "true", || "false")
        );
        notify_push_op(
            store,
            notice,
            "op:project.update",
            "project",
            target_id,
            "update",
            &extra,
        );
    });
    when(resource == "project" && op == "delete", || {
        store.projects.retain(|p| p.id != target_id);
        let extra = mux2_lazy(arg1 == "force", || "\"force\":true", || "");
        notify_push_op(
            store,
            format!("已从工作区移除项目 `{target_id}`"),
            "op:project.delete",
            "project",
            target_id,
            "delete",
            extra,
        );
    });
    when(resource == "bug" && op == "create", || {
        let sev = mux2_lazy(arg1.trim().is_empty(), || "P1", || arg1.trim());
        let title = arg2.trim();
        let kind = mux2_lazy(arg3.trim().is_empty(), || "bug", || arg3.trim());
        when(!title.is_empty(), || {
            let pid = active_or_global_pid(store);
            let live = store.live_sync_enabled;
            when(live, || {
                notify_push_op(
                    store,
                    format!("正在登记新 {kind} ({sev})：{title}..."),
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
            });
            when(!live, || {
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
            });
        });
    });
    when(resource == "daemon" && op == "permission_activate", || {
        let perm_id = mux2_lazy(
            target_id.trim().is_empty(),
            || arg1.trim(),
            || target_id.trim(),
        );
        when(!perm_id.is_empty(), || {
            notify_push_op(
                store,
                format!("正在请求系统权限 `{perm_id}` 授权引导..."),
                &format!("op:daemon.permission_activate:{perm_id}"),
                "daemon",
                perm_id,
                "permission_activate",
                &format!("\"id\":{}", q(perm_id)),
            );
        });
    });
    when(resource == "daemon" && op == "restart", || {
        let tid = mux2_lazy(target_id.trim().is_empty(), || "local", || target_id.trim());
        notify_push_op(
            store,
            "正在向守护进程发起无损冻结并自重启...",
            "op:daemon.restart",
            "daemon",
            tid,
            "restart",
            "",
        );
    });
    when(resource == "bug" && op == "reopen", || {
        for b in &mut store.bugs {
            when(b.id == target_id, || {
                b.dispatched = false;
            });
        }
        notify_push_op(
            store,
            format!("已重新打开缺陷 `{target_id}`"),
            "op:bug.reopen",
            "bug",
            target_id,
            "reopen",
            "\"reason\":\"reopened from UI V2\"",
        );
    });
    when(resource == "patrol" && op == "trigger", || {
        notify_push_op(
            store,
            format!("已立即触发巡检任务 `{target_id}`"),
            "op:patrol.trigger",
            "patrol",
            target_id,
            "trigger",
            "",
        );
    });
    when(resource == "memory" && op == "reconcile_run", || {
        let pid = active_or_global_pid(store);
        notify_push_op(
            store,
            "已触发全局长期记忆对账与冲突归并任务",
            "op:memory.reconcile_run",
            "memory",
            &pid,
            "reconcile_run",
            &format!("\"projectId\":{}", q(&pid)),
        );
    });
    when(resource == "design" && op == "create", || {
        let (title, goal) = (arg1.trim(), arg2.trim());
        when(!goal.is_empty(), || {
            let pid = active_or_global_pid(store);
            store.remote_flags.status_notice =
                Some("正在创建并启动多模型协同设计会话...".to_string());
            when(store.live_sync_enabled, || {
                let mut parts_json = String::from("[");
                for idx in 0..3usize {
                    when(idx > 0, || {
                        parts_json.push(',');
                    });
                    let (prov_id, model_id) = mux2_lazy(
                        !store.provider_pool.is_empty(),
                        || {
                            let p = &store.provider_pool[idx % store.provider_pool.len()];
                            let m = p
                                .models
                                .get(idx / store.provider_pool.len())
                                .or_else(|| p.models.first())
                                .map(String::as_str)
                                .unwrap_or(store.provider_model.active_model.as_str());
                            (p.id.as_str(), m)
                        },
                        || {
                            (
                                store.provider_model.active_provider.as_str(),
                                store.provider_model.active_model.as_str(),
                            )
                        },
                    );
                    parts_json.push_str(&format!(
                        "{{\"id\":\"agent-{}\",\"name\":\"成员 {}\",\"providerId\":{},\"model\":{}}}",
                        idx + 1,
                        idx + 1,
                        q(prov_id),
                        q(model_id)
                    ));
                }
                parts_json.push(']');
                let title_field = mux2_lazy(
                    title.is_empty(),
                    || "null".to_string(),
                    || q(title),
                );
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
            });
        });
    });
    when(
        resource == "design" && matches!(op, "continue" | "interject"),
        || {
            let text = arg1.trim();
            let (real_op, extra) = mux2_lazy(
                op == "interject" && !text.is_empty(),
                || ("interject", format!("\"content\":{}", q(text))),
                || {
                    (
                        "continue",
                        format!("\"extraRounds\":3,\"guidance\":{}", q(text)),
                    )
                },
            );
            notify_push_op(
                store,
                format!("已向设计群聊 `{target_id}` 注入指导并推进"),
                &format!("op:design.{real_op}"),
                "design",
                target_id,
                real_op,
                &extra,
            );
        },
    );
    when(
        resource == "design" && matches!(op, "stop" | "finalize" | "delete"),
        || {
            notify_push_op(
                store,
                format!("已对设计会话 `{target_id}` 执行 `{op}`"),
                &format!("op:design.{op}"),
                "design",
                target_id,
                op,
                "",
            );
        },
    );
    when(resource == "design" && op == "deliver_bug", || {
        let kind = mux2_lazy(arg1.is_empty(), || "feature", || arg1);
        notify_push_op(
            store,
            format!("已将定稿设计 `{target_id}` 转化为 `{kind}` 需求单"),
            "op:design.deliver_bug",
            "design",
            target_id,
            "deliver_bug",
            &format!("\"kind\":{}", q(kind)),
        );
    });
    when(resource == "provider_ui" && op == "set_tab", || {
        store.provider_ui_tab = mux2_lazy(
            target_id == "pool",
            || "pool".to_string(),
            || "routing".to_string(),
        );
        store.provider_ui_open_cell = None;
    });
    when(resource == "provider_ui" && op == "set_scope", || {
        let next = target_id.trim();
        store.provider_ui_scope = mux2_lazy(
            next.is_empty(),
            || "global".to_string(),
            || next.to_string(),
        );
        store.provider_ui_open_cell = None;
    });
    when(
        resource == "provider_ui" && op == "toggle_more_roles",
        || {
            store.provider_ui_show_more_roles = !store.provider_ui_show_more_roles;
        },
    );
    when(resource == "provider_ui" && op == "toggle_advanced", || {
        store.provider_ui_show_advanced = !store.provider_ui_show_advanced;
    });
    when(resource == "provider_ui" && op == "open_cell", || {
        let kind = target_id.trim().to_string();
        let key = arg1.trim().to_string();
        let is_pool_cell = matches!(kind.as_str(), "pool_add" | "pool_edit" | "pool_menu");
        when(is_pool_cell, || {
            store.provider_ui_tab = "pool".to_string();
        });
        let same = store
            .provider_ui_open_cell
            .as_ref()
            .is_some_and(|(k, v)| *k == kind && *v == key);
        when(same, || {
            store.provider_ui_open_cell = None;
        });
        when(!same, || {
            store.provider_ui_open_cell = Some((kind, key));
            let init_prov = arg2.trim();
            let has_init = !init_prov.is_empty();
            when(has_init, || {
                store.provider_ui_picker_provider = init_prov.to_string();
            });
            let need_default = !has_init && store.provider_ui_picker_provider.is_empty();
            when(need_default, || {
                store.provider_ui_picker_provider = store
                    .provider_pool
                    .iter()
                    .find(|p| p.enabled)
                    .map(|p| p.id.clone())
                    .unwrap_or_default();
            });
            store.provider_ui_show_advanced = false;
        });
    });
    when(resource == "provider_ui" && op == "close_cell", || {
        store.provider_ui_open_cell = None;
    });
    when(
        resource == "provider_ui" && op == "select_picker_provider",
        || {
            store.provider_ui_picker_provider = target_id.trim().to_string();
        },
    );
    when(resource == "provider" && op == "set_session_model", || {
        let pid = target_id.trim();
        let model = arg1.trim();
        let pid_empty = pid.is_empty();
        when(pid_empty, || {
            let scope = store.resolve_active_provider_scope();
            let is_project = matches!(scope, crate::store::UiV2ProviderScope::Project);
            let is_project_tm = matches!(scope, crate::store::UiV2ProviderScope::ProjectTechMaster);
            let is_ceo = matches!(scope, crate::store::UiV2ProviderScope::Ceo);
            let is_global_tm = matches!(scope, crate::store::UiV2ProviderScope::GlobalTechMaster);
            when(is_project, || {
                let proj_id = store.active_project_id.clone();
                store.project_provider_overrides.remove(&proj_id);
                store.sync_active_provider_model_from_scope();
                store.remote_flags.status_notice =
                    Some(format!("已恢复项目 `{proj_id}` 跟随全局默认"));
                when(store.live_sync_enabled, || {
                    on_project_override_cleared(store, &proj_id);
                });
            });
            when(is_project_tm, || {
                let proj_id = store.active_project_id.clone();
                let mut now_empty = false;
                on_some(store.project_provider_overrides.get_mut(&proj_id), |ov| {
                    ov.subagent_defaults.remove("tech_master");
                    now_empty = ov.default_provider.trim().is_empty()
                        && ov.default_model.trim().is_empty()
                        && ov.default_fallback_provider.trim().is_empty()
                        && ov.default_fallback_model.trim().is_empty()
                        && ov.default_failover_strategy.trim().is_empty()
                        && ov.subagent_defaults.is_empty();
                });
                when(now_empty, || {
                    store.project_provider_overrides.remove(&proj_id);
                });
                store.sync_active_provider_model_from_scope();
                store.remote_flags.status_notice =
                    Some(format!("已恢复项目 `{proj_id}` 技术大师跟随默认路由"));
                when(store.live_sync_enabled && now_empty, || {
                    on_project_override_cleared(store, &proj_id);
                });
                when(store.live_sync_enabled && !now_empty, || {
                    on_project_tech_master_override_synced(store, &proj_id);
                });
            });
            when(is_ceo, || {
                store.role_routing.remove("ceo");
                store.sync_active_provider_model_from_scope();
                let sub_json = serialize_role_routing_map(&store.role_routing);
                let extra = format!("\"routingScope\":\"ceo\",\"subagentDefaults\":{sub_json}");
                notify_push_op(
                    store,
                    "已恢复 CEO 跟随全局默认",
                    "op:provider.set_defaults",
                    "provider",
                    "defaults",
                    "set_defaults",
                    &extra,
                );
            });
            when(is_global_tm, || {
                let mut slot_empty = false;
                on_some(store.role_routing.get_mut("tech_master"), |slot| {
                    slot.provider.clear();
                    slot.model.clear();
                    slot_empty = slot.effort.trim().is_empty()
                        && slot.failover_strategy.trim().is_empty()
                        && slot.fallback_provider.trim().is_empty()
                        && slot.fallback_model.trim().is_empty();
                });
                let kept_slot = (!slot_empty)
                    .then(|| store.role_routing.get("tech_master").cloned())
                    .flatten()
                    .unwrap_or_default();
                when(slot_empty, || {
                    store.role_routing.remove("tech_master");
                });
                store.sync_active_provider_model_from_scope();
                let mut tm_only = BTreeMap::new();
                tm_only.insert("tech_master".to_string(), kept_slot);
                let sub_json = serialize_role_routing_map(&tm_only);
                let ak = mux2_lazy(
                    store.active_agent_key.trim().is_empty(),
                    || store.ceo_agent_key.clone(),
                    || store.active_agent_key.clone(),
                );
                let extra = format!(
                    "\"subagentDefaults\":{sub_json},\"syncOpenSessionAgentKey\":{}",
                    q(&ak)
                );
                notify_push_op(
                    store,
                    "已恢复技术大师跟随全局默认",
                    "op:provider.set_defaults",
                    "provider",
                    "defaults",
                    "set_defaults",
                    &extra,
                );
            });
        });
        let Some(()) = (!pid_empty).then_some(()) else {
            return;
        };
        let effective_model = mux2_lazy(
            !model.is_empty(),
            || model.to_string(),
            || {
                store
                    .provider_pool
                    .iter()
                    .find(|p| p.id == pid)
                    .and_then(|p| p.models.first().cloned())
                    .unwrap_or_default()
            },
        );
        let scope = store.resolve_active_provider_scope();
        let is_project = matches!(scope, crate::store::UiV2ProviderScope::Project);
        let is_project_tm = matches!(scope, crate::store::UiV2ProviderScope::ProjectTechMaster);
        let is_ceo = matches!(scope, crate::store::UiV2ProviderScope::Ceo);
        let is_global_tm = matches!(scope, crate::store::UiV2ProviderScope::GlobalTechMaster);
        when(is_project, || {
            let ov = store
                .project_provider_overrides
                .entry(store.active_project_id.clone())
                .or_default();
            ov.default_provider = pid.to_string();
            ov.default_model = effective_model.clone();
        });
        when(is_project_tm, || {
            let ov = store
                .project_provider_overrides
                .entry(store.active_project_id.clone())
                .or_default();
            let slot = ov
                .subagent_defaults
                .entry("tech_master".to_string())
                .or_default();
            slot.provider = pid.to_string();
            slot.model = effective_model.clone();
        });
        when(is_ceo, || {
            let slot = store.role_routing.entry("ceo".to_string()).or_default();
            slot.provider = pid.to_string();
            slot.model = effective_model.clone();
        });
        when(is_global_tm, || {
            let slot = store
                .role_routing
                .entry("tech_master".to_string())
                .or_default();
            slot.provider = pid.to_string();
            slot.model = effective_model.clone();
        });
        when(!is_project && !is_project_tm && !is_ceo && !is_global_tm, || {
            store.default_provider_id = pid.to_string();
            store.default_model_id = effective_model.clone();
        });
        store.provider_model.active_provider = store
            .provider_pool
            .iter()
            .find(|p| p.id == pid)
            .map(|p| p.label.clone())
            .unwrap_or_else(|| pid.to_string());
        when(!effective_model.is_empty(), || {
            store.provider_model.active_model = effective_model.clone();
        });
        store.provider_ui_picker_provider = pid.to_string();
        store.sync_active_provider_model_from_scope();
        store.remote_flags.status_notice = Some(format!(
            "已切换至 {pid}{}",
            mux2_lazy(
                effective_model.is_empty(),
                String::new,
                || format!(" / {effective_model}"),
            )
        ));
        on_session_provider_changed(store, pid, &effective_model);
    });
    when(resource == "provider" && op == "set_session_effort", || {
        let eff_raw = arg1.trim().to_ascii_lowercase();
        let eff = mux2_lazy(
            eff_raw == "default" || eff_raw == "inherit",
            String::new,
            || eff_raw.clone(),
        );
        let scope = store.resolve_active_provider_scope();
        let is_project = matches!(scope, crate::store::UiV2ProviderScope::Project);
        let is_project_tm = matches!(scope, crate::store::UiV2ProviderScope::ProjectTechMaster);
        let is_ceo = matches!(scope, crate::store::UiV2ProviderScope::Ceo);
        let is_global_tm = matches!(scope, crate::store::UiV2ProviderScope::GlobalTechMaster);
        when(is_project || is_project_tm, || {
            let role_key = mux2_lazy(is_project_tm, || "tech_master", || "explicit");
            let ov = store
                .project_provider_overrides
                .entry(store.active_project_id.clone())
                .or_default();
            let slot = ov
                .subagent_defaults
                .entry(role_key.to_string())
                .or_default();
            slot.effort = eff.clone();
        });
        when(is_ceo || is_global_tm || (!is_project && !is_project_tm), || {
            let role_key = mux2_lazy(
                is_global_tm,
                || "tech_master",
                || mux2_lazy(is_ceo, || "ceo", || "explicit"),
            );
            let slot = store.role_routing.entry(role_key.to_string()).or_default();
            slot.effort = eff.clone();
        });
        store.composer_effort_open = false;
        store.sync_active_provider_model_from_scope();
        let disp = crate::micro_chips::resolve_v2_effort_display(&eff);
        store.remote_flags.status_notice = Some(format!("思考深度已设为：{}", disp.full_label));
        crate::live_sync::actions::on_session_effort_changed(store);
    });
    when(resource == "provider" && op == "set_worker_effort", || {
        let eff_raw = arg1.trim().to_ascii_lowercase();
        let eff = mux2_lazy(
            eff_raw == "default" || eff_raw == "inherit",
            String::new,
            || eff_raw.clone(),
        );
        let scope = store.resolve_active_provider_scope();
        let is_project = matches!(
            scope,
            crate::store::UiV2ProviderScope::Project
                | crate::store::UiV2ProviderScope::ProjectTechMaster
        );
        when(is_project, || {
            let ov = store
                .project_provider_overrides
                .entry(store.active_project_id.clone())
                .or_default();
            let slot = ov
                .subagent_defaults
                .entry("worker".to_string())
                .or_default();
            slot.effort = eff.clone();
        });
        when(!is_project, || {
            let slot = store.role_routing.entry("worker".to_string()).or_default();
            slot.effort = eff.clone();
        });
        store.composer_effort_open = false;
        store.sync_active_provider_model_from_scope();
        let disp = crate::micro_chips::resolve_v2_effort_display(&eff);
        store.remote_flags.status_notice =
            Some(format!("Spawn Worker 思考深度已设为：{}", disp.full_label));
        crate::live_sync::actions::on_worker_effort_changed(store);
    });
    when(resource == "provider" && op == "set_scoped_route", || {
        let scope = mux2_lazy(
            target_id.trim().is_empty(),
            || "global",
            || target_id.trim(),
        );
        let role = arg1.trim();
        let field_kind = arg2.trim();
        let val = arg3.trim();
        let is_project_scope = scope != "global" && scope != "ceo";
        let is_ceo_scope = scope == "ceo";
        let apply_field = |slot: &mut RoleRoutingSlot| {
            when(field_kind == "model", || {
                let mut parts = val.splitn(2, '|');
                slot.provider = parts.next().unwrap_or("").trim().to_string();
                slot.model = parts.next().unwrap_or("").trim().to_string();
            });
            when(field_kind == "effort", || {
                slot.effort = val.to_string();
            });
            when(field_kind == "fallback", || {
                when(val == "disabled", || {
                    slot.failover_strategy = "disabled".to_string();
                    slot.fallback_provider.clear();
                    slot.fallback_model.clear();
                });
                when(val == "none" || val.is_empty(), || {
                    slot.failover_strategy.clear();
                    slot.fallback_provider.clear();
                    slot.fallback_model.clear();
                });
                when(val != "disabled" && val != "none" && !val.is_empty(), || {
                    let mut parts = val.splitn(2, '|');
                    let fb_p = parts.next().unwrap_or("").trim();
                    let fb_m = parts.next().unwrap_or("").trim();
                    slot.failover_strategy = mux2_lazy(
                        fb_p.is_empty(),
                        String::new,
                        || "on_failure".to_string(),
                    );
                    slot.fallback_provider = fb_p.to_string();
                    slot.fallback_model = fb_m.to_string();
                });
            });
        };

        let mut extra = String::new();
        when(is_project_scope, || {
            let ov = store
                .project_provider_overrides
                .entry(scope.to_string())
                .or_default();
            let is_default_role = role == "default";
            when(is_default_role && field_kind == "model", || {
                let mut parts = val.splitn(2, '|');
                ov.default_provider = parts.next().unwrap_or("").trim().to_string();
                ov.default_model = parts.next().unwrap_or("").trim().to_string();
            });
            when(is_default_role && field_kind == "fallback", || {
                when(val == "disabled", || {
                    ov.default_failover_strategy = "disabled".to_string();
                    ov.default_fallback_provider.clear();
                    ov.default_fallback_model.clear();
                });
                when(val == "none" || val.is_empty(), || {
                    ov.default_failover_strategy.clear();
                    ov.default_fallback_provider.clear();
                    ov.default_fallback_model.clear();
                });
                when(val != "disabled" && val != "none" && !val.is_empty(), || {
                    let mut parts = val.splitn(2, '|');
                    let fb_p = parts.next().unwrap_or("").trim();
                    let fb_m = parts.next().unwrap_or("").trim();
                    ov.default_failover_strategy = mux2_lazy(
                        fb_p.is_empty(),
                        String::new,
                        || "on_failure".to_string(),
                    );
                    ov.default_fallback_provider = fb_p.to_string();
                    ov.default_fallback_model = fb_m.to_string();
                });
            });
            when(!is_default_role && !role.is_empty(), || {
                let slot = ov.subagent_defaults.entry(role.to_string()).or_default();
                apply_field(slot);
            });
            let sub_json = serialize_role_routing_map(&ov.subagent_defaults);
            let mut s = format!(
                "\"projectId\":{},\"defaultFallbackProvider\":{},\"defaultFallbackModel\":{},\"defaultFailoverStrategy\":{},\"subagentDefaults\":{sub_json}",
                q(scope),
                q(&ov.default_fallback_provider),
                q(&ov.default_fallback_model),
                q(&ov.default_failover_strategy),
            );
            when(!ov.default_provider.is_empty(), || {
                s.push_str(&format!(",\"defaultProvider\":{}", q(&ov.default_provider)));
            });
            when(!ov.default_model.is_empty(), || {
                s.push_str(&format!(",\"defaultModel\":{}", q(&ov.default_model)));
            });
            extra = s;
        });
        when(is_ceo_scope, || {
            let slot = store.role_routing.entry("ceo".to_string()).or_default();
            apply_field(slot);
            let sub_json = serialize_role_routing_map(&store.role_routing);
            let mut s = format!(
                "\"routingScope\":\"ceo\",\"defaultFallbackProvider\":{},\"defaultFallbackModel\":{},\"subagentDefaults\":{sub_json}",
                q(&store.default_fallback_provider),
                q(&store.default_fallback_model),
            );
            when(!store.default_provider_id.is_empty(), || {
                s.push_str(&format!(
                    ",\"defaultProvider\":{}",
                    q(&store.default_provider_id)
                ));
            });
            when(!store.default_model_id.is_empty(), || {
                s.push_str(&format!(",\"defaultModel\":{}", q(&store.default_model_id)));
            });
            extra = s;
        });
        when(!is_project_scope && !is_ceo_scope, || {
            let is_default_role = role == "default";
            when(is_default_role && field_kind == "model", || {
                let mut parts = val.splitn(2, '|');
                store.default_provider_id = parts.next().unwrap_or("").trim().to_string();
                store.default_model_id = parts.next().unwrap_or("").trim().to_string();
            });
            when(is_default_role && field_kind == "fallback", || {
                when(val == "disabled" || val == "none" || val.is_empty(), || {
                    store.default_fallback_provider.clear();
                    store.default_fallback_model.clear();
                });
                when(val != "disabled" && val != "none" && !val.is_empty(), || {
                    let mut parts = val.splitn(2, '|');
                    store.default_fallback_provider =
                        parts.next().unwrap_or("").trim().to_string();
                    store.default_fallback_model = parts.next().unwrap_or("").trim().to_string();
                });
            });
            when(!is_default_role && !role.is_empty(), || {
                let slot = store.role_routing.entry(role.to_string()).or_default();
                apply_field(slot);
            });
            let sub_json = serialize_role_routing_map(&store.role_routing);
            let mut s = format!(
                "\"defaultFallbackProvider\":{},\"defaultFallbackModel\":{},\"subagentDefaults\":{sub_json}",
                q(&store.default_fallback_provider),
                q(&store.default_fallback_model),
            );
            when(!store.default_provider_id.is_empty(), || {
                s.push_str(&format!(
                    ",\"defaultProvider\":{}",
                    q(&store.default_provider_id)
                ));
            });
            when(!store.default_model_id.is_empty(), || {
                s.push_str(&format!(",\"defaultModel\":{}", q(&store.default_model_id)));
            });
            extra = s;
        });
        store.provider_ui_open_cell = None;
        store.sync_active_provider_model_from_scope();
        notify_push_op(
            store,
            format!("已自动保存 {scope} · {role}"),
            "op:provider.set_defaults",
            "provider",
            "defaults",
            "set_defaults",
            &extra,
        );
    });
    when(resource == "provider" && op == "set_defaults", || {
        let (pid, model) = (target_id.trim(), arg1.trim());
        store.default_provider_id = pid.to_string();
        let found = store.provider_pool.iter().find(|x| x.id == pid).cloned();
        let has_found = found.is_some();
        on_some(found, |p| {
            store.provider_model.active_provider = p.label.clone();
            let model_pick = mux_opt_lazy(
                (!model.is_empty()).then(|| model.to_string()),
                |m| m,
                || p.models.first().cloned().unwrap_or_default(),
            );
            when(!model_pick.is_empty(), || {
                store.provider_model.active_model = model_pick.clone();
                store.default_model_id = model_pick.clone();
            });
        });
        when(!has_found && !pid.is_empty(), || {
            store.provider_model.active_provider = pid.to_string();
            when(!model.is_empty(), || {
                store.provider_model.active_model = model.to_string();
                store.default_model_id = model.to_string();
            });
        });
        let eff_m = mux2_lazy(
            !model.is_empty(),
            || model.to_string(),
            || {
                mux2_lazy(
                    store.provider_model.active_model == "加载中...",
                    String::new,
                    || store.provider_model.active_model.clone(),
                )
            },
        );
        store.remote_flags.status_notice = Some(mux2_lazy(
            eff_m.is_empty(),
            || format!("已切换全局默认路由至 `{pid}`"),
            || format!("已切换全局默认路由至 `{pid}` ({eff_m})"),
        ));
        on_provider_defaults_changed(store, pid, &eff_m);
    });
    when(resource == "provider" && op == "upsert", || {
        on_some(
            serde_json::from_str::<Value>(arg1.trim())
                .ok()
                .and_then(value_into_object),
            |mut map| {
                let resolved_id = map
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| target_id.trim().to_string());
                when(!resolved_id.is_empty(), || {
                    map.remove("op");
                    map.insert("id".to_string(), Value::String(resolved_id.clone()));
                    when(!map.contains_key("maxTokens"), || {
                        map.insert("maxTokens".to_string(), Value::Number(32768u64.into()));
                    });
                    when(!map.contains_key("enabled"), || {
                        map.insert("enabled".to_string(), Value::Bool(true));
                    });
                    let mut extra = String::with_capacity(256);
                    for (idx, (k, v)) in map.iter().enumerate() {
                        when(idx > 0, || {
                            extra.push(',');
                        });
                        extra.push_str(&q(k));
                        extra.push(':');
                        write_json_value_no_float(v, &mut extra);
                    }
                    notify_push_op(
                        store,
                        format!("正在保存 Provider `{resolved_id}` 配置..."),
                        "op:provider.upsert",
                        "provider",
                        &resolved_id,
                        "upsert",
                        &extra,
                    );
                });
            },
        );
    });
    when(resource == "provider" && op == "delete", || {
        let pid = target_id.trim();
        when(!pid.is_empty(), || {
            store.provider_pool.retain(|p| p.id != pid);
            notify_push_op(
                store,
                format!("已从 Provider 池移除 `{pid}`"),
                "op:provider.delete",
                "provider",
                pid,
                "delete",
                &format!("\"id\":{}", q(pid)),
            );
        });
    });
    when(resource == "provider" && op == "discover_models", || {
        let pid = target_id.trim();
        when(!pid.is_empty(), || {
            let kind = resolve_provider_kind(store, pid, arg1);
            notify_push_op(
                store,
                format!("正在拉取并保存 `{pid}` 的模型列表..."),
                "op:provider.discover_models",
                "provider",
                "pool",
                "discover_models",
                &format!("\"id\":{},\"kind\":{},\"persist\":true", q(pid), q(&kind)),
            );
        });
    });
    when(resource == "provider" && op == "probe", || {
        let pid = target_id.trim();
        when(!pid.is_empty(), || {
            let kind = resolve_provider_kind(store, pid, arg1);
            let model_extra = mux2_lazy(
                !arg2.trim().is_empty(),
                || format!(",\"model\":{}", q(arg2.trim())),
                String::new,
            );
            notify_push_op(
                store,
                format!("正在对 Provider `{pid}` 执行单点探针校验..."),
                "op:provider.probe",
                "provider",
                "pool",
                "probe",
                &format!("\"id\":{},\"kind\":{}{model_extra}", q(pid), q(&kind)),
            );
        });
    });
    when(
        resource == "provider"
            && matches!(op, "oauth_start" | "oauth_import_local" | "oauth_disconnect"),
        || {
            let pid = mux2_lazy(
                target_id.trim().is_empty(),
                || "codex-main",
                || target_id.trim(),
            );
            notify_push_op(
                store,
                format!("正在对 `{pid}` 执行 `{op}`..."),
                &format!("op:provider.{op}"),
                "provider",
                pid,
                op,
                &format!("\"providerId\":{}", q(pid)),
            );
        },
    );
    when(resource == "provider" && op == "set_role_route", || {
        let (role, prov, model) = (target_id.trim(), arg1.trim(), arg2.trim());
        let failover = mux2_lazy(arg3.trim() == "disabled", || "disabled", || "on_failure");
        when(!role.is_empty() && !prov.is_empty(), || {
            let is_proj_override = store.provider_model.project_override_enabled
                && !store.active_project_id.is_empty()
                && store.active_project_id != "global";
            let slot = RoleRoutingSlot {
                provider: prov.to_string(),
                model: model.to_string(),
                effort: String::new(),
                failover_strategy: failover.to_string(),
                fallback_provider: String::new(),
                fallback_model: String::new(),
            };
            let slot_for_proj = slot.clone();
            let slot_for_global = slot;
            let mut extra = String::new();
            when(is_proj_override, || {
                let entry = store
                    .project_provider_overrides
                    .entry(store.active_project_id.clone())
                    .or_default();
                entry
                    .subagent_defaults
                    .insert(role.to_string(), slot_for_proj);
                let sub_json = serialize_role_routing_map(&entry.subagent_defaults);
                let mut s = format!(
                    "\"subagentDefaults\":{sub_json},\"projectId\":{}",
                    q(&store.active_project_id)
                );
                when(!entry.default_provider.is_empty(), || {
                    s.push_str(&format!(
                        ",\"defaultProvider\":{}",
                        q(&entry.default_provider)
                    ));
                });
                when(!entry.default_model.is_empty(), || {
                    s.push_str(&format!(",\"defaultModel\":{}", q(&entry.default_model)));
                });
                extra = s;
            });
            when(!is_proj_override, || {
                store.role_routing.insert(role.to_string(), slot_for_global);
                let sub_json = serialize_role_routing_map(&store.role_routing);
                let mut s = format!("\"subagentDefaults\":{sub_json}");
                when(!store.default_provider_id.is_empty(), || {
                    s.push_str(&format!(
                        ",\"defaultProvider\":{}",
                        q(&store.default_provider_id)
                    ));
                });
                when(!store.default_model_id.is_empty(), || {
                    s.push_str(&format!(
                        ",\"defaultModel\":{}",
                        q(&store.default_model_id)
                    ));
                });
                extra = s;
            });
            let notice = format!(
                "已更新角色 `{role}` 路由：{prov} / {} ({})",
                mux2_lazy(model.is_empty(), || "默认模型", || model),
                mux2_lazy(failover == "disabled", || "禁止回退", || "故障回退")
            );
            notify_push_op(
                store,
                notice,
                "op:provider.set_defaults",
                "provider",
                "defaults",
                "set_defaults",
                &extra,
            );
        });
    });
    when(
        resource == "provider" && op == "clear_project_override",
        || {
            let pid = mux2_lazy(
                target_id.trim().is_empty(),
                || store.active_project_id.clone(),
                || target_id.trim().to_string(),
            );
            store.project_provider_overrides.remove(&pid);
            store.sync_active_provider_model_from_scope();
            store.remote_flags.status_notice =
                Some(format!("已清除项目 `{pid}` 的独立模型覆盖，恢复跟随全局路由"));
            when(!pid.is_empty() && store.live_sync_enabled, || {
                let prefix = format!("{pid}:");
                let ak = mux2_lazy(
                    store.active_agent_key.starts_with(&prefix),
                    || store.active_agent_key.clone(),
                    || format!("{pid}:explicit"),
                );
                push_op_json(
                    store,
                    "op:provider.set_defaults",
                    "provider",
                    "defaults",
                    "set_defaults",
                    &format!(
                        "\"projectId\":{},\"clearProjectOverride\":true,\"syncOpenSessionAgentKey\":{}",
                        q(&pid),
                        q(&ak)
                    ),
                );
            });
        },
    );
    when(resource == "provider" && op == "health_probe", || {
        notify_push_op(
            store,
            "已向守护进程发起全部 Provider 实时探活...",
            "op:provider.health_probe",
            "provider",
            "all",
            "health_probe",
            "",
        );
    });
    when(resource == "qqbot" && op == "pair_code", || {
        notify_push_op(
            store,
            "正在生成 QQ Bot 一次性绑定配对码...",
            "op:qqbot.pair_code",
            "qqbot",
            "global",
            "pair_code",
            "",
        );
    });
    when(resource == "plugin" && op == "set_auto_evolve", || {
        let next = !store.rsi_auto_evolve_enabled;
        store.rsi_auto_evolve_enabled = next;
        let msg = mux2_lazy(
            next,
            || "已开启每日自主进化巡检",
            || "已暂停每日自主进化巡检",
        );
        notify_push_op(
            store,
            msg,
            "op:plugin.set_auto_evolve",
            "plugin",
            "global",
            "set_auto_evolve",
            &format!("\"enabled\":{next}"),
        );
    });
    when(resource == "plugin" && op == "promote", || {
        let pid = target_id.trim();
        let ver = arg1.trim();
        when(!pid.is_empty() && !ver.is_empty(), || {
            notify_push_op(
                store,
                format!("正在批准热切插件 `{pid}` -> `{ver}`..."),
                "op:plugin.promote",
                "plugin",
                pid,
                "promote",
                &format!(
                    "\"pluginId\":{},\"version\":{},\"humanConfirmed\":true",
                    q(pid),
                    q(ver)
                ),
            );
        });
    });
    when(resource == "plugin" && op == "rollback", || {
        let pid = target_id.trim();
        when(!pid.is_empty(), || {
            notify_push_op(
                store,
                format!("正在回滚插件 `{pid}` 至 LKG 版本..."),
                "op:plugin.rollback",
                "plugin",
                pid,
                "rollback",
                &format!("\"pluginId\":{},\"reason\":\"human_ui_rollback\"", q(pid)),
            );
        });
    });
    when(resource == "runtime" && op == "set_self_source_repo", || {
        let raw_path = mux2_lazy(
            arg1.trim().is_empty(),
            || {
                let tid = target_id.trim();
                mux2_lazy(
                    tid == "global" || tid == "local",
                    || "",
                    || tid,
                )
            },
            || arg1.trim(),
        );
        when(!raw_path.is_empty(), || {
            store.self_source_repo_path = Some(raw_path.to_string());
            notify_push_op(
                store,
                format!("正在绑定源码项目仓库：{raw_path}"),
                "op:runtime.set_self_source_repo",
                "runtime",
                "global",
                "set_self_source_repo",
                &format!("\"selfSourceRepoPath\":{}", q(raw_path)),
            );
        });
    });
    when(resource == "runtime" && op == "set_bedrock_tunables", || {
        let raw = arg1.trim();
        let parsed_obj = serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|v| {
                let inner = v
                    .get("tunables")
                    .filter(|t| t.is_object())
                    .cloned()
                    .unwrap_or(v);
                inner.is_object().then_some(inner)
            });
        let has_obj = parsed_obj.is_some();
        on_some(parsed_obj, |tunables_val| {
            on_ok(serde_json::to_string_pretty(&tunables_val), |pretty| {
                store.bedrock_tunables_json = pretty;
            });
            on_ok(serde_json::to_string(&tunables_val), |compact| {
                notify_push_op(
                    store,
                    "正在热更新基座参数（免重启生效）...",
                    "op:runtime.set_bedrock_tunables",
                    "runtime",
                    "global",
                    "set_bedrock_tunables",
                    &format!("\"tunables\":{compact}"),
                );
            });
        });
        when(!has_obj, || {
            store.remote_flags.status_notice =
                Some("基座参数 JSON 格式无效（需要 JSON 对象）".to_string());
        });
    });
    when(resource == "runtime" && op == "reload_settings", || {
        notify_push_op(
            store,
            "正在从磁盘 runtime-settings.json 热重载配置...",
            "op:runtime.reload_settings",
            "runtime",
            "global",
            "reload_settings",
            "",
        );
    });
    when(resource == "runtime" && op == "refresh_bedrock", || {
        store.remote_flags.status_notice =
            Some("正在刷新基座健康快照与可配置参数...".to_string());
        when(store.live_sync_enabled, || {
            push_get_effect(store, "bedrock_health", "api/query/bedrock/health");
            push_get_effect(
                store,
                "bedrock_tunables",
                "api/query/runtime/bedrock_tunables",
            );
        });
    });
    when(resource == "upgrade_ui" && op == "toggle_auto_promote", || {
        let req_id = target_id.trim();
        when(!req_id.is_empty(), || {
            let current = store
                .upgrade_auto_promote_draft
                .get(req_id)
                .copied()
                .or_else(|| {
                    store
                        .upgrade_inbox
                        .iter()
                        .find(|it| it.request_id == req_id)
                        .map(|it| it.auto_promote_low_risk)
                })
                .unwrap_or(false);
            store
                .upgrade_auto_promote_draft
                .insert(req_id.to_string(), !current);
        });
    });
    when(resource == "upgrade" && op == "approve", || {
        let req_id = target_id.trim();
        when(!req_id.is_empty(), || {
            let is_low_risk = store
                .upgrade_inbox
                .iter()
                .find(|it| it.request_id == req_id)
                .map(|it| it.category == "low_risk_plugin")
                .unwrap_or(true);
            let explicit_flag = pipeline_runtime::operators::mux::priority_mux(
                [
                    (matches!(arg1.trim(), "true" | "1"), Some(true)),
                    (matches!(arg1.trim(), "false" | "0"), Some(false)),
                ],
                None,
            );
            let draft_flag = store
                .upgrade_auto_promote_draft
                .get(req_id)
                .copied()
                .unwrap_or(false);
            let auto_promote = is_low_risk && explicit_flag.unwrap_or(draft_flag);
            on_some(
                store
                    .upgrade_inbox
                    .iter_mut()
                    .find(|it| it.request_id == req_id),
                |item| {
                    crate::ops::task_fsm_gate_op::set_ui_optimistic_status(&mut item.status, "approved");
                    item.auto_promote_low_risk = auto_promote;
                },
            );
            store.upgrade_auto_promote_draft.remove(req_id);
            notify_push_op(
                store,
                format!("已批准升级请求 `{req_id}` 动工..."),
                "op:upgrade.approve",
                "upgrade",
                req_id,
                "approve",
                &format!(
                    "\"requestId\":{},\"autoPromoteLowRisk\":{}",
                    q(req_id),
                    mux2_lazy(auto_promote, || "true", || "false"),
                ),
            );
        });
    });
    when(resource == "upgrade" && op == "reject", || {
        let req_id = target_id.trim();
        let reason = arg1.trim();
        when(!req_id.is_empty(), || {
            on_some(
                store
                    .upgrade_inbox
                    .iter_mut()
                    .find(|it| it.request_id == req_id),
                |item| {
                    crate::ops::task_fsm_gate_op::set_ui_optimistic_status(&mut item.status, "rejected");
                    when(!reason.is_empty(), || {
                        item.reject_reason = Some(reason.to_string());
                    });
                },
            );
            store.upgrade_auto_promote_draft.remove(req_id);
            let mut extra = format!("\"requestId\":{}", q(req_id));
            when(!reason.is_empty(), || {
                extra.push_str(&format!(",\"reason\":{}", q(reason)));
            });
            notify_push_op(
                store,
                format!("已拒绝升级请求 `{req_id}`"),
                "op:upgrade.reject",
                "upgrade",
                req_id,
                "reject",
                &extra,
            );
        });
    });
    when(resource == "vault" && op == "save", || {
        let (dk, user, pw) = (target_id.trim(), arg1.trim(), arg2);
        let kind = mux2_lazy(arg3.is_empty(), || "login", || arg3);
        when(!dk.is_empty() && !pw.is_empty(), || {
            let mut extra = format!("\"label\":{}", q(dk));
            when(!user.is_empty(), || {
                extra.push_str(&format!(",\"username\":{}", q(user)));
            });
            when(kind == "sudo" || kind == "login", || {
                extra.push_str(&format!(",\"sudoPassword\":{}", q(pw)));
            });
            when(kind == "ssh" || kind == "login", || {
                extra.push_str(&format!(",\"sshPassword\":{}", q(pw)));
            });
            notify_push_op(
                store,
                format!("已加密保存 `{dk}` 凭证至本机 0600 密码保险箱"),
                "op:vault.save",
                "vault",
                dk,
                "save",
                &extra,
            );
        });
    });
    when(resource == "vault" && op == "delete", || {
        store.vault_entries.retain(|v| v.device_key != target_id);
        notify_push_op(
            store,
            format!("已从本机保险箱删除 `{target_id}` 凭证"),
            "op:vault.delete",
            "vault",
            target_id,
            "delete",
            "",
        );
    });
    when(resource == "browser" && op == "open", || {
        let raw_url = arg1.trim();
        let target_url = mux2_lazy(raw_url.is_empty(), || "about:blank", || raw_url);
        let sid = mux2_lazy(
            store.browser_state.session_id.is_empty(),
            || "ui-v2-live".to_string(),
            || store.browser_state.session_id.clone(),
        );
        store.browser_state.session_id = sid.clone();
        store.browser_state.url = target_url.to_string();
        store.remote_flags.status_notice =
            Some(format!("正在浏览器视口会话 `{sid}` 打开 `{target_url}`..."));
        when(store.live_sync_enabled, || {
            let body = format!(
                "{{\"device\":{},\"requestId\":\"ui-v2-open\",\"sessionId\":{},\"op\":\"open\",\"url\":{}}}",
                q(&store.browser_state.device),
                q(&sid),
                q(target_url)
            );
            push_post_raw(store, "browser_op", "api/browser/op", "browser.open", body);
        });
    });
    when(resource == "browser" && op == "close", || {
        let sid = store.browser_state.session_id.clone();
        when(!sid.is_empty() && store.live_sync_enabled, || {
            let body = format!(
                "{{\"device\":{},\"requestId\":\"ui-v2-close\",\"sessionId\":{},\"op\":\"close\"}}",
                q(&store.browser_state.device),
                q(&sid)
            );
            push_post_raw(store, "browser_op", "api/browser/op", "browser.close", body);
        });
        store.browser_state.session_id.clear();
        store.browser_state.frame_data_url = None;
    });
    when(resource == "browser" && op == "takeover", || {
        let is_human = store.browser_state.control_mode == "human_control";
        let action = mux2_lazy(is_human, || "release_to_agent", || "request_takeover");
        store.browser_state.control_mode = mux2_lazy(
            is_human,
            || "agent_active".to_string(),
            || "human_control".to_string(),
        );
        when(
            !store.browser_state.session_id.is_empty() && store.live_sync_enabled,
            || {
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
            },
        );
    });
    when(resource == "browser" && op == "frame", || {
        when(store.live_sync_enabled, || {
            push_get_effect(store, "browser_nodes", "api/browser/nodes");
            queue_browser_frame_refresh(store);
        });
    });
    when(
        resource == "browser"
            && op == "click"
            && store.browser_state.control_mode == "human_control"
            && !store.browser_state.session_id.is_empty()
            && store.live_sync_enabled,
        || {
            let (x, y) = (
                arg1.parse::<u32>().unwrap_or(0),
                arg2.parse::<u32>().unwrap_or(0),
            );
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
        },
    );
    when(resource == "a11y", || {
        when(op == "status", || {
            store.remote_flags.status_notice = Some("正在刷新无障碍与 Shizuku 状态...".to_string());
            when(store.live_sync_enabled, || {
                push_get_effect(store, "a11y_status", "api/android/a11y/status");
            });
        });
        when(matches!(op, "back" | "home" | "recents"), || {
            store.mobile_exec.a11y_last_action_msg = format!("正在执行 {op}...");
            when(store.live_sync_enabled, || {
                let body = format!(
                    "{{\"action\":\"global_action\",\"globalAction\":{}}}",
                    q(op)
                );
                push_post_raw(
                    store,
                    "op:a11y.action",
                    "api/android/a11y/action",
                    "a11y.action",
                    body,
                );
            });
        });
        when(op == "screenshot", || {
            store.mobile_exec.a11y_last_action_msg = "正在截取当前屏幕...".to_string();
            when(store.live_sync_enabled, || {
                push_post_raw(
                    store,
                    "op:a11y.action",
                    "api/android/a11y/action",
                    "a11y.action",
                    "{\"action\":\"screenshot\",\"maxWidth\":720,\"quality\":75}".to_string(),
                );
            });
        });
        when(op == "launch_app", || {
            let pkg = arg1.trim();
            when(!pkg.is_empty(), || {
                store.mobile_exec.launch_pkg_input = pkg.to_string();
                store.mobile_exec.a11y_last_action_msg = format!("正在启动 {pkg}...");
                when(store.live_sync_enabled, || {
                    let body = format!(
                        "{{\"action\":\"launch_app\",\"packageName\":{}}}",
                        q(pkg)
                    );
                    push_post_raw(
                        store,
                        "op:a11y.action",
                        "api/android/a11y/action",
                        "a11y.action",
                        body,
                    );
                });
            });
        });
    });
    when(resource == "android_browser", || {
        when(op == "status", || {
            store.mobile_exec.browser_last_msg = "正在刷新本机浏览器状态...".to_string();
            when(store.live_sync_enabled, || {
                push_get_effect(
                    store,
                    "android_browser_status",
                    "api/android/browser/status",
                );
            });
        });
        when(op == "search", || {
            let query = arg1.trim();
            when(!query.is_empty(), || {
                store.mobile_exec.browser_query_input = query.to_string();
                store.mobile_exec.browser_last_msg = format!("正在搜索「{query}」...");
                when(store.live_sync_enabled, || {
                    let body = format!("{{\"query\":{}}}", q(query));
                    push_post_raw(
                        store,
                        "op:android_browser.search",
                        "api/android/browser/search",
                        "android_browser.search",
                        body,
                    );
                });
            });
        });
        when(op == "open", || {
            let url = arg1.trim();
            when(!url.is_empty(), || {
                store.mobile_exec.browser_last_msg = format!("正在打开 {url}...");
                when(store.live_sync_enabled, || {
                    let body = format!(
                        "{{\"op\":\"navigate\",\"action\":\"navigate\",\"url\":{}}}",
                        q(url)
                    );
                    push_post_raw(
                        store,
                        "op:android_browser.op",
                        "api/android/browser/op",
                        "android_browser.op",
                        body,
                    );
                });
            });
        });
    });

    // Network Node Management UI state & backend control-plane ops (Phase 1)
    when(resource == "nodes_ui", || {
        when(op == "subview", || {
            store.nodes_subview = arg1.trim().to_string();
        });
        when(op == "filter_type", || {
            store.nodes_filter_type = arg1.trim().to_string();
        });
        when(op == "filter_platform", || {
            store.nodes_filter_platform = arg1.trim().to_string();
        });
        when(op == "filter_tier", || {
            store.nodes_filter_tier = arg1.trim().to_string();
        });
        when(op == "select", || {
            let nid = arg1.trim();
            store.selected_node_id = (!nid.is_empty()).then(|| nid.to_string());
        });
        when(op == "toggle_manual_form", || {
            store.manual_node_form_open = !store.manual_node_form_open;
        });
        when(op == "refresh", || {
            when(store.live_sync_enabled, || {
                push_get_effect(store, "nodes", "api/nodes");
                push_get_effect(store, "nodes_metrics", "api/nodes/metrics");
            });
        });
    });
    when(resource == "cluster" && op == "designate_ceo", || {
        let tid = target_id.trim();
        store.node_action_notice = Some("正在指定 Active CEO...".to_string());
        when(store.live_sync_enabled, || {
            let body = format!(
                "{{\"op\":\"designate_ceo\",\"targetNodeId\":{}}}",
                q(tid)
            );
            push_post_raw(
                store,
                "op:cluster.designate_ceo",
                "api/op/cluster/global",
                "cluster.designate_ceo",
                body,
            );
        });
    });
    when(resource == "node" && op == "archive", || {
        let tid = target_id.trim();
        let archived = arg1.trim() != "false";
        when(!tid.is_empty() && store.live_sync_enabled, || {
            let enc = urlencode_component(tid);
            let body = format!(
                "{{\"op\":\"archive\",\"nodeId\":{},\"archived\":{}}}",
                q(tid),
                archived
            );
            push_post_raw(
                store,
                "op:node.archive",
                &format!("api/op/node/{enc}"),
                "node.archive",
                body,
            );
        });
    });
    when(resource == "node" && op == "update_override", || {
        let tid = target_id.trim();
        when(!tid.is_empty() && store.live_sync_enabled, || {
            let enc = urlencode_component(tid);
            let raw = arg1.trim();
            let body = mux::mux2_owned(
                raw.starts_with('{'),
                raw.to_string(),
                format!("{{\"op\":\"update_override\",\"nodeId\":{}}}", q(tid)),
            );
            push_post_raw(
                store,
                "op:node.update_override",
                &format!("api/op/node/{enc}"),
                "node.update_override",
                body,
            );
        });
    });
    when(resource == "node" && op == "register_manual", || {
        when(store.live_sync_enabled, || {
            let raw = arg1.trim();
            when(raw.starts_with('{'), || {
                push_post_raw(
                    store,
                    "op:node.register_manual",
                    "api/op/node/global",
                    "node.register_manual",
                    raw.to_string(),
                );
            });
        });
    });
    when(resource == "storage" && op == "set_default", || {
        let scope = mux::mux2(arg1.trim().is_empty(), "global", arg1.trim());
        let pid = arg2.trim();
        let tid = target_id.trim();
        when(store.live_sync_enabled, || {
            let node_json = mux::mux2_owned(tid.is_empty(), "null".to_string(), q(tid));
            let body = format!(
                "{{\"op\":\"set_default\",\"scope\":{},\"projectId\":{},\"nodeId\":{}}}",
                q(scope),
                q(pid),
                node_json
            );
            push_post_raw(
                store,
                "op:storage.set_default",
                "api/op/storage/global",
                "storage.set_default",
                body,
            );
        });
    });
    when(resource == "storage" && op == "probe_node", || {
        let tid = target_id.trim();
        when(!tid.is_empty() && store.live_sync_enabled, || {
            let enc = urlencode_component(tid);
            let body = format!("{{\"op\":\"probe_node\",\"nodeId\":{}}}", q(tid));
            push_post_raw(
                store,
                "op:storage.probe_node",
                &format!("api/op/storage/{enc}"),
                "storage.probe_node",
                body,
            );
        });
    });
}
