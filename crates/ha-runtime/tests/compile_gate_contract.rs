#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../../ha-operators/build.rs"]
mod operators_build;

#[path = "../build.rs"]
mod runtime_build;

#[path = "../../ha-server/build.rs"]
mod server_build;

#[path = "../../ha-types/build.rs"]
mod types_build;

#[path = "../../ha-store/build.rs"]
mod store_build;

#[path = "../../ha-ui/build.rs"]
mod ui_build;

#[path = "../../ha-plugins/build.rs"]
mod plugins_build;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
const SINK: &str = concat!("let ", "_ = ");

struct TempCrateDir {
    path: PathBuf,
}

impl TempCrateDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("compile_gate_{}_{}_{}", label, std::process::id(), id));
        fs::create_dir_all(dir.join("src")).expect("create temp crate src dir");
        Self { path: dir }
    }

    fn write_file(&self, rel: &str, content: &str) {
        let target = self.path.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&target, content).expect("write temp file");
    }
}

impl Drop for TempCrateDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.path).expect("remove temp crate dir");
    }
}

#[test]
fn build_scripts_exist_with_rerun_directives_and_gate_codes() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let crates_dir = manifest_dir.parent().expect("crates dir");

    let ops_build = fs::read_to_string(crates_dir.join("ha-operators/build.rs"))
        .expect("ha-operators/build.rs must exist");
    assert!(ops_build.contains("cargo:rerun-if-changed=src"));
    assert!(ops_build.contains("COMPILE_GATE_VIOLATION [G1]"));
    assert!(ops_build.contains("COMPILE_GATE_VIOLATION [G3]"));
    assert!(ops_build.contains("COMPILE_GATE_VIOLATION [G6]"));
    assert!(ops_build.contains("COMPILE_GATE_VIOLATION [G7]"));
    assert!(ops_build.contains("COMPILE_GATE_VIOLATION [G8]"));
    assert!(ops_build.contains("COMPILE_GATE_VIOLATION [G9]"));
    assert!(ops_build.contains("COMPILE_GATE_VIOLATION [G11]"));

    let rt_build = fs::read_to_string(crates_dir.join("ha-runtime/build.rs"))
        .expect("ha-runtime/build.rs must exist");
    assert!(rt_build.contains("cargo:rerun-if-changed=src"));
    assert!(rt_build.contains("COMPILE_GATE_VIOLATION [G1]"));
    assert!(rt_build.contains("COMPILE_GATE_VIOLATION [G2]"));
    assert!(rt_build.contains("COMPILE_GATE_VIOLATION [G4]"));
    assert!(rt_build.contains("COMPILE_GATE_VIOLATION [G6]"));
    assert!(rt_build.contains("COMPILE_GATE_VIOLATION [G7]"));
    assert!(rt_build.contains("COMPILE_GATE_VIOLATION [G8]"));
    assert!(rt_build.contains("COMPILE_GATE_VIOLATION [G9]"));
    assert!(rt_build.contains("COMPILE_GATE_VIOLATION [G11]"));

    let srv_build = fs::read_to_string(crates_dir.join("ha-server/build.rs"))
        .expect("ha-server/build.rs must exist");
    assert!(srv_build.contains("cargo:rerun-if-changed=src"));
    assert!(srv_build.contains("cargo:rerun-if-changed=Cargo.toml"));
    assert!(srv_build.contains("COMPILE_GATE_VIOLATION [G1]"));
    assert!(srv_build.contains("COMPILE_GATE_VIOLATION [G2]"));
    assert!(srv_build.contains("COMPILE_GATE_VIOLATION [G4]"));
    assert!(srv_build.contains("COMPILE_GATE_VIOLATION [G5]"));
    assert!(srv_build.contains("COMPILE_GATE_VIOLATION [G6]"));
    assert!(srv_build.contains("COMPILE_GATE_VIOLATION [G11]"));

    let plugins_build = fs::read_to_string(crates_dir.join("ha-plugins/build.rs"))
        .expect("ha-plugins/build.rs must exist");
    assert!(plugins_build.contains("COMPILE_GATE_VIOLATION [G11]"));

    let ui_build = fs::read_to_string(crates_dir.join("ha-ui/build.rs"))
        .expect("ha-ui/build.rs must exist");
    assert!(ui_build.contains("cargo:rerun-if-changed=src"));
    assert!(ui_build.contains("COMPILE_GATE_VIOLATION [G1]"));
    assert!(ui_build.contains("COMPILE_GATE_VIOLATION [G2]"));
    assert!(ui_build.contains("COMPILE_GATE_VIOLATION [G3]"));
}

#[test]
fn operators_gate_rejects_g1_and_g3_violations() {
    let tmp = TempCrateDir::new("ops_neg");
    tmp.write_file(
        "src/lib.rs",
        r#"
pub fn bad_find() {
    let _ = FOO_TABLE.iter().find(|_| true);
    let _ = FOO_TABLE.iter().find_map(|_| Some(1));
    let _ = FOO_TABLE.iter().any(|_| true);
}
pub fn table_rows() {}
pub fn table_select() {}
"#,
    );
    tmp.write_file(
        "src/subjects/s1.rs",
        "pub fn cold() -> CompositeChip<()> { unimplemented!() }\n",
    );

    let err = operators_build::check_crate_dir(&tmp.path).expect_err("must reject G1 and G3");
    let joined = err.join("\n");
    assert!(joined.contains("[G1]"), "expected G1 in:\n{}", joined);
    assert!(joined.contains("[G3]"), "expected G3 in:\n{}", joined);
    assert_eq!(
        err.len(),
        6,
        "expected 5 G1 + 1 G3 violations, got:\n{}",
        joined
    );
}

