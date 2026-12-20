use super::*;

/// Step 4 (`s7_watchdog_anomaly_repair_plan`): single-pass Phase 4 (`TicketHolderWatchdog`)
/// folding unattended ticket holders, busy/paused/provider-error/circuit-open checks,
/// consolidated holder wake batches, and Active CEO provider-error reports.
pub(crate) fn fold_ticket_holder_watchdog_plans(
    ctx: &WatchdogRepairContext<'_>,
    stage3: WatchdogStage3Port,
) -> Result<AdmittedWatchdogRepairPlan, String> {
    let mut body = *stage3.0;
    if !body.include_ticket_holders {
        return Ok(AdmittedWatchdogRepairPlan(Box::new(body)));
    }
    let mut scratch = None;
    let tasks = build_effective_tasks(ctx.tasks, &body.planned_closed_outcomes, &mut scratch);
    let now_secs = body.now_epoch_secs;
    let now_utc = Utc
        .timestamp_opt(now_secs, 0)
        .single()
        .unwrap_or_else(Utc::now);

    let active_parent_ticket_ids: HashSet<&str> = ctx
        .all_tickets
        .iter()
        .filter(|c| !is_ticket_terminal(c.status))
        .filter_map(|c| c.parent_ticket_id.as_deref())
        .collect();

    let mut busy_agents: HashSet<&str> = HashSet::new();
    for tid in ctx.active.iter().chain(ctx.queue.iter()) {
        if body.planned_closed_outcomes.contains_key(tid) {
            continue;
        }
        if let Some(t) = tasks.get(tid) {
            if let Some(ak) = t.agent_key.as_deref() {
                busy_agents.insert(ak);
            }
            if let Some(co) = t.current_owner.as_deref() {
                busy_agents.insert(co);
            }
        }
    }
    let mut main_waiting_agents: HashSet<&str> = HashSet::new();
    let mut provider_err_candidates: Vec<&TaskSnapshot> = Vec::new();
    for t in tasks.values() {
        if t.archived {
            continue;
        }
        if t.stage != Some(TaskStage::Closed)
            && shared_task_lifecycle_flags(t.status).is_waiting_or_paused
            && (ctx.is_shared_main_session)(t)
        {
            if let Some(ak) = t.agent_key.as_deref() {
                main_waiting_agents.insert(ak);
            }
        }
        if classify_task_status(t.status).is_provider_error_candidate {
            provider_err_candidates.push(t);
        }
    }

    let mut wake_grouped: BTreeMap<String, (String, Vec<(&TicketRecord, u8)>)> = BTreeMap::new();

    for tkt in ctx.all_tickets {
        let is_terminal = is_ticket_terminal(tkt.status);
        let has_active_parent_ticket = active_parent_ticket_ids.contains(tkt.ticket_id.as_str());
        let is_bug_bound = !tkt.bug_ids.is_empty();
        let has_live_linked_task = tkt.linked_task_id.as_deref().is_some_and(|ltid| {
            tasks.get(ltid).is_some_and(|snap| {
                !snap.archived
                    && snap.stage != Some(TaskStage::Closed)
                    && !(ctx.is_shared_main_session)(snap)
                    && shared_task_lifecycle_flags(snap.status).is_live
            })
        });
        let eligibility = appsdk_table_engine::find_rule(
            TICKET_HOLDER_CANDIDATE_ELIGIBILITY_TABLE,
            |r| {
                r.is_terminal.is_none_or(|v| v == is_terminal)
                    && r.has_active_parent_ticket
                        .is_none_or(|v| v == has_active_parent_ticket)
                    && r.is_bug_bound.is_none_or(|v| v == is_bug_bound)
                    && r.has_live_linked_task
                        .is_none_or(|v| v == has_live_linked_task)
            },
        )
        .map_err(|code| format!("TICKET_HOLDER_CANDIDATE_ELIGIBILITY_TABLE conflict: {code}"))?
        .ok_or_else(|| "TICKET_HOLDER_CANDIDATE_ELIGIBILITY_TABLE missing rule".to_string())?;
        if !eligibility.eligible {
            continue;
        }

        let raw_assignee = tkt.assignee_agent_key.trim();
        let holder = if !raw_assignee.is_empty()
            && (ctx.registered_agents.is_empty() || ctx.registered_agents.contains(raw_assignee))
        {
            raw_assignee.to_string()
        } else {
            let target_exp = default_explicit_agent_for_project(&tkt.project_id);
            if ctx.registered_agents.is_empty() || ctx.registered_agents.contains(&target_exp) {
                target_exp
            } else {
                DEFAULT_CEO_AGENT_KEY.to_string()
            }
        };

        let ref_ts_str = if !tkt.updated_at.trim().is_empty() {
            tkt.updated_at.as_str()
        } else {
            tkt.created_at.as_str()
        };
        let now_ms = now_utc.timestamp_millis().max(0) as u64;
        let age_secs = DateTime::parse_from_rfc3339(ref_ts_str)
            .map(|dt| {
                let anchor_ms = dt.with_timezone(&Utc).timestamp_millis().max(0) as u64;
                (eval_shared_time_window(now_ms, anchor_ms, 0).elapsed_ms / 1000) as i64
            })
            .unwrap_or(HOLDER_WATCHDOG_GRACE_SECS);

        let effective_wake_holder = if ConsoleAgentRole::from_agent_key(&holder)
            == ConsoleAgentRole::Implicit
        {
            if !tkt.project_id.is_empty() && !is_global_project(&tkt.project_id) {
                agent_key_for_project(&tkt.project_id, ConsoleAgentRole::Explicit)
            } else {
                DEFAULT_CEO_AGENT_KEY.to_string()
            }
        } else {
            holder.clone()
        };

        let holder_is_busy = busy_agents.contains(holder.as_str())
            || busy_agents.contains(effective_wake_holder.as_str())
            || main_waiting_agents.contains(effective_wake_holder.as_str());
        let holder_is_paused = ctx.startup_gate_paused
            || ctx.paused_agents.contains(&holder)
            || ctx.paused_projects.contains(&tkt.project_id)
            || ctx
                .paused_projects
                .contains(canonical_project_id(&tkt.project_id));

        let failed_task_hit = provider_err_candidates
            .iter()
            .copied()
            .filter(|t| {
                t.ticket_id.as_deref() == Some(tkt.ticket_id.as_str())
                    || (t.agent_key.as_deref() == Some(holder.as_str())
                        && t.updated_at >= tkt.created_at)
            })
            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
            .and_then(|t| {
                let err = t.error.as_ref()?;
                if is_provider_error(&err.code, &err.message) {
                    Some((
                        t.task_id.clone(),
                        err.code.clone(),
                        err.message.clone(),
                        t.provider_id
                            .clone()
                            .or_else(|| ctx.default_provider_id.map(ToString::to_string))
                            .unwrap_or_else(|| "default".into()),
                        t.model_override.clone().unwrap_or_default(),
                    ))
                } else {
                    None
                }
            });

        let provider_err_hit = failed_task_hit.or_else(|| {
            let pid = ctx.default_provider_id?;
            if ctx.default_provider_circuit_open {
                Some((
                    tkt.linked_task_id
                        .clone()
                        .unwrap_or_else(|| tkt.ticket_id.clone()),
                    "provider.circuit_open".into(),
                    format!(
                        "持票 Agent `{holder}` 对应默认 Provider `{pid}` 熔断打开，工单 `{}` 无法推进",
                        tkt.ticket_id
                    ),
                    pid.to_string(),
                    String::new(),
                ))
            } else {
                None
            }
        });

        let wake_key = format!("orphan_ticket:{}", tkt.ticket_id);
        let wake_marker_raw = ctx.patrol_woken_parents.get(&wake_key).map(String::as_str);
        let err_sig = provider_err_hit.as_ref().map(|(hit_tid, code, _, _, _)| {
            format!("orphan_ticket_err:{}:{hit_tid}:{code}", tkt.ticket_id)
        });
        let err_reported = err_sig
            .as_ref()
            .is_some_and(|sig| ctx.patrol_woken_parents.contains_key(sig));
        let (wake_count, last_wake_ts) = parse_holder_wake_marker(wake_marker_raw);

        let facts = TicketHolderWatchdogFacts {
            age_secs,
            holder_is_busy,
            holder_is_paused,
            has_provider_error: provider_err_hit.is_some(),
            provider_error_already_reported: err_reported,
            wake_count,
            secs_since_last_wake: last_wake_ts.map(|ts| now_secs.saturating_sub(ts)),
        };

        match evaluate_ticket_holder_watchdog(&facts) {
            Some(TicketHolderWatchdogOp::WakeHolder) => {
                wake_grouped
                    .entry(holder)
                    .or_insert_with(|| (tkt.project_id.clone(), Vec::new()))
                    .1
                    .push((tkt, wake_count));
            }
            Some(TicketHolderWatchdogOp::ReportProviderErrorToCeo) => {
                let (hit_task_id, code, message, provider_id, model) =
                    provider_err_hit.expect("guaranteed by watchdog facts");
                let err_signature = err_sig.expect("err_sig present");
                body.provider_error_escalations
                    .push(ProviderErrorEscalationPlan {
                        ticket_id: tkt.ticket_id.clone(),
                        project_id: tkt.project_id.clone(),
                        err_signature,
                        holder,
                        hit_task_id,
                        task_title: format!("持票阻塞 [{}] {}", tkt.ticket_id, tkt.title),
                        provider_id,
                        model,
                        code,
                        message,
                    });
            }
            Some(TicketHolderWatchdogOp::ReportUnknownState) => {
                body.unknown_watchdog_anomalies
                    .push(format!("unknown_watchdog_state:{}", tkt.ticket_id));
            }
            None => {}
        }
    }

    for (holder, (proj_id, tkts)) in wake_grouped {
        let list_block = tkts
            .iter()
            .map(|(t, _)| {
                format!(
                    "- {} [{:?}]：{}（指派：{}）",
                    t.ticket_id, t.status, t.title, t.assignee_agent_key
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let recovery_directive = format!(
            "[持票未转交自动唤醒 · 共 {} 单]\n你名下以下未结案工单当前无存活执行任务且无 Provider 异常：\n{}\n\n请立即处理避免静默卡滞：\n1. 仍需推进的工单请立即派发/转交执行（项目内用 task.create 派给隐式 Agent，跨项目用 ticket.create 转交目标显式 Agent）；\n2. 已完成、重复或过时的工单请调用 ticket.resolve / ticket.reject 正式结案。",
            tkts.len(),
            list_block
        );
        let inbox_target = if ConsoleAgentRole::from_agent_key(&holder) == ConsoleAgentRole::Implicit
        {
            if !proj_id.is_empty() && !is_global_project(&proj_id) {
                agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit)
            } else {
                DEFAULT_CEO_AGENT_KEY.to_string()
            }
        } else {
            holder.clone()
        };
        let first_ticket_id = tkts.first().map(|(t, _)| t.ticket_id.clone());
        let inbox_title = format!("持票未转交自动唤醒（{} 单）", tkts.len());
        let dedupe_key = format!("orphan_tickets:{holder}");
        let tickets = tkts
            .into_iter()
            .map(|(t, prev_count)| HolderWakeTicketItem {
                ticket_id: t.ticket_id.clone(),
                new_wake_marker: format_holder_wake_marker(prev_count.saturating_add(1), now_secs),
            })
            .collect();
        body.holder_wake_batches.push(HolderWakeBatchPlan {
            holder,
            project_id: proj_id,
            inbox_target,
            inbox_title,
            dedupe_key,
            first_ticket_id,
            recovery_directive,
            tickets,
        });
    }

    Ok(AdmittedWatchdogRepairPlan(Box::new(body)))
}

