// @chip:circuit-pure
use super::*;
use ha_types::circuit_ops::{mux2_lazy, mux_opt_lazy, on_ok, on_some, when};

pub(crate) fn hydrate_mcp_servers(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val
        .get("servers")
        .and_then(Value::as_array)
        .or_else(|| val.as_array())
    else {
        return;
    };
    let mut rows = Vec::with_capacity(arr.len());
    for s in arr {
        let Some(name) = str_or(s, "name", "id") else {
            continue;
        };
        let enabled = s.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let transport = str_or(s, "transport", "kind")
            .unwrap_or("stdio")
            .to_string();
        let command = str_or(s, "command", "cmd").unwrap_or("").to_string();
        let args = s
            .get("args")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let url = str_or(s, "url", "endpoint").unwrap_or("").to_string();
        let description = str_or(s, "description", "summary")
            .unwrap_or("")
            .to_string();
        let connected = s.get("connected").and_then(Value::as_bool).unwrap_or(false);
        let cached_tool_count = s
            .get("cachedToolCount")
            .or_else(|| s.get("toolCount"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0);
        let last_error = str_or(s, "lastError", "error").map(str::to_string);
        rows.push(McpServerRow {
            name: name.to_string(),
            enabled,
            transport,
            command,
            args,
            url,
            description,
            connected,
            cached_tool_count,
            last_error,
        });
    }
    store
        .selected_mcp_servers
        .retain(|sel| rows.iter().any(|r| &r.name == sel && r.enabled));
    store.mcp_servers = rows;
}

pub(crate) fn hydrate_skills(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val
        .get("skills")
        .and_then(Value::as_array)
        .or_else(|| val.as_array())
    else {
        return;
    };
    let rows: Vec<crate::store::SlashSkillRow> = arr
        .iter()
        .filter_map(|s| {
            let name = str_or(s, "name", "id")?.trim();
            let user_invocable = s
                .get("userInvocable")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            (user_invocable && !name.is_empty()).then(|| crate::store::SlashSkillRow {
                name: name.to_string(),
                scope: str_or(s, "scope", "source").unwrap_or("global").to_string(),
                description: str_or(s, "description", "summary").unwrap_or("").to_string(),
                disable_model_invocation: s
                    .get("disableModelInvocation")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                user_invocable,
            })
        })
        .collect();
    store.slash_skills = rows;
}

pub(crate) fn hydrate_mcp_candidates(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val
        .get("candidates")
        .and_then(Value::as_array)
        .or_else(|| val.as_array())
    else {
        return;
    };
    let mut rows = Vec::with_capacity(arr.len());
    for c in arr {
        let Some(name) = str_or(c, "name", "id") else {
            continue;
        };
        let source_kind = str_or(c, "sourceKind", "source")
            .unwrap_or("local")
            .to_string();
        let transport = str_or(c, "transport", "kind")
            .unwrap_or("stdio")
            .to_string();
        let target_summary = mux_opt_lazy(
            str_or(c, "url", "endpoint"),
            |u| format!("HTTP · {u}"),
            || {
                mux_opt_lazy(
                    str_or(c, "command", "cmd"),
                    |cmd| format!("stdio · {cmd}"),
                    || transport.clone(),
                )
            },
        );
        let already_configured = c
            .get("alreadyConfigured")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        rows.push(McpCandidateRow {
            name: name.to_string(),
            source_kind,
            transport,
            target_summary,
            already_configured,
        });
    }
    store.mcp_candidates = rows;
}

pub(crate) fn hydrate_bugs_ledger(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val.get("bugs").and_then(Value::as_array) else {
        return;
    };
    let mut bugs = Vec::new();
    for b in arr {
        let id = b
            .get("bugId")
            .or_else(|| b.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let Some(()) = (!id.is_empty()).then_some(()) else { continue; };
        let sev = b
            .get("severity")
            .and_then(Value::as_str)
            .unwrap_or("P2")
            .to_ascii_uppercase();
        let title = b.get("title").and_then(Value::as_str).unwrap_or(id).to_string();
        let status = b.get("status").and_then(Value::as_str).unwrap_or("open");
        let source = b.get("source").and_then(Value::as_str).unwrap_or("ledger");
        bugs.push(BugLedgerItem {
            id: id.to_string(),
            severity: sev,
            title,
            source_note: format!("{source} · {status}"),
            dispatched: status != "open" && status != "reopened",
        });
    }
    store.bugs = bugs;
    store.auto_dispatch_status = val
        .get("autoDispatchStatus")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(pid, st)| {
                    (
                        pid.clone(),
                        crate::store::AutoDispatchStatusEntry {
                            enabled: st.get("enabled").and_then(Value::as_bool).unwrap_or(false),
                            in_progress_count: st
                                .get("inProgressCount")
                                .and_then(Value::as_u64)
                                .and_then(|n| u32::try_from(n).ok())
                                .unwrap_or(0),
                            configured_threshold: st
                                .get("configuredThreshold")
                                .and_then(Value::as_u64)
                                .and_then(|n| u32::try_from(n).ok())
                                .unwrap_or(0),
                            cooldown_remaining_secs: st
                                .get("cooldownRemainingSecs")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            label: st
                                .get("label")
                                .and_then(Value::as_str)
                                .unwrap_or("等待刷新")
                                .to_string(),
                        },
                    )
                })
                .collect()
        })
        .unwrap_or_default();
}