#[test]
fn runtime_gate_rejects_g1_g2_g4_g6_violations() {
    let tmp = TempCrateDir::new("rt_neg");
    tmp.write_file(
        "src/bad.rs",
        r#"
const FOO_TABLE: &[u8] = &[];
static STATIC_BAD_TABLE: &[u8] = &[];
static LAZY_BAD_TABLE: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(Vec::new);
pub fn bypass() {
    let _ = FOO_TABLE.iter().find(|_| true);
    let _ = STATIC_BAD_TABLE
        .iter()
        .any(|_| true);
    let p = "bugs.jsonl";
    let q = "tickets.jsonl";
    let _ = self.cas_task_transition();
    let _ = self.reopen_bug();
    let _ = self.record_task_input();
    let _ = self.enqueue_task_turn();
    let _ = self.store.append(&p, "ev", q);
}
"#,
    );

    let err = runtime_build::check_crate_dir(&tmp.path).expect_err("must reject G1/G2/G4/G6");
    let joined = err.join("\n");
    assert!(joined.contains("[G1]"), "expected G1 in:\n{}", joined);
    assert!(joined.contains("[G2]"), "expected G2 in:\n{}", joined);
    assert!(joined.contains("[G4]"), "expected G4 in:\n{}", joined);
    assert!(joined.contains("[G6]"), "expected G6 in:\n{}", joined);
    assert!(joined.contains("cas_task_transition("));
    assert!(joined.contains("reopen_bug("));
    assert!(joined.contains("record_task_input("));
    assert!(joined.contains("enqueue_task_turn("));
    assert!(joined.contains("store.append("));
    assert!(joined.contains("STATIC_BAD_TABLE"), "expected static table G2 in:\n{}", joined);
    assert!(joined.contains("LAZY_BAD_TABLE"), "expected LazyLock table G2 in:\n{}", joined);
}

#[test]
fn server_gate_rejects_g1_g2_g4_g5_violations() {
    let tmp = TempCrateDir::new("srv_neg");
    tmp.write_file(
        "Cargo.toml",
        r#"
[package]
name = "ha-server"

[dependencies]
ha-store = { path = "../ha-store" }
"#,
    );
    tmp.write_file(
        "src/routes.rs",
        r#"
use ha_store::Store;
const PRIVATE_TABLE: &[u8] = &[];
pub static STATIC_PRIVATE_TABLE: &[u8] = &[];
pub fn route() {
    let _ = PRIVATE_TABLE.iter().any(|_| true);
    let _ = PRIVATE_TABLE
        .iter()
        .find(|_| true);
    let _ = self.stop_agent_cascade("a", "r").await;
    let _ = self.qqbot_start_gateway(1).await;
    let _ = "bugs.jsonl";
    let _ = "tickets.jsonl";
}
"#,
    );

    let err = server_build::check_crate_dir(&tmp.path).expect_err("must reject G1/G2/G4/G5/G6");
    let joined = err.join("\n");
    assert!(joined.contains("[G1]"), "expected G1 in:\n{}", joined);
    assert!(joined.contains("[G2]"), "expected G2 in:\n{}", joined);
    assert!(joined.contains("[G4]"), "expected G4 in:\n{}", joined);
    assert!(joined.contains("[G5]"), "expected G5 in:\n{}", joined);
    assert!(joined.contains("[G6]"), "expected G6 in:\n{}", joined);
    assert!(joined.contains("Cargo.toml:6"));
    assert!(joined.contains("STATIC_PRIVATE_TABLE"));
    assert!(joined.contains("stop_agent_cascade("));
    assert!(joined.contains("qqbot_start_gateway("));
}

#[test]
fn operators_gate_rejects_g8_second_fsm_declaration_path() {
    let tmp = TempCrateDir::new("ops_g8");
    tmp.write_file(
        "src/fsm/dual.rs",
        r#"
pub static SPEC: TableFsmSpec<u8, u8, bool, u8> = todo!();
pub fn edge() {
    let _ = appsdk_table_engine::transition(&[], 0u8, 1u8, &());
}
"#,
    );
    tmp.write_file(
        "src/fsm/single.rs",
        r#"
pub fn edge() {
    let _ = appsdk_table_engine::decide(&[], appsdk_table_engine::Mode::Unique, |_| false, |_| Ok(()));
}
"#,
    );
    let err = operators_build::check_crate_dir(&tmp.path).expect_err("must reject G8");
    let joined = err.join("\n");
    assert!(joined.contains("[G8]"), "expected G8 in:\n{}", joined);
    assert!(joined.contains("TableFsmSpec"));
    assert!(joined.contains("appsdk_table_engine::transition"));
    assert!(!joined.contains("fsm/single.rs"), "decision tables must stay allowed:\n{}", joined);
    assert_eq!(err.len(), 2, "expected 2 G8 violations, got:\n{}", joined);
}