pub(crate) fn hydrate_pending_memories(store: &mut UiV2AppStore, val: &Value) {
    let arr_opt = val
        .get("items")
        .and_then(Value::as_array)
        .or_else(|| val.as_array());
    let Some(arr) = arr_opt else {
        return;
    };
    let mut mems = Vec::new();
    for m in arr {
        let id = m.get("id").and_then(Value::as_str).unwrap_or("").trim();
        let Some(()) = (!id.is_empty()).then_some(()) else { continue; };
        let scope = m.get("scope").and_then(Value::as_str).unwrap_or("memory");
        let title = m.get("title").and_then(Value::as_str).unwrap_or(id).to_string();
        let verdict = m
            .get("reviewAdvice")
            .and_then(|r| r.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or("待人工确认晋升")
            .to_string();
        mems.push(MemoryReviewItem {
            id: id.to_string(),
            scope_tag: format!("[{scope}]"),
            title,
            reviewer_verdict: verdict,
            dot: DotSemantic::Normal,
        });
    }
    store.memory_selection.clear();
    store.memory_candidates = mems;
}

pub(crate) fn hydrate_stored_memories(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val.get("items").and_then(Value::as_array) else {
        return;
    };
    let mut out = Vec::new();
    for m in arr.iter().take(25) {
        let id = str_or(m, "id", "memoryId").unwrap_or("mem");
        let scope = str_or(m, "scope", "category").unwrap_or("global");
        let title = str_or(m, "title", "content").unwrap_or(id);
        out.push((
            id.to_string(),
            scope.to_string(),
            title.chars().take(120).collect(),
        ));
    }
    store.stored_memories = out;
}

pub(crate) fn hydrate_usage_stats(store: &mut UiV2AppStore, val: &Value) {
    store.stats_loading = false;
    let Some(s) = val.get("summary") else {
        return;
    };
    let total_tok = s
        .get("totalTokens")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let in_tok = s
        .get("inputTokens")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let out_tok = s
        .get("outputTokens")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let cached_in = s
        .get("cachedInputTokens")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let calls = s.get("calls").and_then(value_as_u64_rounded).unwrap_or(0);
    let avg_lat = s
        .get("avgLatencyMs")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let hit_pct = s
        .get("cacheHitRate")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);
    let errs = s
        .get("errorCalls")
        .and_then(value_as_u64_rounded)
        .unwrap_or(0);

    let range_key = val
        .get("rangeKey")
        .and_then(Value::as_str)
        .unwrap_or(store.stats_range.as_str())
        .to_string();
    let timezone = val
        .get("timezone")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let clip_label = |raw: &str, max_chars: usize| -> String {
        let trimmed = raw.trim();
        let mut chars = trimmed.chars();
        let head: String = chars.by_ref().take(max_chars).collect();
        pipeline_runtime::operators::mux::mux2_lazy(
            chars.next().is_some(),
            head,
            |mut h| {
                h.push('…');
                h
            },
            |h| h,
        )
    };

    let mut time_series = Vec::new();
    on_some(val.get("timeSeries").and_then(Value::as_array), |tarr| {
        let start = tarr.len().saturating_sub(16);
        let slice = &tarr[start..];
        let max_tok = slice
            .iter()
            .filter_map(|p| p.get("totalTokens").and_then(value_as_u64_rounded))
            .max()
            .unwrap_or(0);
        for p in slice {
            let label = p
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let b_tok = p
                .get("totalTokens")
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            let b_calls = p.get("calls").and_then(value_as_u64_rounded).unwrap_or(0);
            let b_errs = p.get("errors").and_then(value_as_u64_rounded).unwrap_or(0);
            let height_pct = mux2_lazy(
                max_tok == 0 || b_tok == 0,
                || pipeline_runtime::operators::mux::mux2(b_calls > 0, 8u8, 4u8),
                || ((b_tok.saturating_mul(100) / max_tok).clamp(4, 100)) as u8,
            );
            time_series.push(crate::store::UsageTimeBucket {
                label,
                total_tokens: b_tok,
                tokens_label: fmt_compact_num(b_tok),
                calls: b_calls,
                errors: b_errs,
                height_pct,
            });
        }
    });

    let mut by_model_rows = Vec::new();
    on_some(val.get("byModel").and_then(Value::as_array), |marr| {
        for r in marr.iter().take(12) {
            let model = str_or(r, "model", "providerId").unwrap_or("model");
            let m_tok = r
                .get("totalTokens")
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            let m_calls = r.get("calls").and_then(value_as_u64_rounded).unwrap_or(0);
            let m_hit = r
                .get("cacheHitRate")
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            by_model_rows.push(vec![
                model.to_string(),
                format!("{m_calls} 次"),
                fmt_compact_num(m_tok),
                format!("缓存 {m_hit}%"),
            ]);
        }
    });

    let mut by_project_rows = Vec::new();
    on_some(val.get("byProject").and_then(Value::as_array), |parr| {
        for r in parr.iter().take(12) {
            let name = str_or(r, "projectName", "projectId").unwrap_or("项目");
            let p_tok = r
                .get("totalTokens")
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            let p_calls = r.get("calls").and_then(value_as_u64_rounded).unwrap_or(0);
            let p_hit = r
                .get("cacheHitRate")
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            by_project_rows.push(vec![
                clip_label(name, 22),
                format!("{p_calls} 次"),
                fmt_compact_num(p_tok),
                format!("缓存 {p_hit}%"),
            ]);
        }
    });

    let mut by_role_rows = Vec::new();
    on_some(val.get("byWorkRole").and_then(Value::as_array), |rarr| {
        for r in rarr.iter().take(12) {
            let label = str_or(r, "label", "key").unwrap_or("角色");
            let r_tok = r
                .get("totalTokens")
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            let r_calls = r.get("calls").and_then(value_as_u64_rounded).unwrap_or(0);
            let r_hit = r
                .get("cacheHitRate")
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            by_role_rows.push(vec![
                clip_label(label, 18),
                format!("{r_calls} 次"),
                fmt_compact_num(r_tok),
                format!("缓存 {r_hit}%"),
            ]);
        }
    });

    let mut by_task_rows = Vec::new();
    on_some(val.get("byTask").and_then(Value::as_array), |tarr| {
        for r in tarr.iter().take(15) {
            let title = str_or(r, "taskTitle", "taskId").unwrap_or("任务");
            let role_lbl = str_or(r, "workRoleLabel", "workRole").unwrap_or("—");
            let t_tok = r
                .get("totalTokens")
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            let t_hit = r
                .get("cacheHitRate")
                .and_then(value_as_u64_rounded)
                .unwrap_or(0);
            by_task_rows.push(vec![
                clip_label(title, 20),
                clip_label(role_lbl, 10),
                fmt_compact_num(t_tok),
                format!("缓存 {t_hit}%"),
            ]);
        }
    });

    let mut cache_anomaly_status = "healthy".to_string();
    let mut cache_anomaly_rows = Vec::new();
    on_some(val.get("cacheAnomalies").and_then(Value::as_object), |ca| {
        on_some(ca.get("status").and_then(Value::as_str), |st| {
            cache_anomaly_status = st.to_string();
        });
        on_some(ca.get("activeAlerts").and_then(Value::as_array), |alerts| {
            for a in alerts.iter().take(12) {
                let target = str_or(a, "targetLabel", "targetKey").unwrap_or("目标");
                let cur_hit = a
                    .get("currentHitRate")
                    .and_then(value_as_u64_rounded)
                    .unwrap_or(0);
                let base_opt = a.get("baselineHitRate").and_then(value_as_u64_rounded);
                let hit_desc = mux_opt_lazy(
                    base_opt,
                    |base| format!("{cur_hit}% (基线 {base}%)"),
                    || format!("{cur_hit}%"),
                );
                let sev = a.get("severity").and_then(Value::as_str).unwrap_or("warning");
                let sev_lbl = pipeline_runtime::operators::mux::mux2(
                    sev == "critical",
                    "严重",
                    "告警",
                );
                let summary = a.get("summary").and_then(Value::as_str).unwrap_or("");
                cache_anomaly_rows.push(vec![
                    clip_label(target, 18),
                    hit_desc,
                    sev_lbl.to_string(),
                    clip_label(summary, 28),
                ]);
            }
        });
    });

    store.usage_kpis = Some(UsageStatsSummary {
        range_key,
        timezone,
        total_tokens_label: format!(
            "{} (入 {} / 出 {})",
            fmt_compact_num(total_tok),
            fmt_compact_num(in_tok),
            fmt_compact_num(out_tok)
        ),
        total_tokens_short: fmt_compact_num(total_tok),
        in_out_sub: format!(
            "入 {} / 出 {}",
            fmt_compact_num(in_tok),
            fmt_compact_num(out_tok)
        ),
        calls_label: format!("{calls} 次 · 均延 {avg_lat}ms"),
        calls_short: format!("{calls} 次"),
        avg_latency_sub: format!("均延 {avg_lat}ms"),
        cache_hit_label: format!("{hit_pct}%"),
        cache_hit_sub: format!("命中 {}", fmt_compact_num(cached_in)),
        errors_label: format!("{errs} 次"),
        errors_short: format!("{errs} 次"),
        time_series,
        by_model_rows,
        by_project_rows,
        by_role_rows,
        by_task_rows,
        cache_anomaly_status,
        cache_anomaly_rows,
    });
}

pub(crate) fn hydrate_vault_list(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val.get("entries").and_then(Value::as_array) else {
        return;
    };
    let mut rows = Vec::new();
    for e in arr {
        let Some(dk) = str_or(e, "deviceKey", "id") else {
            continue;
        };
        let label = str_or(e, "label", "deviceKey").unwrap_or(dk).to_string();
        let user = str_or(e, "username", "user").unwrap_or("未填账号");
        let has_sudo = e
            .get("hasSudoPassword")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let has_ssh = e
            .get("hasSshPassword")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let kind_tag = mux2_lazy(
            has_sudo,
            || mux2_lazy(has_ssh, || "sudo + SSH", || "sudo"),
            || mux2_lazy(has_ssh, || "SSH", || "已登记"),
        );
        rows.push(VaultEntryRow {
            device_key: dk.to_string(),
            label,
            badges: format!("账号: {user} · {kind_tag}"),
        });
    }
    store.vault_entries = rows;
}

pub(crate) fn hydrate_browser_nodes(store: &mut UiV2AppStore, val: &Value) {
    on_some(str_or(val, "localDeviceId", "device"), |loc| { when(store.browser_state.device == "local" || store.browser_state.device.is_empty(), || { store.browser_state.device = loc.to_string(); }); });
    let mut node_ids = Vec::new();
    on_some(val.get("nodes").and_then(Value::as_array), |arr| { for n in arr {
            on_some(str_or(n, "deviceId", "id"), |did| { node_ids.push(did.to_string()); });
        } });
    store.browser_state.nodes = node_ids;
    when(store.browser_state.session_id.is_empty(), || { on_some(val.get("localSessions").and_then(Value::as_array), |sarr| { on_some(sarr.first(), |first| { on_some(str_or(first, "sessionId", "id"), |sid| { store.browser_state.session_id = sid.to_string();
                    on_some(str_or(first, "controlMode", "mode"), |cm| { store.browser_state.control_mode = cm.to_string(); });
                    queue_browser_frame_refresh(store); }); }); }); });
}

pub(crate) fn hydrate_browser_frame(store: &mut UiV2AppStore, val: &Value) {
    on_some(str_or(val, "controlMode", "mode"), |cm| { store.browser_state.control_mode = cm.to_string(); });
    on_some(val.get("leaseRevision").and_then(Value::as_u64), |rev| { store.browser_state.lease_revision = rev; });
    on_some(str_or(val, "url", "currentUrl"), |u| { store.browser_state.url = u.to_string(); });
    on_some(val
        .get("width")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok()), |w| { store.browser_state.width = w.max(1); });
    on_some(val
        .get("height")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok()), |h| { store.browser_state.height = h.max(1); });
    on_some(str_or(val, "dataBase64", "data"), |b64| { let mime = str_or(val, "mimeType", "mime").unwrap_or("image/jpeg");
        store.browser_state.frame_data_url = Some(format!("data:{mime};base64,{b64}")); });
}

pub(crate) fn hydrate_ota_status(store: &mut UiV2AppStore, val: &Value) {
    let current_version = str_or(val, "currentVersion", "version")
        .unwrap_or("")
        .trim()
        .to_string();
    let current_release_id = str_or(val, "currentReleaseId", "releaseId")
        .unwrap_or("")
        .trim()
        .to_string();
    on_some(str_or(val, "currentVersion", "version"), |cur| { store.remote_flags.active_daemon_version = cur.to_string(); });
    let pending = val.get("pendingRelease");
    let pending_version = pending
        .and_then(|pr| pr.get("version"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let pending_release_id = pending
        .and_then(|pr| pr.get("releaseId"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let pending_is_active = (!pending_version.is_empty() && pending_version == current_version)
        || (!pending_release_id.is_empty()
            && pending_release_id == current_release_id
            && !current_release_id.is_empty());
    let ready = val
        .get("pendingUpdateReady")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && !pending_is_active;
    when(ready, || {
        store.remote_flags.ota_staged_version = val
            .get("pendingRelease")
            .and_then(|pr| str_or(pr, "version", "releaseId"))
            .map(str::to_string);
        store.remote_flags.ota_staged_release_id = val
            .get("pendingRelease")
            .and_then(|pr| str_or(pr, "releaseId", "version"))
            .map(str::to_string);
    });
    when(!ready, || {
        store.remote_flags.ota_staged_version = None;
        store.remote_flags.ota_staged_release_id = None;
    });
    on_some(str_or(val, "lkgVersion", "previousVersion"), |lkg| { store.remote_flags.lkg_backup_version = lkg.to_string(); });
}

pub(crate) fn hydrate_safety_guard(store: &mut UiV2AppStore, val: &Value) {
    let cfg = val.get("config").unwrap_or(val);
    when(cfg.is_object(), || { store.safety_guard_raw_config = Some(cfg.clone());
        on_some(cfg
            .get("enabled")
            .or_else(|| cfg.get("enforceWorkspaceWriteFence"))
            .and_then(Value::as_bool), |en| { store.remote_flags.sandbox_fence_on = en; }); });
}

pub(crate) fn hydrate_android_storage_policy(store: &mut UiV2AppStore, val: &Value) {
    let cfg = val.get("policy").or_else(|| val.get("config")).unwrap_or(val);
    store.android_storage_policy.loaded = true;
    on_some(
        cfg.get("readOnlyByDefault")
            .or_else(|| cfg.get("externalReadOnly"))
            .and_then(Value::as_bool),
        |ro| { store.android_storage_policy.read_only_by_default = ro; },
    );
    on_some(cfg.get("rootEnabled").and_then(Value::as_bool), |root| {
        store.android_storage_policy.root_enabled = root;
    });
    on_some(
        cfg.get("permissionGranted")
            .or_else(|| val.get("permissionGranted"))
            .or_else(|| cfg.get("hasAllFilesAccess"))
            .or_else(|| val.get("allFilesAccess"))
            .and_then(Value::as_bool),
        |granted| { store.android_storage_policy.permission_granted = granted; },
    );
    on_some(
        cfg.get("downloadReadable")
            .or_else(|| val.get("downloadReadable"))
            .and_then(Value::as_bool),
        |readable| { store.android_storage_policy.download_readable = readable; },
    );
    on_some(
        cfg.get("writableAllowlist")
            .or_else(|| cfg.get("writableDirs"))
            .and_then(Value::as_array),
        |arr| {
            let dirs: Vec<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            store.android_storage_policy.writable_allowlist = dirs;
        },
    );
    on_some(
        cfg.get("mountedFolders")
            .or_else(|| val.get("mountedFolders"))
            .and_then(Value::as_array),
        |arr| {
            on_ok(serde_json::to_string(arr), |raw| {
                store.android_storage_policy.raw_mounted_folders_json = raw;
            });
        },
    );
}

fn infer_zterm_auth_mode(
    raw_mode: Option<&str>,
    daemon_available: bool,
    logged_in: bool,
) -> ZTermAuthMode {
    let mode_lc = raw_mode.unwrap_or("").trim().to_ascii_lowercase();
    let parsed_mode = crate::wire_tables::parse_zterm_auth_mode_wire(mode_lc.as_str());
    let is_explicit_relay =
        parsed_mode == Some(crate::wire_tables::ZTermAuthModeWire::StandaloneRelay);
    let is_explicit_daemon =
        parsed_mode == Some(crate::wire_tables::ZTermAuthModeWire::LocalDaemon);
    let is_explicit_out = parsed_mode == Some(crate::wire_tables::ZTermAuthModeWire::LoggedOut);
    pipeline_runtime::operators::mux::mux2(
        is_explicit_out || !logged_in,
        ZTermAuthMode::LoggedOut,
        pipeline_runtime::operators::mux::mux2(
            is_explicit_relay,
            ZTermAuthMode::StandaloneRelay,
            pipeline_runtime::operators::mux::mux2(
                is_explicit_daemon || daemon_available,
                ZTermAuthMode::Daemon,
                ZTermAuthMode::StandaloneRelay,
            ),
        ),
    )
}

pub(crate) fn sync_zterm_selected_target(state: &mut ZTermRemoteState) {
    let current = state.selected_device_id.trim().to_string();
    let existing = state
        .machines
        .iter()
        .find(|m| !current.is_empty() && m.device_id == current)
        .cloned();
    let chosen = existing
        .or_else(|| state.machines.iter().find(|m| m.online && !m.is_local).cloned())
        .or_else(|| state.machines.iter().find(|m| m.online).cloned())
        .or_else(|| state.machines.first().cloned());
    on_some(chosen.as_ref(), |m| {
        state.selected_device_id = m.device_id.clone();
        state.selected_device_name = m.device_name.clone();
    });
    when(chosen.is_none(), || {
        state.selected_device_id.clear();
        state.selected_device_name.clear();
    });
}

pub(crate) fn hydrate_zterm_status(store: &mut UiV2AppStore, val: &Value) {
    let zt = &mut store.zterm_state;
    let auth_obj = val.get("auth");
    let user_obj = auth_obj
        .and_then(|a| a.get("user"))
        .or_else(|| val.get("user"));
    zt.loaded = true;
    on_some(val.get("daemonAvailable").and_then(Value::as_bool), |da| {
        zt.daemon_available = da;
    });
    let logged_in = val
        .get("loggedIn")
        .and_then(Value::as_bool)
        .or_else(|| {
            auth_obj
                .and_then(|a| a.get("loggedIn"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(false);
    zt.logged_in = logged_in;
    on_some(
        str_or(val, "relayBaseUrl", "relayUrl")
            .or_else(|| auth_obj.and_then(|a| str_or(a, "relayBaseUrl", "relayUrl"))),
        |url| {
            zt.relay_base_url = url.trim().to_string();
        },
    );
    on_some(
        str_or(val, "username", "account")
            .or_else(|| auth_obj.and_then(|a| str_or(a, "username", "account")))
            .or_else(|| user_obj.and_then(|u| str_or(u, "username", "email"))),
        |user| {
            zt.username = user.trim().to_string();
        },
    );
    on_some(str_or(val, "deviceId", "localDeviceId"), |did| {
        zt.local_device_id = did.trim().to_string();
    });
    zt.auth_mode = infer_zterm_auth_mode(
        str_or(val, "authMode", "mode"),
        zt.daemon_available,
        zt.logged_in,
    );
    when(zt.logged_in, || {
        zt.auth_error.clear();
    });
}

pub(crate) fn hydrate_zterm_machines(store: &mut UiV2AppStore, val: &Value) {
    let zt = &mut store.zterm_state;
    zt.loaded = true;
    on_some(val.get("daemonAvailable").and_then(Value::as_bool), |da| {
        zt.daemon_available = da;
    });
    on_some(val.get("loggedIn").and_then(Value::as_bool), |li| {
        zt.logged_in = li;
    });
    on_some(str_or(val, "localDeviceId", "deviceId"), |did| {
        zt.local_device_id = did.trim().to_string();
    });
    on_some(val.get("relayBaseUrl").and_then(Value::as_str), |url| {
        when(!url.trim().is_empty(), || {
            zt.relay_base_url = url.trim().to_string();
        });
    });
    on_some(val.get("machines").and_then(Value::as_array), |arr| {
        let mut parsed = Vec::with_capacity(arr.len());
        for dev in arr {
            let Some(device_id) = str_or(dev, "deviceId", "id")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let device_name = str_or(dev, "deviceName", "name")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(device_id)
                .to_string();
            let shell_kind = str_or(dev, "shellKind", "shell")
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let platform = str_or(dev, "platform", "os")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| shell_kind.clone());
            let online = dev.get("online").and_then(Value::as_bool).unwrap_or(false);
            let is_local = dev.get("isLocal").and_then(Value::as_bool).unwrap_or(false);
            let endpoint_url = str_or(dev, "tailscaleUrl", "endpointUrl")
                .or_else(|| str_or(dev, "lanUrl", "url"))
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            parsed.push(ZTermMachineEntry {
                device_id: device_id.to_string(),
                device_name: device_name.clone(),
                platform,
                shell_kind,
                online,
                is_local,
                endpoint_url,
            });
            // Merge online ZTerm peers with real non-loopback LAN/Tailscale IPs into `store.hosts`.
            when(online && !is_local, || {
                let clean_ip = |raw: Option<&str>| -> String {
                    let s = raw.unwrap_or("").trim();
                    let h = s
                        .split("://")
                        .nth(1)
                        .unwrap_or(s)
                        .split('/')
                        .next()
                        .unwrap_or(s)
                        .split(':')
                        .next()
                        .unwrap_or("")
                        .trim();
                    pipeline_runtime::operators::mux::mux2_owned(
                        crate::micro_chips::endpoint_account::is_loopback_or_empty_host(h),
                        String::new(),
                        h.to_string(),
                    )
                };
                let lan_ip = clean_ip(
                    str_or(dev, "lanUrl", "lanIp"),
                );
                let ts_ip = clean_ip(
                    str_or(dev, "tailscaleUrl", "tailscaleIp"),
                );
                when(!lan_ip.is_empty() || !ts_ip.is_empty(), || {
                    let has_existing = store.hosts.iter().any(|h| h.host_id == device_id);
                    when(!has_existing, || {
                        store.hosts.push(crate::micro_chips::endpoint_account::DiscoveredHostNode {
                            host_id: device_id.to_string(),
                            display_name: device_name.clone(),
                            lease_role_label: "remote".to_string(),
                            tailscale_host: ts_ip.clone(),
                            lan_host: lan_ip.clone(),
                            online: true,
                            is_self: false,
                        });
                    });
                    let Some(existing) = store.hosts.iter_mut().find(|h| h.host_id == device_id) else {
                        return;
                    };
                    when(crate::micro_chips::endpoint_account::is_loopback_or_empty_host(&existing.lan_host) && !lan_ip.is_empty(), || {
                        existing.lan_host = lan_ip;
                    });
                    when(crate::micro_chips::endpoint_account::is_loopback_or_empty_host(&existing.tailscale_host) && !ts_ip.is_empty(), || {
                        existing.tailscale_host = ts_ip;
                    });
                    when(existing.display_name == existing.host_id && !device_name.is_empty(), || {
                        existing.display_name = device_name;
                    });
                });
            });
        }
        zt.machines = parsed;
        sync_zterm_selected_target(zt);
    });
    zt.auth_mode = infer_zterm_auth_mode(
        str_or(val, "authMode", "mode"),
        zt.daemon_available,
        zt.logged_in,
    );
}

pub(crate) fn hydrate_zterm_auth_result(store: &mut UiV2AppStore, val: &Value, is_logout: bool) {
    when(is_logout, || {
        let zt = &mut store.zterm_state;
        zt.logged_in = false;
        zt.username.clear();
        zt.auth_mode = ZTermAuthMode::LoggedOut;
        zt.auth_error.clear();
        zt.machines.clear();
        zt.selected_device_id.clear();
        zt.selected_device_name.clear();
        zt.last_exec = None;
        zt.exec_in_flight = false;
        store.remote_flags.status_notice = Some("已退出 ZTerm 账号".to_string());
    });
    when(!is_logout, || {
        let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(true);
        let zt = &mut store.zterm_state;
        zt.logged_in = ok;
        when(ok, || {
            zt.auth_error.clear();
            on_some(str_or(val, "relayBaseUrl", "relayUrl"), |url| {
                zt.relay_base_url = url.trim().to_string();
            });
            on_some(
                str_or(val, "username", "account").or_else(|| {
                    val.get("user")
                        .and_then(|u| str_or(u, "username", "email"))
                }),
                |u| {
                    zt.username = u.trim().to_string();
                },
            );
            zt.auth_mode = infer_zterm_auth_mode(
                str_or(val, "authMode", "mode"),
                zt.daemon_available,
                true,
            );
            store.remote_flags.status_notice = Some("ZTerm 登录成功，正在刷新机器列表...".to_string());
        });
        when(!ok, || {
            zt.auth_error = str_or(val, "error", "message")
                .unwrap_or("ZTerm 登录失败")
                .to_string();
        });
    });
    queue_zterm_hydration(store);
}

pub(crate) fn hydrate_zterm_exec_result(store: &mut UiV2AppStore, val: &Value) {
    let fallback_device = store.zterm_state.selected_device_id.clone();
    let command = store.zterm_state.last_command.clone();
    let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let device = str_or(val, "device", "deviceId")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&fallback_device)
        .to_string();
    let stdout = val
        .get("stdout")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let stderr = val
        .get("stderr")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let exit_code = val
        .get("exitCode")
        .and_then(Value::as_i64)
        .and_then(|c| i32::try_from(c).ok());
    let route_used = str_or(val, "routeUsed", "execMode")
        .or_else(|| val.get("route").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    let duration_ms = val.get("durationMs").and_then(Value::as_u64);
    let timed_out = val.get("timedOut").and_then(Value::as_bool).unwrap_or(false);
    let message = str_or(val, "message", "error").unwrap_or("").to_string();
    store.zterm_state.exec_in_flight = false;
    store.zterm_state.last_exec = Some(ZTermExecResultState {
        ok,
        device: device.clone(),
        command,
        stdout,
        stderr,
        exit_code,
        route_used,
        duration_ms,
        timed_out,
        message,
    });
    let code_lbl = mux_opt_lazy(exit_code, |c| format!("exit {c}"), || "exit ?".to_string());
    store.remote_flags.status_notice = Some(format!("远端命令已完成（{device} · {code_lbl}）"));
}

fn parse_mobile_security_mode(raw: &str) -> MobileDeviceSecurityMode {
    let lc = raw.trim().to_ascii_lowercase();
    let is_spare = crate::wire_tables::is_spare_unattended_security_mode_wire(lc.as_str());
    pipeline_runtime::operators::mux::mux2(
        is_spare,
        MobileDeviceSecurityMode::SpareUnattended,
        MobileDeviceSecurityMode::DailyDriver,
    )
}

fn normalize_vscreen_channel(raw: &str) -> String {
    let lc = raw.trim().to_ascii_lowercase();
    let known = ["root", "shizuku_adb", "accessibility", "inactive"];
    known
        .iter()
        .find(|k| **k == lc.as_str())
        .copied()
        .unwrap_or("inactive")
        .to_string()
}

fn strip_jpeg_data_url_prefix(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .find(";base64,")
        .map_or_else(|| trimmed.to_string(), |idx| trimmed[idx + 8..].trim().to_string())
}

pub(crate) fn hydrate_vscreen_security(store: &mut UiV2AppStore, val: &Value) {
    let cfg = val.get("config").unwrap_or(val);
    let vs = &mut store.vscreen_state;
    vs.loaded = true;
    on_some(cfg.get("securityMode").and_then(Value::as_str), |m| {
        vs.security_mode = parse_mobile_security_mode(m);
    });
    on_some(cfg.get("allowRemoteControl").and_then(Value::as_bool), |allow| {
        vs.allow_remote_control = allow;
    });
    on_some(cfg.get("preferredChannel").and_then(Value::as_str), |ch| {
        let trimmed = ch.trim();
        when(!trimmed.is_empty(), || {
            vs.preferred_channel = trimmed.to_string();
        });
    });
    on_some(cfg.get("extraBlockedPackages").and_then(Value::as_array), |arr| {
        vs.extra_blocked_packages = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
    });
    vs.last_error.clear();
}

pub(crate) fn hydrate_vscreen_status(store: &mut UiV2AppStore, val: &Value) {
    let vs = &mut store.vscreen_state;
    vs.loaded = true;
    on_some(val.get("channel").and_then(Value::as_str), |ch| {
        vs.channel = normalize_vscreen_channel(ch);
    });
    on_some(val.get("securityMode").and_then(Value::as_str), |m| {
        vs.security_mode = parse_mobile_security_mode(m);
    });
    on_some(val.get("display0Package").and_then(Value::as_str), |pkg| {
        vs.display0_package = pkg.trim().to_string();
    });
    on_some(val.get("conflictPaused").and_then(Value::as_bool), |paused| {
        vs.conflict_paused = paused;
    });
    on_some(str_or(val, "blockedReason", "reason"), |reason| {
        vs.blocked_reason = reason.trim().to_string();
    });
    when(val.get("blockedReason").is_some_and(Value::is_null), || {
        vs.blocked_reason.clear();
    });
    on_some(val.get("error").and_then(Value::as_str), |err| {
        vs.last_error = err.trim().to_string();
    });
    when(val.get("ok").and_then(Value::as_bool).unwrap_or(false) && val.get("error").is_none(), || {
        vs.last_error.clear();
    });
    on_some(val.get("displays").and_then(Value::as_array), |arr| {
        let mut parsed = Vec::with_capacity(arr.len());
        for d in arr {
            let Some(display_id) = d.get("displayId").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()) else {
                continue;
            };
            parsed.push(VScreenDisplayEntry {
                display_id,
                width: d.get("width").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or(0),
                height: d.get("height").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or(0),
                dpi: d.get("dpi").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or(0),
                name: d.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string(),
                package_name: d.get("packageName").and_then(Value::as_str).unwrap_or("").trim().to_string(),
            });
        }
        let still_exists = vs
            .active_display_id
            .is_some_and(|id| parsed.iter().any(|d| d.display_id == id));
        when(!still_exists, || {
            vs.active_display_id = parsed.first().map(|d| d.display_id);
        });
        vs.active_displays = parsed;
    });
}

pub(crate) fn hydrate_vscreen_op_result(store: &mut UiV2AppStore, tag: &str, val: &Value) {
    let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let decision = val.get("decision").and_then(Value::as_str).unwrap_or("").trim();
    let is_destroyed = tag == "op:vscreen.destroy" && ok;
    let vs = &mut store.vscreen_state;
    vs.in_flight = false;
    on_some(
        val.get("displayId")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok()),
        |did| {
            when(!is_destroyed, || {
                vs.active_display_id = Some(did);
            });
            when(is_destroyed && vs.active_display_id == Some(did), || {
                vs.active_display_id = None;
                vs.last_screenshot_jpeg_base64 = None;
                vs.last_package_name.clear();
                vs.last_ui_tree.clear();
            });
        },
    );
    when(is_destroyed && val.get("displayId").is_none(), || {
        vs.active_display_id = None;
        vs.last_screenshot_jpeg_base64 = None;
        vs.last_package_name.clear();
        vs.last_ui_tree.clear();
    });
    on_some(val.get("packageName").and_then(Value::as_str), |pkg| {
        vs.last_package_name = pkg.trim().to_string();
    });
    on_some(val.get("display0Package").and_then(Value::as_str), |pkg| {
        vs.display0_package = pkg.trim().to_string();
    });
    let conflict_paused = val.get("conflictPaused").and_then(Value::as_bool).unwrap_or(false);
    vs.conflict_paused = conflict_paused;
    let req_human = val.get("requiresHuman").and_then(Value::as_bool).unwrap_or(false)
        || decision == "pause_hitl";
    vs.requires_human = req_human;
    let blocked = str_or(val, "blockedReason", "reason")
        .or_else(|| {
            crate::wire_tables::is_vscreen_blocking_policy_decision(decision)
                .then_some(decision)
        })
        .unwrap_or("")
        .trim()
        .to_string();
    vs.blocked_reason = blocked.clone();
    on_some(val.get("error").and_then(Value::as_str), |err| {
        vs.last_error = err.trim().to_string();
    });
    when(ok && !conflict_paused && val.get("error").is_none(), || {
        vs.last_error.clear();
    });
    on_some(val.get("screenshotJpegBase64").and_then(Value::as_str), |raw_b64| {
        let clean = strip_jpeg_data_url_prefix(raw_b64);
        when(!clean.is_empty(), || {
            vs.last_screenshot_jpeg_base64 = Some(clean);
        });
    });
    on_some(val.get("uiTree").and_then(Value::as_str), |tree| {
        vs.last_ui_tree = tree.to_string();
    });
    let notice = pipeline_runtime::operators::mux::mux2_lazy(
        conflict_paused,
        (),
        |_| "虚拟屏与主屏 Display 0 应用冲突，已自动暂停".to_string(),
        |_| {
            pipeline_runtime::operators::mux::mux2_lazy(
                !blocked.is_empty(),
                (),
                |_| format!("虚拟屏策略提示：{blocked}"),
                |_| {
                    pipeline_runtime::operators::mux::mux2_owned(
                        ok,
                        format!("虚拟屏操作已完成（{tag}）"),
                        format!("虚拟屏操作未成功（{tag}）"),
                    )
                },
            )
        },
    );
    store.remote_flags.status_notice = Some(notice);
    when(crate::wire_tables::is_vscreen_lifecycle_op_tag(tag) && ok, || {
        queue_vscreen_hydration(store);
    });
}

pub(crate) fn hydrate_daemon_permissions(store: &mut UiV2AppStore, val: &Value) {
    store.daemon_permissions_any_needs_restart = val
        .get("anyNeedsRestart")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let Some(arr) = val.get("items").and_then(Value::as_array) else {
        return;
    };
    let mut rows = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(id) = str_or(item, "id", "key") else {
            continue;
        };
        let name = str_or(item, "name", "title").unwrap_or(id).to_string();
        let status = str_or(item, "status", "state")
            .unwrap_or("unknown")
            .to_string();
        let required = item
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let needs_restart = item
            .get("needsRestart")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let can_activate = item
            .get("canActivate")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let reason = str_or(item, "reason", "guidance")
            .unwrap_or("")
            .to_string();
        rows.push(DaemonPermissionRow {
            id: id.to_string(),
            name,
            status,
            required,
            needs_restart,
            can_activate,
            reason,
        });
    }
    store.daemon_permissions = rows;
}

pub(crate) fn hydrate_qqbot_status(store: &mut UiV2AppStore, val: &Value) {
    on_some(val
        .get("running")
        .or_else(|| val.get("connected"))
        .or_else(|| val.get("enabled"))
        .and_then(Value::as_bool), |running| { store.remote_flags.qq_gateway_on = running; });
}

pub(crate) fn hydrate_patrol_events(store: &mut UiV2AppStore, val: &Value) {
    let Some(events) = val.get("events").and_then(Value::as_array) else {
        return;
    };
    store.patrol_items.retain(|r| r.job_id.is_some());
    for ev in events.iter().take(12) {
        let src = str_or(ev, "sourceId", "kind").unwrap_or("patrol");
        let summary = str_or(ev, "summary", "title").unwrap_or("巡检事件");
        let outcome = str_or(ev, "status", "outcome").unwrap_or("ok");
        let abnormal = crate::wire_tables::is_abnormal_patrol_event_outcome(outcome);
        store.patrol_items.push(PatrolStatusRow {
            job_id: None,
            title: format!("[{src}] {summary}"),
            subtitle: str_or(ev, "createdAt", "ts").unwrap_or("").to_string(),
            dot: mux2_lazy(abnormal, || { DotSemantic::Abnormal }, || { DotSemantic::Normal }),
        });
    }
}

pub(crate) fn hydrate_agent_state(store: &mut UiV2AppStore, agent_key: &str, val: &Value) {
    let trimmed_key = agent_key.trim();
    on_some(
        val.get("tasksVersion")
            .or_else(|| val.get("tasks_version"))
            .and_then(Value::as_u64)
            .filter(|v| *v > 0 && !trimmed_key.is_empty()),
        |ver| {
            let prev = store
                .agent_state_hydrated_version
                .get(trimmed_key)
                .copied()
                .unwrap_or(0);
            store
                .agent_state_hydrated_version
                .insert(trimmed_key.to_string(), prev.max(ver));
        },
    );
    let Some(()) = (val.get("unchanged").and_then(Value::as_bool) != Some(true)).then_some(())
    else {
        return;
    };
    on_some(val.get("contextBudget"), |cb| { apply_context_budget_value(store, cb); });
    on_some(val.get("sandboxMode").and_then(Value::as_str), |sb| { store.agent_sandbox_mode = sb.to_string();
        store.provider_model.turbo_enabled = sb.eq_ignore_ascii_case("turbo"); });
    on_some(val
        .get("effectiveAllowedPaths")
        .or_else(|| val.get("allowedPaths"))
        .and_then(Value::as_array), |paths| { let list: Vec<String> = paths
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        on_some(list.first(), |first| { store.agent_primary_path = first.clone(); });
        store.allowed_paths = list; });
    on_some(val.get("tickets").and_then(Value::as_array), |tarr| { let mut tickets = Vec::new();
        for t in tarr.iter().take(30) {
            let id = str_or(t, "ticketId", "id").unwrap_or("TKT");
            let title = str_or(t, "title", "goal").unwrap_or(id);
            let status = str_or(t, "status", "stage").unwrap_or("open");
            let owner = str_or(t, "currentOwner", "agentKey").map(str::to_string);
            let tid = str_or(t, "taskId", "rootTaskId").map(str::to_string);
            let summary = str_or(t, "summary", "resolutionNote")
                .unwrap_or(status)
                .to_string();
            tickets.push(TicketLedgerRow {
                ticket_id: id.to_string(),
                title: title.to_string(),
                status: status.to_string(),
                owner_agent_key: owner,
                task_id: tid,
                summary,
            });
        }
        store.tickets = tickets; });
    on_some(val.get("tasks").and_then(Value::as_array), |tasks_arr| { for t in tasks_arr {
            on_some(project_task_snapshot_value(t), |snap| { let _merged = store.sse_store.upsert_task_snapshot(None, snap); });
        }
        recompute_project_task_counts(store); });
}

pub(crate) fn hydrate_debug_context(store: &mut UiV2AppStore, _agent_key: &str, val: &Value) {
    let view = val.get("view").unwrap_or(val);
    on_some(view.get("contextBudget"), |cb| { apply_context_budget_value(store, cb); });
    store.debug_context = crate::ops::parse_debug_context(val);
    store.context_layers = store
        .debug_context
        .task_layers
        .iter()
        .map(|l| {
            (
                format!("#{} · {}", l.order, l.layer),
                fmt_tenths_k(l.bytes / 4),
            )
        })
        .collect();

    let mut ckpts = Vec::new();
    on_some(view.get("checkpoints").and_then(Value::as_array), |arr| { for (idx, c) in arr.iter().rev().enumerate() {
            let cid = str_or(c, "checkpointId", "id").unwrap_or("ckpt");
            let summary = str_or(c, "summary", "outcome").unwrap_or("阶段存档");
            let detail = str_or(c, "detail", "createdAt").unwrap_or("");
            let turn = c.get("turnCount").and_then(Value::as_u64).unwrap_or(0);
            ckpts.push(CheckpointNodeEntry {
                ckpt_id: cid.to_string(),
                layer_label: format!("L{} · Turn #{turn} ({cid})", arr.len().saturating_sub(idx)),
                summary: summary.to_string(),
                detail: detail.chars().take(180).collect(),
                abandoned_branch: false,
                lesson_note: None,
            });
        } });
    on_some(view.get("abandonedBranches").and_then(Value::as_array), |ab_arr| { for ab in ab_arr.iter().take(4) {
            let cid = str_or(ab, "checkpointId", "id").unwrap_or("abandoned");
            let summary = str_or(ab, "summary", "reason").unwrap_or("已废弃分支");
            let lesson = str_or(ab, "lesson", "failureReason").map(str::to_string);
            ckpts.push(CheckpointNodeEntry {
                ckpt_id: cid.to_string(),
                layer_label: format!("废弃分支 · {cid}"),
                summary: summary.to_string(),
                detail: "失败路径教训已留存，防止重复踩坑".to_string(),
                abandoned_branch: true,
                lesson_note: lesson,
            });
        } });
    store.checkpoints = ckpts;
}

pub(crate) fn apply_context_budget_value(store: &mut UiV2AppStore, cb: &Value) {
    on_some(cb.get("usedTokens").and_then(Value::as_u64), |used| { store.provider_model.context_used_tokens = u32::try_from(used).unwrap_or(u32::MAX); });
    on_some(cb.get("windowTokens").and_then(Value::as_u64), |win| { store.provider_model.context_limit_tokens = u32::try_from(win).unwrap_or(262_144); });
    let sys_k = fmt_tenths_k(cb.get("systemPromptTokens").and_then(Value::as_u64).unwrap_or(0));
    let tools_k = fmt_tenths_k(cb.get("toolsTokens").and_then(Value::as_u64).unwrap_or(0));
    let ckpt_k = fmt_tenths_k(
        cb.get("checkpointsTotalTokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    );
    let live_k = fmt_tenths_k(cb.get("liveTurnTokens").and_then(Value::as_u64).unwrap_or(0));
    let used_k = fmt_tenths_k(cb.get("usedTokens").and_then(Value::as_u64).unwrap_or(0));
    let win_k = fmt_tenths_k(cb.get("windowTokens").and_then(Value::as_u64).unwrap_or(0));
    store.provider_model.context_layer_summary =
        format!("总计 {used_k} / {win_k} · 系统 {sys_k} · 工具 {tools_k} · Checkpoints {ckpt_k} · 活跃消息 {live_k}");
}

pub(crate) fn hydrate_chat_queue(store: &mut UiV2AppStore, agent_key: &str, val: &Value) {
    let Some(()) = (!(agent_key != store.active_agent_key)).then_some(()) else { return; };
    let mut queued_texts = Vec::new();
    let mut queued_entries = Vec::new();
    on_some(val.get("items").and_then(Value::as_array), |items| { for (idx, it) in items.iter().enumerate() {
            on_some(it
                .get("input")
                .or_else(|| it.get("text"))
                .and_then(Value::as_str)
                .or_else(|| it.as_str()), |txt| { let trimmed = txt.trim();
                when(!trimmed.is_empty(), || { let id = str_or(it, "id", "itemId")
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("qp-{}", idx + 1));
                    queued_texts.push(trimmed.to_string());
                    queued_entries.push(QueuedPromptEntry {
                        id,
                        text: trimmed.to_string(),
                    }); }); });
        } });
    store.queued_prompts = queued_texts;
    store.queued_prompt_items = queued_entries;
}

pub(crate) fn hydrate_sandbox_status(store: &mut UiV2AppStore, val: &Value) {
    let sb = &mut store.sandbox_state;
    sb.loaded = true;
    on_some(val.get("installed").and_then(Value::as_bool), |v| {
        sb.installed = v;
    });
    on_some(val.get("enabled").and_then(Value::as_bool), |v| {
        sb.enabled = v;
    });
    on_some(val.get("alpineVersion").and_then(Value::as_str), |v| {
        sb.alpine_version = v.trim().to_string();
    });
    on_some(val.get("shellMode").and_then(Value::as_str), |v| {
        let m = v.trim();
        when(!m.is_empty(), || {
            sb.shell_mode = m.to_string();
        });
    });
    on_some(val.get("wrapperPath").and_then(Value::as_str), |v| {
        sb.wrapper_path = v.trim().to_string();
    });
    on_some(val.get("rootfsPath").and_then(Value::as_str), |v| {
        sb.rootfs_path = v.trim().to_string();
    });
    on_some(val.get("prootAvailable").and_then(Value::as_bool), |v| {
        sb.proot_available = v;
    });
    on_some(val.get("executionMode").and_then(Value::as_str), |v| {
        sb.execution_mode = v.trim().to_string();
    });
    on_some(val.get("roEnforcement").and_then(Value::as_str), |v| {
        sb.ro_enforcement = v.trim().to_string();
    });
    on_some(
        val.get("mirrorId")
            .or_else(|| val.get("mirror_id"))
            .or_else(|| val.get("mirror"))
            .and_then(Value::as_str),
        |v| {
            sb.mirror_id = v.trim().to_string();
        },
    );
    on_some(val.get("lastError").and_then(Value::as_str), |v| {
        sb.last_error = v.trim().to_string();
    });
    on_some(val.get("bindMounts").and_then(Value::as_array), |arr| {
        let mut mounts = Vec::with_capacity(arr.len());
        for m in arr {
            let host = m.get("hostPath").and_then(Value::as_str).unwrap_or("").trim();
            let guest = m.get("guestPath").and_then(Value::as_str).unwrap_or("").trim();
            mounts.extend((!host.is_empty() && !guest.is_empty()).then(|| PRootSandboxBindMountState {
                host_path: host.to_string(),
                guest_path: guest.to_string(),
                read_only: m.get("readOnly").and_then(Value::as_bool).unwrap_or(false),
                reason: m.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_string(),
            }));
        }
        sb.bind_mounts = mounts;
    });
}

pub(crate) fn hydrate_sandbox_exec_result(store: &mut UiV2AppStore, val: &Value) {
    let sb = &mut store.sandbox_state;
    sb.exec_in_flight = false;
    let shell_mode = val
        .get("shellMode")
        .and_then(Value::as_str)
        .unwrap_or(sb.shell_mode.as_str())
        .trim()
        .to_string();
    let res = PRootSandboxExecResultState {
        ok: val.get("ok").and_then(Value::as_bool).unwrap_or(false),
        shell_mode,
        fallback: val.get("fallback").and_then(Value::as_bool).unwrap_or(false),
        command: val
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or(sb.last_command.as_str())
            .to_string(),
        stdout: val.get("stdout").and_then(Value::as_str).unwrap_or("").to_string(),
        stderr: val.get("stderr").and_then(Value::as_str).unwrap_or("").to_string(),
        exit_code: val
            .get("exitCode")
            .and_then(Value::as_i64)
            .and_then(|c| i32::try_from(c).ok()),
        duration_ms: val.get("durationMs").and_then(Value::as_u64),
        blocked_reason: val
            .get("blockedReason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        error: val.get("error").and_then(Value::as_str).unwrap_or("").to_string(),
    };
    sb.last_exec = Some(res);
}

pub(crate) fn hydrate_chat_sessions_search(store: &mut UiV2AppStore, val: &Value) {
    store.global_search_loading = false;
    let arr_opt = val
        .get("hits")
        .or_else(|| val.get("results"))
        .or_else(|| val.get("items"))
        .or_else(|| val.get("sessions"))
        .and_then(Value::as_array)
        .or_else(|| val.as_array());
    let Some(arr) = arr_opt else {
        store.global_search_hits.clear();
        return;
    };
    let mut hits = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(sid) = str_or(item, "sessionId", "session_id")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let agent_key = str_or(item, "agentKey", "agent_key")
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let project_id = str_or(item, "projectId", "project_id")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                ha_types::project_id_from_agent_key(agent_key.trim()).to_string()
            });
        let title = str_or(item, "title", "name")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(sid)
            .to_string();
        let archived = item
            .get("archived")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let has_live_task = item
            .get("hasLiveTask")
            .or_else(|| item.get("has_live_task"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let updated_at = str_or(item, "updatedAt", "updated_at")
            .unwrap_or("")
            .to_string();
        let preview = str_or(item, "preview", "lastMessagePreview")
            .or_else(|| item.get("last_message_preview").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let snippet = item
            .get("snippet")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let matched_in_body = item
            .get("matchedInBody")
            .or_else(|| item.get("matched_in_body"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        hits.push(crate::store::SessionSearchHit {
            session_id: sid.to_string(),
            agent_key,
            project_id,
            title,
            archived,
            has_live_task,
            updated_at,
            preview,
            snippet,
            matched_in_body,
        });
    }
    store.global_search_hits = hits;
}

pub(crate) fn hydrate_a11y_status(store: &mut UiV2AppStore, val: &Value) {
    let me = &mut store.mobile_exec;
    on_some(val.get("connected").and_then(Value::as_bool), |c| {
        me.a11y_connected = c;
    });
    on_some(val.get("shizukuReady").and_then(Value::as_bool), |r| {
        me.a11y_shizuku_ready = r;
    });
    on_some(val.get("foregroundPackage").and_then(Value::as_str), |pkg| {
        me.a11y_foreground_pkg = pkg.trim().to_string();
    });
    on_some(val.get("error").and_then(Value::as_str), |err| {
        me.a11y_last_action_msg = err.trim().to_string();
    });
}

pub(crate) fn hydrate_a11y_action_result(store: &mut UiV2AppStore, val: &Value) {
    let me = &mut store.mobile_exec;
    let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
    on_some(val.get("foregroundPackage").and_then(Value::as_str), |pkg| {
        let trimmed = pkg.trim();
        when(!trimmed.is_empty(), || {
            me.a11y_foreground_pkg = trimmed.to_string();
        });
    });
    on_some(
        val.get("screenshotJpegBase64")
            .or_else(|| val.get("dataBase64"))
            .or_else(|| val.get("screenshot"))
            .and_then(Value::as_str),
        |raw_b64| {
            let clean = strip_jpeg_data_url_prefix(raw_b64);
            when(!clean.is_empty(), || {
                me.a11y_screenshot_b64 = Some(clean);
            });
        },
    );
    let msg = str_or(val, "error", "blockedReason")
        .or_else(|| val.get("message").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            mux2_lazy(
                ok,
                || {
                    val.get("packageName")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(|p| format!("已启动 {p}"))
                        .unwrap_or_else(|| "操作已执行".to_string())
                },
                || "操作未成功".to_string(),
            )
        });
    me.a11y_last_action_msg = msg;
}

pub(crate) fn hydrate_android_browser_status(store: &mut UiV2AppStore, val: &Value) {
    let me = &mut store.mobile_exec;
    on_some(
        val.get("tabCount")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok()),
        |cnt| {
            me.browser_tab_count = cnt;
        },
    );
    on_some(
        str_or(val, "activeUrl", "url").map(str::trim),
        |url| {
            when(!url.is_empty(), || {
                let title = str_or(val, "activeTitle", "title").unwrap_or("").trim();
                me.browser_last_msg = mux2_lazy(
                    title.is_empty(),
                    || url.to_string(),
                    || format!("{title} · {url}"),
                );
            });
        },
    );
    on_some(val.get("error").and_then(Value::as_str), |err| {
        me.browser_last_msg = err.trim().to_string();
    });
}

pub(crate) fn hydrate_android_browser_search(store: &mut UiV2AppStore, val: &Value) {
    let me = &mut store.mobile_exec;
    let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
    on_some(val.get("results").and_then(Value::as_array), |arr| {
        let mut parsed = Vec::with_capacity(arr.len());
        for r in arr {
            let url = r
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let title = r
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(&url)
                .trim()
                .to_string();
            let snippet = r
                .get("snippet")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            when(!url.is_empty() || !title.is_empty(), || {
                parsed.push(crate::store::AndroidBrowserSearchResult {
                    title,
                    url,
                    snippet,
                });
            });
        }
        me.browser_results = parsed;
    });
    let cnt = me.browser_results.len();
    me.browser_last_msg = str_or(val, "error", "message")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            mux2_lazy(
                ok,
                || format!("已返回 {cnt} 条结果"),
                || "搜索未成功".to_string(),
            )
        });
}

pub(crate) fn hydrate_android_browser_op(store: &mut UiV2AppStore, val: &Value) {
    let me = &mut store.mobile_exec;
    let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
    on_some(
        val.get("tabCount")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok()),
        |cnt| {
            me.browser_tab_count = cnt;
        },
    );
    on_some(
        val.get("screenshotJpegBase64")
            .or_else(|| val.get("dataBase64"))
            .and_then(Value::as_str),
        |raw_b64| {
            let clean = strip_jpeg_data_url_prefix(raw_b64);
            when(!clean.is_empty(), || {
                me.browser_screenshot_b64 = Some(clean);
            });
        },
    );
    let url = str_or(val, "url", "finalUrl").unwrap_or("").trim();
    let title = val.get("title").and_then(Value::as_str).unwrap_or("").trim();
    me.browser_last_msg = str_or(val, "error", "message")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            mux2_lazy(
                ok,
                || {
                    mux2_lazy(
                        title.is_empty(),
                        || mux2_lazy(url.is_empty(), || "已打开页面".to_string(), || format!("已打开 {url}")),
                        || format!("已打开 {title}"),
                    )
                },
                || "页面操作未成功".to_string(),
            )
        });
}

pub(crate) fn hydrate_plugin_list(store: &mut UiV2AppStore, val: &Value) {
    on_some(
        val.get("rsiAutoEvolveEnabled").and_then(Value::as_bool),
        |enabled| {
            store.rsi_auto_evolve_enabled = enabled;
        },
    );
    let mut sidecar_health: std::collections::BTreeMap<(String, String), (bool, u64)> =
        std::collections::BTreeMap::new();
    on_some(val.get("runningSidecars").and_then(Value::as_array), |arr| {
        for item in arr {
            let pid = item.get("pluginId").and_then(Value::as_str).unwrap_or("");
            let ver = item.get("version").and_then(Value::as_str).unwrap_or("");
            let healthy = item.get("healthy").and_then(Value::as_bool).unwrap_or(false);
            let in_flight = item.get("inFlight").and_then(Value::as_u64).unwrap_or(0);
            when(!pid.is_empty() && !ver.is_empty(), || {
                sidecar_health.insert((pid.to_string(), ver.to_string()), (healthy, in_flight));
            });
        }
    });
    on_some(val.get("plugins").and_then(Value::as_object), |map| {
        let mut items = Vec::with_capacity(map.len());
        for (pid, entry) in map {
            let active_version = entry
                .get("activeVersion")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let health_pair = sidecar_health.get(&(pid.clone(), active_version.clone()));
            let staged_versions = entry
                .get("stagedVersions")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            items.push(crate::store::DynamicPluginItem {
                plugin_id: entry
                    .get("pluginId")
                    .and_then(Value::as_str)
                    .unwrap_or(pid.as_str())
                    .to_string(),
                kind: entry.get("kind").and_then(Value::as_str).unwrap_or("").to_string(),
                risk_tier: entry
                    .get("riskTier")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                status: entry
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("staged")
                    .to_string(),
                active_version,
                lkg_version: entry
                    .get("lkgVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                staged_versions,
                consecutive_failures: entry
                    .get("consecutiveFailures")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32,
                sidecar_healthy: health_pair.map(|p| p.0),
                in_flight: health_pair.map_or(0, |p| p.1),
            });
        }
        store.dynamic_plugins = items;
    });
}

pub(crate) fn hydrate_plugin_receipts(store: &mut UiV2AppStore, val: &Value) {
    on_some(val.get("receipts").and_then(Value::as_array), |arr| {
        let mut items = Vec::with_capacity(arr.len());
        for rec in arr {
            let det_ok = rec
                .get("deterministicChecksPassed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let e2e_ok = rec
                .get("e2eTaskPassed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let crash_count = rec.get("crashCount").and_then(Value::as_u64).unwrap_or(0) as u32;
            let error_count = rec.get("errorCount").and_then(Value::as_u64).unwrap_or(0) as u32;
            items.push(crate::store::PluginReceiptItem {
                receipt_id: rec
                    .get("receiptId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                plugin_id: rec
                    .get("pluginId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                version: rec
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                rehearsal_task_id: rec
                    .get("rehearsalTaskId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                passed: det_ok && e2e_ok && crash_count == 0 && error_count == 0,
                crash_count,
                error_count,
                latency_p95_ms: rec.get("latencyP95Ms").and_then(Value::as_u64).unwrap_or(0),
                summary: rec
                    .get("summary")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            });
        }
        store.plugin_receipts = items;
    });
}

fn parse_string_list(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn format_cordis_scope_label(val: Option<&Value>) -> String {
    let Some(scope) = val else {
        return "global".to_string();
    };
    scope
        .as_str()
        .map(str::to_string)
        .or_else(|| {
            let obj = scope.as_object()?;
            obj.get("kind")
                .and_then(Value::as_str)
                .map(|kind| {
                    let pid = obj.get("pluginId").and_then(Value::as_str).unwrap_or("");
                    let ver = obj.get("version").and_then(Value::as_str).unwrap_or("");
                    let proj = obj.get("projectId").and_then(Value::as_str).unwrap_or("");
                    (!pid.is_empty() && !ver.is_empty())
                        .then(|| format!("{kind}:{pid}:{ver}"))
                        .or_else(|| (!proj.is_empty()).then(|| format!("{kind}:{proj}")))
                        .unwrap_or_else(|| kind.to_string())
                })
                .or_else(|| {
                    obj.get("rehearsal")
                        .or_else(|| obj.get("Rehearsal"))
                        .map(|reh| {
                            let pid = reh.get("pluginId").and_then(Value::as_str).unwrap_or("");
                            let ver = reh.get("version").and_then(Value::as_str).unwrap_or("");
                            format!("rehearsal:{pid}:{ver}")
                        })
                })
                .or_else(|| {
                    obj.get("canary")
                        .or_else(|| obj.get("Canary"))
                        .map(|can| {
                            let proj = can.get("projectId").and_then(Value::as_str).unwrap_or("");
                            format!("canary:{proj}")
                        })
                })
        })
        .unwrap_or_else(|| "global".to_string())
}

fn parse_cordis_service_list(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.as_str()
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| {
                            let name = item.get("name").and_then(Value::as_str)?.trim();
                            let ver = item
                                .get("contractVersion")
                                .or_else(|| item.get("contract_version"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim();
                            (!name.is_empty()).then(|| {
                                mux2_lazy(
                                    ver.is_empty(),
                                    || name.to_string(),
                                    || format!("{name}@{ver}"),
                                )
                            })
                        })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn hydrate_upgrade_inbox(store: &mut UiV2AppStore, val: &Value) {
    on_some(
        str_or(val, "selfSourceRepoPath", "self_source_repo_path"),
        |path| {
            store.self_source_repo_path = Some(path.to_string());
        },
    );
    let arr_opt = val
        .get("items")
        .and_then(Value::as_array)
        .or_else(|| val.get("requests").and_then(Value::as_array))
        .or_else(|| val.as_array());
    let Some(arr) = arr_opt else {
        return;
    };
    let mut items = Vec::with_capacity(arr.len());
    for rec in arr {
        let request_id = rec
            .get("requestId")
            .or_else(|| rec.get("request_id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let Some(()) = (!request_id.is_empty()).then_some(()) else {
            continue;
        };
        let status = rec
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("pendingApproval")
            .trim()
            .to_string();
        let category = rec
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("high_risk_plugin")
            .trim()
            .to_string();
        let auto_promote_low_risk = rec
            .get("autoPromoteLowRisk")
            .or_else(|| rec.get("auto_promote_low_risk"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        items.push(crate::store::UpgradeInboxItemVm {
            request_id: request_id.to_string(),
            dedup_key: rec
                .get("dedupKey")
                .or_else(|| rec.get("dedup_key"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            target_plugin: rec
                .get("targetPlugin")
                .or_else(|| rec.get("target_plugin"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            category,
            summary: rec
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            desired_capability: rec
                .get("desiredCapability")
                .or_else(|| rec.get("desired_capability"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            evidence_refs: parse_string_list(
                rec.get("evidenceRefs")
                    .or_else(|| rec.get("evidence_refs")),
            ),
            reporters: parse_string_list(rec.get("reporters")),
            report_count: rec
                .get("reportCount")
                .or_else(|| rec.get("report_count"))
                .and_then(Value::as_u64)
                .unwrap_or(1) as u32,
            triage_summary: rec
                .get("triageSummary")
                .or_else(|| rec.get("triage_summary"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            status,
            auto_promote_low_risk,
            worktree_hint: rec
                .get("worktreeHint")
                .or_else(|| rec.get("worktree_hint"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            rehearsal_receipt_id: rec
                .get("rehearsalReceiptId")
                .or_else(|| rec.get("rehearsal_receipt_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            reject_reason: rec
                .get("rejectReason")
                .or_else(|| rec.get("reject_reason"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            created_at_ms: rec
                .get("createdAtMs")
                .or_else(|| rec.get("created_at_ms"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            updated_at_ms: rec
                .get("updatedAtMs")
                .or_else(|| rec.get("updated_at_ms"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            approved_at_ms: rec
                .get("approvedAtMs")
                .or_else(|| rec.get("approved_at_ms"))
                .and_then(Value::as_u64),
            decided_by: rec
                .get("decidedBy")
                .or_else(|| rec.get("decided_by"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
        });
    }
    items.sort_by(|a, b| {
        let a_pending = a.status == "pendingApproval";
        let b_pending = b.status == "pendingApproval";
        b_pending
            .cmp(&a_pending)
            .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
    });
    store
        .upgrade_auto_promote_draft
        .retain(|req_id, _| items.iter().any(|it| it.request_id == *req_id && it.status == "pendingApproval"));
    store.upgrade_inbox = items;
}

pub(crate) fn hydrate_cordis_graph(store: &mut UiV2AppStore, val: &Value) {
    let root = val.get("graph").unwrap_or(val);
    let mut fibers = Vec::new();
    on_some(root.get("fibers").and_then(Value::as_array), |arr| {
        for f in arr {
            let fiber_id = f
                .get("fiberId")
                .or_else(|| f.get("fiber_id"))
                .or_else(|| f.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let plugin_id = f
                .get("pluginId")
                .or_else(|| f.get("plugin_id"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let Some(()) = (!fiber_id.is_empty() || !plugin_id.is_empty()).then_some(()) else {
                continue;
            };
            fibers.push(crate::store::CordisFiberVm {
                fiber_id: mux2_lazy(
                    fiber_id.is_empty(),
                    || plugin_id.to_string(),
                    || fiber_id.to_string(),
                ),
                plugin_id: plugin_id.to_string(),
                version: f
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                scope: format_cordis_scope_label(f.get("scope")),
                status: f
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("pending")
                    .to_string(),
                provides: parse_cordis_service_list(f.get("provides")),
                injects: parse_cordis_service_list(f.get("injects")),
            });
        }
    });
    let mut services = Vec::new();
    on_some(root.get("services").and_then(Value::as_array), |arr| {
        for s in arr {
            let parsed = s
                .as_str()
                .map(|name| name.trim())
                .filter(|clean| !clean.is_empty())
                .map(|clean| crate::store::CordisServiceSpecVm {
                    name: clean.to_string(),
                    ..crate::store::CordisServiceSpecVm::default()
                })
                .or_else(|| {
                    let name = s.get("name").and_then(Value::as_str).unwrap_or("").trim();
                    (!name.is_empty()).then(|| crate::store::CordisServiceSpecVm {
                        name: name.to_string(),
                        contract_version: s
                            .get("contractVersion")
                            .or_else(|| s.get("contract_version"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        provider_fiber_id: s
                            .get("providerFiberId")
                            .or_else(|| s.get("provider_fiber_id"))
                            .or_else(|| s.get("provider"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        scope: format_cordis_scope_label(s.get("scope")),
                    })
                });
            on_some(parsed, |spec| services.push(spec));
        }
    });
    let scopes = root
        .get("scopes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|item| format_cordis_scope_label(Some(item)))
                .collect()
        })
        .unwrap_or_default();
    let lkg_retention = root
        .get("lkgRetention")
        .or_else(|| root.get("lkg_retention"))
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(3);
    store.cordis_graph = Some(crate::store::CordisGraphVm {
        fibers,
        services,
        scopes,
        lkg_retention,
    });
}

pub(crate) fn hydrate_bedrock_health(store: &mut UiV2AppStore, val: &Value) {
    let root = val.get("health").filter(|v| v.is_object()).unwrap_or(val);
    let has_health_fields = root.get("healthy").is_some()
        || root.get("kvCachePrefixHitRatePct").is_some()
        || root.get("kv_cache_prefix_hit_rate_pct").is_some()
        || root.get("capturedAtMs").is_some()
        || root.get("captured_at_ms").is_some();
    let Some(()) = has_health_fields.then_some(()) else {
        return;
    };
    let sealed_bedrock_version = root
        .get("sealedBedrockVersion")
        .or_else(|| root.get("sealed_bedrock_version"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let anomalies = parse_string_list(root.get("anomalies"));
    store.bedrock_health = Some(crate::store::BedrockHealthVm {
        kv_cache_prefix_hit_rate_pct: root
            .get("kvCachePrefixHitRatePct")
            .or_else(|| root.get("kv_cache_prefix_hit_rate_pct"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        compaction_trigger_count: root
            .get("compactionTriggerCount")
            .or_else(|| root.get("compaction_trigger_count"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        turn_stall_or_timeout_count: root
            .get("turnStallOrTimeoutCount")
            .or_else(|| root.get("turn_stall_or_timeout_count"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        boot_recovery_quarantine_count: root
            .get("bootRecoveryQuarantineCount")
            .or_else(|| root.get("boot_recovery_quarantine_count"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        lease_epoch_conflict_count: root
            .get("leaseEpochConflictCount")
            .or_else(|| root.get("lease_epoch_conflict_count"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        observing_plugins_count: root
            .get("observingPluginsCount")
            .or_else(|| root.get("observing_plugins_count"))
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(0),
        sealed_bedrock_version,
        healthy: root.get("healthy").and_then(Value::as_bool).unwrap_or(false),
        anomalies,
        captured_at_ms: root
            .get("capturedAtMs")
            .or_else(|| root.get("captured_at_ms"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
    });
}

pub(crate) fn hydrate_bedrock_tunables(store: &mut UiV2AppStore, val: &Value) {
    let root = val
        .get("tunables")
        .filter(|v| v.is_object())
        .or_else(|| {
            (val.get("context").is_some()
                || val.get("turnLoop").is_some()
                || val.get("turn_loop").is_some()
                || val.get("pluginHost").is_some()
                || val.get("plugin_host").is_some()
                || val.get("storageAndBoot").is_some()
                || val.get("storage_and_boot").is_some())
            .then_some(val)
        });
    on_some(root, |obj| {
        on_some(serde_json::to_string_pretty(obj).ok(), |pretty| {
            store.bedrock_tunables_json = pretty;
        });
    });
}