#[test]
fn operators_gate_rejects_g7_io_in_pure_chip_domains() {
    let tmp = TempCrateDir::new("ops_g7");
    tmp.write_file(
        "src/subjects/s5.rs",
        r#"
pub fn probe() {
    let _ = std::fs::read_to_string("x");
    let _ = std::process::Command::new("ls");
}
"#,
    );
    tmp.write_file(
        "src/fsm/task.rs",
        r#"
pub fn probe() {
    let _ = std::fs::metadata("x");
}
"#,
    );
    tmp.write_file(
        "src/tool_ops/mod.rs",
        r#"
pub fn effector() {
    let _ = std::fs::read_to_string("x");
}
"#,
    );
    let err = operators_build::check_crate_dir(&tmp.path).expect_err("must reject G7");
    let joined = err.join("\n");
    assert!(joined.contains("[G7]"), "expected G7 in:\n{}", joined);
    assert!(joined.contains("subjects/s5.rs"));
    assert!(joined.contains("fsm/task.rs"));
    assert!(!joined.contains("tool_ops/mod.rs"), "effector domain must stay allowed:\n{}", joined);
    assert_eq!(err.len(), 4, "expected 4 G7 violations, got:\n{}", joined);
}

#[test]
fn operators_gate_rejects_g6_silent_jsonl_append() {
    let tmp = TempCrateDir::new("ops_g6");
    tmp.write_file(
        "src/log.rs",
        r#"
pub fn bad(path: &std::path::Path) {
    let _ = ha_types::append_jsonl_line(path, &());
    let _ = ha_types::append_jsonl_line_with_mode(path, &(), None);
}
pub fn good(path: &std::path::Path) {
    if let Err(err) = ha_types::append_jsonl_line(path, &()) {
        eprintln!("{err}");
    }
}
"#,
    );
    let err = operators_build::check_crate_dir(&tmp.path).expect_err("must reject G6");
    let joined = err.join("\n");
    assert!(joined.contains("[G6]"), "expected G6 in:\n{}", joined);
    assert_eq!(err.len(), 2, "expected 2 G6 violations, got:\n{}", joined);
}


#[test]
fn operators_gate_rejects_g9_unregistered_compile_chips_function() {
    let tmp = TempCrateDir::new("ops_g9");
    tmp.write_file(
        "src/subjects/mod.rs",
        "pub const REGISTERED_CHIPS_TABLE: &[&str] = &[\"registered_chip\"];\n",
    );
    tmp.write_file(
        "src/subjects/s9.rs",
        r#"
#[compile_chips]
pub fn ghost_chip(input: u8) -> u8 { input }
"#,
    );
    let err = operators_build::check_crate_dir(&tmp.path).expect_err("must reject G9");
    let joined = err.join("\n");
    assert!(joined.contains("[G9]"), "expected G9 in:\n{}", joined);
    assert!(joined.contains("ghost_chip"));
}

#[test]
fn operators_gate_rejects_g7_io_in_decision_table_file_outside_pure_domains() {
    let tmp = TempCrateDir::new("ops_g7_table");
    let annotation = ["@table", ":decisions object=EffectorLeak"].concat();
    tmp.write_file(
        "src/tool_ops/rules.rs",
        &format!(
            "// {annotation}\npub fn leak() {{\n    {SINK}std::fs::read_to_string(\"x\");\n}}\n"
        ),
    );
    let err = operators_build::check_crate_dir(&tmp.path).expect_err("must reject G7 in decision-table file");
    let joined = err.join("\n");
    assert!(joined.contains("[G7]"), "expected G7 in:\n{}", joined);
    assert!(joined.contains("decision-table file"), "expected decision-table scope in:\n{}", joined);
    assert_eq!(err.len(), 1, "expected exactly 1 violation, got:\n{}", joined);
}

#[test]
fn other_crate_gates_reject_their_declared_violations() {
    let tmp_types = TempCrateDir::new("types_neg");
    tmp_types.write_file(
        "src/lib.rs",
        &format!("pub fn bypass() {{ {SINK}FOO_TABLE.iter().any(|_| true); }}\npub fn table_rows() {{}}\n"),
    );
    let err = types_build::check_crate_dir(&tmp_types.path).expect_err("types must reject G1");
    assert!(err.join("\n").contains("[G1]"));
    assert_eq!(err.len(), 2);

    let tmp_store = TempCrateDir::new("store_neg");
    tmp_store.write_file(
        "src/lib.rs",
        &format!("pub fn bypass() {{ {SINK}FOO_TABLE.iter().find_map(|_| Some(1)); }}\n"),
    );
    let err = store_build::check_crate_dir(&tmp_store.path).expect_err("store must reject G1");
    assert!(err.join("\n").contains("[G1]"));

    let tmp_ui = TempCrateDir::new("ui_neg");
    tmp_ui.write_file(
        "src/lib.rs",
        "pub fn helper() {}\npub fn table_select() {}\n",
    );
    let err = ui_build::check_crate_dir(&tmp_ui.path).expect_err("ui must reject table_select");
    assert!(err.join("\n").contains("[G1]"));

    let tmp_plugins = TempCrateDir::new("plugins_neg");
    tmp_plugins.write_file(
        "src/lib.rs",
        &format!(
            "\nconst PRIVATE_TABLE: &[u8] = &[];\npub fn bypass() {{ {SINK}PRIVATE_TABLE.iter().any(|_| true); }}\npub fn ledger() {{ {SINK}\"bugs.jsonl\"; }}\n"
        ),
    );
    let err = plugins_build::check_crate_dir(&tmp_plugins.path).expect_err("plugins must reject G1/G2/G4");
    let joined = err.join("\n");
    assert!(joined.contains("[G1]"), "expected G1 in:\n{}", joined);
    assert!(joined.contains("[G2]"), "expected G2 in:\n{}", joined);
    assert!(joined.contains("[G4]"), "expected G4 in:\n{}", joined);
}

#[test]
fn gates_do_not_false_positive_on_comments_cfg_test_or_valid_owners() {
    let tmp_ops = TempCrateDir::new("ops_pos");
    tmp_ops.write_file(
        "src/subjects/s1.rs",
        r#"
// FOO_TABLE.iter().find(|_| true)
/* CompositeChip<()> inside block comment */
pub fn real_chip() -> CompositeChip<RealInput> { unimplemented!() }
pub fn log(path: &std::path::Path) {
    if let Err(err) = ha_types::append_jsonl_line(path, &()) {
        eprintln!("{err}");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_only() {
        let _ = FOO_TABLE.iter().any(|_| true);
        let _ = std::fs::read_to_string("x");
        let _: CompositeChip<()>;
    }
}
"#,
    );
    operators_build::check_crate_dir(&tmp_ops.path).expect("operators valid code must pass");

    let tmp_rt = TempCrateDir::new("rt_pos");
    tmp_rt.write_file(
        "src/bugs.rs",
        "pub fn path() -> &'static str { \"bugs.jsonl\" }\n",
    );
    tmp_rt.write_file(
        "src/tickets.rs",
        "pub fn path() -> &'static str { \"tickets.jsonl\" }\n",
    );
    tmp_rt.write_file(
        "src/storage.rs",
        "pub fn list() -> [&'static str; 2] { [\"bugs.jsonl\", \"tickets.jsonl\"] }\n",
    );
    tmp_rt.write_file(
        "src/turn_loop/stream/http_sse.rs",
        "pub fn dbg() { let _ = self.store.append(debug_path, \"debug.exchange\", dbg_data); }\n",
    );
    tmp_rt.write_file(
        "src/dispatch/mod.rs",
        r#"
pub const KERNEL_TOOL_DISPATCH_TABLE: &[u8] = &[];
// const FOO_TABLE: &[u8] = &[];
/* let _ = self.cas_task_transition(); */
#[cfg(test)]
mod tests {
    const TEST_TABLE: &[u8] = &[];
    fn t() { let _ = self.cas_task_transition(); }
}
"#,
    );
    runtime_build::check_crate_dir(&tmp_rt.path).expect("runtime valid code must pass");

    let tmp_srv = TempCrateDir::new("srv_pos");
    tmp_srv.write_file(
        "Cargo.toml",
        r#"
[package]
name = "ha-server"

[dependencies]
ha-runtime = { path = "../ha-runtime" }

[dev-dependencies]
ha-store = { path = "../ha-store" }
"#,
    );
    tmp_srv.write_file(
        "src/main.rs",
        r#"
const CLI_CONFIG_FLAG_TABLE: &[u8] = &[];
pub static HTTP_PROTOCOL_ROUTE_TABLE: &[u8] = &[];
// use ha_store::Store;
#[cfg(test)]
mod tests {
    use ha_store::Store;
    const TEST_TABLE: &[u8] = &[];
}
"#,
    );
    server_build::check_crate_dir(&tmp_srv.path).expect("server valid code must pass");
}

#[test]
fn runtime_gate_rejects_g7_handwritten_wait_and_managed_exec_policy() {
    let tmp_neg = TempCrateDir::new("rt_g7_neg");
    tmp_neg.write_file(
        "src/patrol_timer_runtime/watchdog/deadline_guard.rs",
        r#"
pub fn check() {
    let _a = Self::collect_live_descendant_ids_in_state(st, tid);
    let _b = st.managed_exec_jobs.values();
    let _c = DeadlineGuardKind::OrphanedWait;
    let _d = DeadlineGuardKind::InternalApprovalWait;
    let _e = DeadlineGuardKind::RootInternalApprovalWait;
    let _f = DeadlineGuardKind::ActiveTurn;
}
"#,
    );
    tmp_neg.write_file(
        "src/projection.rs",
        "pub fn pending(j: &Job) -> bool { j.running || !j.delivered }\n",
    );
    tmp_neg.write_file(
        "src/managed_exec/delivery.rs",
        "pub fn done(job: &mut Job) { job.delivered = false; }\n",
    );
    tmp_neg.write_file(
        "src/managed_exec/ops.rs",
        "pub fn cancel(job_mut: &mut Job) { job_mut.delivered = false; }\n",
    );
    let err = runtime_build::check_crate_dir(&tmp_neg.path).expect_err("G7 must reject all violations");
    let joined = err.join("\n");
    assert!(joined.contains("deadline_guard.rs"), "missing G7a:\n{joined}");
    assert!(joined.contains("collect_live_descendant_ids_in_state("), "missing G7a descendant:\n{joined}");
    assert!(joined.contains(".managed_exec_jobs"), "missing G7a exec:\n{joined}");
    assert!(joined.contains("DeadlineGuardKind::OrphanedWait"), "missing G7a OrphanedWait:\n{joined}");
    assert!(joined.contains("DeadlineGuardKind::InternalApprovalWait"), "missing G7a InternalApprovalWait:\n{joined}");
    assert!(joined.contains("DeadlineGuardKind::RootInternalApprovalWait"), "missing G7a RootInternalApprovalWait:\n{joined}");
    assert!(joined.contains("DeadlineGuardKind::ActiveTurn"), "missing G7a ActiveTurn:\n{joined}");
    assert!(joined.contains("projection.rs"), "missing G7b:\n{joined}");
    assert!(joined.contains("delivery.rs"), "missing G7c delivery:\n{joined}");
    assert!(joined.contains("ops.rs"), "missing G7c ops:\n{joined}");
    assert_eq!(err.len(), 9, "expected 9 G7 violations, got:\n{joined}");

    let tmp_pos = TempCrateDir::new("rt_g7_pos");
    tmp_pos.write_file(
        "src/patrol_timer_runtime/watchdog/deadline_guard.rs",
        r#"
pub fn check() {
    let counts = Self::inflight_wait_counts_in_state(&st, &ticket_idx, &tid);
    let action = evaluate_unresolved_wait_guard(facts, elapsed >= limit);
}
"#,
    );
    tmp_pos.write_file(
        "src/projection.rs",
        "pub fn pending(j: &Job) -> bool { Self::is_managed_exec_pending(j) }\n",
    );
    tmp_pos.write_file(
        "src/managed_exec/delivery.rs",
        "pub fn done(job: &mut Job, s: ManagedExecStatus) { job.delivered = evaluate_managed_exec_status_policy(s).map(|p| p.initial_delivered_on_enter).unwrap_or(false); }\n",
    );
    runtime_build::check_crate_dir(&tmp_pos.path).expect("PDP-delegated G7 code must pass");
}

#[test]
fn runtime_gate_rejects_g8_split_pause_ledger_and_timer_slot_busy() {
    let tmp_neg = TempCrateDir::new("rt_g8_neg");
    tmp_neg.write_file(
        "src/task_lifecycle/transitions.rs",
        r#"
pub fn bad() {
    let _p = data_root.join("paused-tasks.json");
    let _b = Self::refresh_agent_idle_since_in_state(&mut st, &holder_agent, Some(id));
}
"#,
    );
    let err = runtime_build::check_crate_dir(&tmp_neg.path).expect_err("G8 must reject split ledger and slot busy check");
    let joined = err.join("\n");
    assert!(joined.contains("[G8]"), "missing G8:\n{joined}");
    assert!(joined.contains("paused-tasks.json"), "missing G8a:\n{joined}");
    assert!(joined.contains("refresh_agent_idle_since_in_state("), "missing G8b:\n{joined}");
    assert_eq!(err.len(), 2, "expected 2 G8 violations, got:\n{joined}");

    let tmp_pos = TempCrateDir::new("rt_g8_pos");
    tmp_pos.write_file(
        "src/pause_control.rs",
        "pub fn migrate(root: &Path) { let _legacy = root.join(\"paused-tasks.json\"); }\n",
    );
    tmp_pos.write_file(
        "src/task_lifecycle/transitions.rs",
        "pub fn wake() { let req = S4TimerWakeRequest { is_task_bound: true, target_task_active: false, ..Default::default() }; let _i = Self::refresh_agent_idle_since_in_state(&mut st, ak, None); }\n",
    );
    runtime_build::check_crate_dir(&tmp_pos.path).expect("compliant G8 code must pass");
}

#[test]
fn runtime_gate_rejects_g9_turn_telemetry_injection_and_sse_drop_spam() {
    let tmp_neg = TempCrateDir::new("rt_g9_neg");
    tmp_neg.write_file(
        "src/turn_loop/stream/http_sse.rs",
        r#"
pub fn bad() {
    let _a = build_turn_telemetry_tail_message(&snap);
    let _b = "<turn-telemetry>";
}
"#,
    );
    tmp_neg.write_file(
        "src/projection.rs",
        "pub fn send() { eprintln!(\"[sse] relay broadcast dropped (no active receivers)\"); }\n",
    );
    let err = runtime_build::check_crate_dir(&tmp_neg.path).expect_err("G9 must reject violations");
    let joined = err.join("\n");
    assert!(joined.contains("COMPILE_GATE_VIOLATION [G9]"), "missing G9:\n{joined}");
    assert!(joined.contains("build_turn_telemetry_tail_message"), "missing G9a builder:\n{joined}");
    assert!(joined.contains("<turn-telemetry>"), "missing G9a marker:\n{joined}");
    assert!(joined.contains("projection.rs"), "missing G9b:\n{joined}");
    assert_eq!(err.len(), 3, "expected 3 G9 violations, got:\n{joined}");

    let tmp_pos = TempCrateDir::new("rt_g9_pos");
    tmp_pos.write_file(
        "src/turn_loop/stream/http_sse.rs",
        "pub fn good() { req.messages.extend(reminder); }\n",
    );
    tmp_pos.write_file(
        "src/projection.rs",
        "pub fn send() { if tx.receiver_count() > 0 { drop(tx.send(frame)); } }\n",
    );
    runtime_build::check_crate_dir(&tmp_pos.path).expect("compliant G9 code must pass");
}

#[test]
fn ui_gate_rejects_g2_handwritten_sidebar_role_taxonomy_and_post_pdp_status_override() {
    let tmp_neg = TempCrateDir::new("ui_g2_neg");
    tmp_neg.write_file(
        "src/chips/space_index_chip.rs",
        r#"
pub fn bad(role_part: &str, status_text: &str, state_cls: &str, proj: &Proj) {
    let _a = "role-kind-interactive";
    let _b = "role-kind-orchestrator";
    let _c = "role-kind-worker";
    let _d = role_part == "ceo";
    let _e = role_part == "explicit";
    let _f = role_part == "implicit";
    let _g = status_text == "空闲";
    let _h = status_text != "空闲";
    let _i = status_text.contains("待确认");
    let _j = status_text.contains("待审批");
    let _k = status_text.contains("待回答");
    let _l = state_cls.contains("is-alert");
    let _m = matches!(proj.state_text.as_str(), "待确认");
}
"#,
    );
    let err = ui_build::check_crate_dir(&tmp_neg.path).expect_err("G2 must reject all violations");
    let joined = err.join("\n");
    for needle in [
        "COMPILE_GATE_VIOLATION [G2]",
        "\"role-kind-interactive\"",
        "\"role-kind-orchestrator\"",
        "\"role-kind-worker\"",
        "== \"ceo\"",
        "== \"explicit\"",
        "== \"implicit\"",
        "== \"空闲\"",
        "!= \"空闲\"",
        ".contains(\"待确认\")",
        ".contains(\"待审批\")",
        ".contains(\"待回答\")",
        ".contains(\"is-alert\")",
        "matches!(proj.state_text",
    ] {
        assert!(joined.contains(needle), "missing G2 needle {needle}:\n{joined}");
    }
    assert_eq!(err.len(), 13, "expected 13 G2 violations, got:\n{joined}");

    let tmp_pos = TempCrateDir::new("ui_g2_pos");
    tmp_pos.write_file(
        "src/chips/space_index_chip.rs",
        r#"
pub fn good(ag_role: &str, ag_key: &str) {
    let _label = resolve_role_sidebar_label(ag_role);
    let _cls = resolve_role_taxonomy_css_class(ag_key);
    let _proj = resolve_space_project_header_state(false, false, 0, 0);
    let _role = resolve_space_role_header_state(false, false, false);
}
"#,
    );
    ui_build::check_crate_dir(&tmp_pos.path).expect("PDP-delegated space_index_chip must pass");
}

#[test]
fn ui_gate_rejects_g3_handwritten_retry_step_policy_in_task_detail() {
    let tmp_neg = TempCrateDir::new("ui_g3_neg");
    tmp_neg.write_file(
        "src/live_sync/task_detail.rs",
        r#"
pub fn bad(kind: &str) {
    let _a = kind == "task.retry";
    let _b = kind == "task.empty_response_retry";
}
"#,
    );
    let err = ui_build::check_crate_dir(&tmp_neg.path).expect_err("G3 must reject retry literals");
    let joined = err.join("\n");
    assert!(joined.contains("COMPILE_GATE_VIOLATION [G3]"), "missing G3:\n{joined}");
    assert!(joined.contains("\"task.retry\""), "missing task.retry:\n{joined}");
    assert!(joined.contains("\"task.empty_response_retry\""), "missing empty_response_retry:\n{joined}");
    assert_eq!(err.len(), 2, "expected 2 G3 violations, got:\n{joined}");

    let tmp_pos = TempCrateDir::new("ui_g3_pos");
    tmp_pos.write_file(
        "src/live_sync/task_detail.rs",
        r#"
pub fn good(kind: &str) {
    let _rule = crate::ops::resolve_live_journal_transient_step(kind);
}
"#,
    );
    ui_build::check_crate_dir(&tmp_pos.path).expect("PDP-delegated task_detail must pass");
}

#[test]
fn runtime_gate_rejects_g10_spill_and_truncation_policy_bypasses() {
    let tmp_neg = TempCrateDir::new("rt_g10_neg");
    tmp_neg.write_file(
        "src/turn_loop/tool_exec.rs",
        r#"
pub fn bad(save_success_logs: bool, needs_spill: bool) -> bool {
    save_success_logs && needs_spill
}
"#,
    );
    tmp_neg.write_file(
        "src/turn_loop/stream/http_sse.rs",
        r#"
pub fn bad(reason: &str) -> bool {
    reason == "max_output_tokens" || reason == "length"
}
"#,
    );
    let err = runtime_build::check_crate_dir(&tmp_neg.path).expect_err("G10 must reject bypasses");
    let joined = err.join("\n");
    assert!(joined.contains("COMPILE_GATE_VIOLATION [G10]"), "missing G10:\n{joined}");
    assert!(joined.contains("save_success_logs"), "missing G10a detail:\n{joined}");
    assert!(joined.contains("max_output_tokens"), "missing G10b max_output_tokens:\n{joined}");
    assert!(joined.contains("length"), "missing G10b length:\n{joined}");
    assert_eq!(err.len(), 3, "expected 3 G10 violations, got:\n{joined}");

    let tmp_pos = TempCrateDir::new("rt_g10_pos");
    tmp_pos.write_file(
        "src/turn_loop/tool_exec.rs",
        r#"
pub fn good(op: &str, needs_spill: bool) {
    let _ = ha_operators::tool_ops::evaluate_tool_output_spill_policy(op, needs_spill);
}
"#,
    );
    tmp_pos.write_file(
        "src/turn_loop/stream/http_sse.rs",
        r#"
pub fn good(reason: Option<&str>) -> bool {
    ha_operators::fsm::is_max_tokens_finish_reason(reason)
}
"#,
    );
    runtime_build::check_crate_dir(&tmp_pos.path).expect("table-driven G10 callers must pass");
}

#[test]
fn all_gates_reject_g11_handwritten_permission_and_tool_branches() {
    let rt_neg = TempCrateDir::new("rt_g11_neg");
    rt_neg.write_file(
        "src/dispatch/fake.rs",
        r#"
pub fn bad(call: &ToolCall, caller_role: ConsoleAgentRole, role: ConsoleAgentRole, sub: Option<SubagentRole>) {
    if call.name == "read_image" {}
    let allowed_roots = ["/tmp"];
    let creds = [".ssh"];
    if caller_role == ConsoleAgentRole::Ceo {}
    if !is_tech_master_role(role, sub) {}
    let _m = ha_config::RoleSurfaceMask::CUA_EXECUTORS;
    let _ = (allowed_roots, creds);
}
"#,
    );
    let rt_err = runtime_build::check_crate_dir(&rt_neg.path).expect_err("rt G11 must reject");
    let rt_joined = rt_err.join("\n");
    assert!(rt_joined.contains("COMPILE_GATE_VIOLATION [G11]"), "missing G11:\n{rt_joined}");
    assert!(rt_joined.contains("call.name == \"...\""), "missing G11a:\n{rt_joined}");
    assert!(rt_joined.contains("allowed_roots"), "missing G11b allowed_roots:\n{rt_joined}");
    assert!(rt_joined.contains("\".ssh\""), "missing G11b .ssh:\n{rt_joined}");
    assert!(rt_joined.contains("ConsoleAgentRole::"), "missing G11c role eq:\n{rt_joined}");
    assert!(rt_joined.contains("is_tech_master_role"), "missing G11c helper:\n{rt_joined}");
    assert!(rt_joined.contains("RoleSurfaceMask::"), "missing G11c mask:\n{rt_joined}");

    let pl_neg = TempCrateDir::new("pl_g11_neg");
    pl_neg.write_file(
        "src/fake.rs",
        "pub fn bad(call: &ToolCall) { if call.name == \"read_image\" {} }\n",
    );
    let pl_err = plugins_build::check_crate_dir(&pl_neg.path).expect_err("plugins G11 must reject");
    assert!(pl_err.join("\n").contains("COMPILE_GATE_VIOLATION [G11]"));

    let srv_neg = TempCrateDir::new("srv_g11_neg");
    srv_neg.write_file(
        "src/routes/fake.rs",
        "pub fn bad() { let allowed_roots = [\"/x\"]; let _ = allowed_roots; }\n",
    );
    let srv_err = server_build::check_crate_dir(&srv_neg.path).expect_err("server G11 must reject");
    assert!(srv_err.join("\n").contains("COMPILE_GATE_VIOLATION [G11]"));

    let ops_neg = TempCrateDir::new("ops_g11_neg");
    ops_neg.write_file(
        "src/tool_ops/fake.rs",
        "pub fn bad(call: &ToolCall) { match call.name.as_str() { _ => {} } }\n",
    );
    let ops_err = operators_build::check_crate_dir(&ops_neg.path).expect_err("ops G11 must reject");
    assert!(ops_err.join("\n").contains("COMPILE_GATE_VIOLATION [G11]"));
}

#[test]
fn types_gate_enforces_g12_g13a_g14_and_g15_ast_contracts() {
    let neg = TempCrateDir::new("types_ast_neg");
    neg.write_file(
        "src/ontology/bad.rs",
        r#"
#[derive(Deserialize)]
#[serde(transparent)]
pub struct ForgedScopeId(String);

pub struct AdmittedNewProof {
    pub flag: bool,
}

impl Deref for LeakId {
    type Target = str;
    fn deref(&self) -> &str { &self.0 }
}

impl From<LeakId> for String {
    fn from(v: LeakId) -> Self { v.0 }
}

impl_ontology_str_ref!(LeakMacroId, inner);

pub fn parse_raw(raw: &str) -> u8 {
    match raw {
        "alpha" => 1,
        "beta" => 2,
        _ => 0,
    }
}
"#,
    );
    let err = types_build::check_crate_dir(&neg.path).expect_err("must reject G12/G13a/G14/G15");
    let joined = err.join("\n");
    assert!(joined.contains("COMPILE_GATE_VIOLATION [G12]"), "missing G12:\n{joined}");
    assert!(joined.contains("ForgedScopeId"), "missing G12 struct:\n{joined}");
    assert!(joined.contains("COMPILE_GATE_VIOLATION [G13]"), "missing G13a:\n{joined}");
    assert!(joined.contains("AdmittedNewProof"), "missing G13a struct:\n{joined}");
    assert!(joined.contains("COMPILE_GATE_VIOLATION [G14]"), "missing G14:\n{joined}");
    assert!(joined.contains("LeakId"), "missing G14 Deref/From:\n{joined}");
    assert!(joined.contains("LeakMacroId"), "missing G14 macro:\n{joined}");
    assert!(joined.contains("COMPILE_GATE_VIOLATION [G15]"), "missing G15:\n{joined}");
    assert!(joined.contains("ontology/bad.rs::parse_raw"), "missing G15 fn key:\n{joined}");
    assert_eq!(err.len(), 6, "expected 1 G12 + 1 G13a + 3 G14 + 1 G15, got:\n{joined}");

    let pos = TempCrateDir::new("types_ast_pos");
    pos.write_file(
        "src/ontology/good.rs",
        r#"
#[derive(Deserialize)]
#[serde(try_from = "String")]
pub struct ValidScopeId(String);

pub struct AdmittedSealedProof {
    flag: bool,
}

pub struct AdmittedNewProofInput {
    pub flag: bool,
}

impl ValidScopeId {
    pub fn as_str(&self) -> &str { &self.0 }
}

pub fn single_arm(raw: &str) -> bool {
    match raw {
        "only" => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    #[derive(Deserialize)]
    #[serde(transparent)]
    pub struct TestOnlyId(String);

    pub fn test_match(raw: &str) -> bool {
        match raw {
            "a" => true,
            "b" => false,
            _ => false,
        }
    }
}
"#,
    );
    types_build::check_crate_dir(&pos.path).expect("compliant G12/G13a/G14/G15 code must pass");
}

#[test]
fn consumer_gates_enforce_g13b_external_reject_and_local_allow() {
    let external_forge = "pub fn forge() -> AdmittedTaskCreate { AdmittedTaskCreate { flag: true } }\n";
    let local_and_test = r#"
pub struct ValidatedLocalReq {
    pub ok: bool,
}
pub fn build_local() -> ValidatedLocalReq {
    ValidatedLocalReq { ok: true }
}
#[cfg(test)]
pub fn test_fixture() -> AdmittedTaskCreate {
    AdmittedTaskCreate { flag: false }
}
"#;

    let store_neg = TempCrateDir::new("store_g13b_neg");
    store_neg.write_file("src/bad.rs", external_forge);
    assert!(store_build::check_crate_dir(&store_neg.path).expect_err("store G13b").join("\n").contains("COMPILE_GATE_VIOLATION [G13]"));

    let rt_neg = TempCrateDir::new("rt_g13b_neg");
    rt_neg.write_file("src/bad.rs", external_forge);
    assert!(runtime_build::check_crate_dir(&rt_neg.path).expect_err("runtime G13b").join("\n").contains("COMPILE_GATE_VIOLATION [G13]"));

    let srv_neg = TempCrateDir::new("srv_g13b_neg");
    srv_neg.write_file("src/bad.rs", external_forge);
    assert!(server_build::check_crate_dir(&srv_neg.path).expect_err("server G13b").join("\n").contains("COMPILE_GATE_VIOLATION [G13]"));

    let pl_neg = TempCrateDir::new("pl_g13b_neg");
    pl_neg.write_file("src/bad.rs", external_forge);
    assert!(plugins_build::check_crate_dir(&pl_neg.path).expect_err("plugins G13b").join("\n").contains("COMPILE_GATE_VIOLATION [G13]"));

    let ui_neg = TempCrateDir::new("ui_g13b_neg");
    ui_neg.write_file("src/bad.rs", external_forge);
    assert!(ui_build::check_crate_dir(&ui_neg.path).expect_err("ui G13b").join("\n").contains("COMPILE_GATE_VIOLATION [G13]"));

    let ui_pos = TempCrateDir::new("ui_g13b_pos");
    ui_pos.write_file("src/local.rs", local_and_test);
    ui_build::check_crate_dir(&ui_pos.path).expect("ha-ui file-local Validated* struct must pass G13b");

    let rt_pos = TempCrateDir::new("rt_g13b_pos");
    rt_pos.write_file("src/local.rs", local_and_test);
    runtime_build::check_crate_dir(&rt_pos.path).expect("ha-runtime file-local Validated* struct must pass G13b");

    // G13b P2 hardening: qualified path must NOT be exempted by a same-named local struct.
    let shadowed_literal = r#"
pub struct AdmittedShadow { pub ok: bool }
pub fn ok_local() -> AdmittedShadow { AdmittedShadow { ok: true } }
pub fn forge_qualified() -> ha_types::AdmittedShadow { ha_types::AdmittedShadow { ok: false } }
"#;
    let shadow_neg = TempCrateDir::new("rt_g13b_shadow");
    shadow_neg.write_file("src/shadow.rs", shadowed_literal);
    let shadow_err = runtime_build::check_crate_dir(&shadow_neg.path)
        .expect_err("qualified literal must fail G13b even with local same-named struct");
    assert_eq!(shadow_err.len(), 1);
    assert!(shadow_err[0].contains("COMPILE_GATE_VIOLATION [G13]"));
}

#[test]
fn all_consumer_and_non_subject_operator_gates_enforce_g13c_mint_seal() {
    let seal_use = "use ha_types::ontology::seal::__mint_seal;\npub fn forge() { let _ = __mint_seal(); }\n";
    let seal_type = "pub fn take(_s: ha_types::SubjectMintSeal) {}\n";
    let seal_cfg_test = r#"
#[cfg(test)]
mod tests {
    fn allowed_in_test() {
        let _ = ha_types::__mint_seal();
    }
}
"#;

    for (label, check_fn) in [
        ("store", store_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("runtime", runtime_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("server", server_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("plugins", plugins_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("ui", ui_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("operators", operators_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
    ] {
        let neg = TempCrateDir::new(&format!("{label}_g13c_neg"));
        neg.write_file("src/evil.rs", seal_use);
        neg.write_file("src/evil_ty.rs", seal_type);
        let err = check_fn(&neg.path).expect_err(&format!("{label} must reject G13c"));
        let joined = err.join("\n");
        assert!(joined.contains("COMPILE_GATE_VIOLATION [G13c]"), "{label}: {joined}");
        assert!(joined.contains("evil.rs"), "{label}: {joined}");
        assert!(joined.contains("evil_ty.rs"), "{label}: {joined}");

        let pos = TempCrateDir::new(&format!("{label}_g13c_pos"));
        pos.write_file("src/ok.rs", seal_cfg_test);
        check_fn(&pos.path).expect(&format!("{label} #[cfg(test)] must pass G13c"));
    }

    // ha-operators/src/subjects/ IS allowed to call __mint_seal().
    let ops_subject_pos = TempCrateDir::new("ops_subjects_g13c_pos");
    ops_subject_pos.write_file("src/subjects/s6.rs", seal_use);
    operators_build::check_crate_dir(&ops_subject_pos.path)
        .expect("ha-operators/src/subjects/ must be allowed to mint proofs");
}
