#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "../../ha-types/build.rs"]
mod types_build;

#[path = "../../ha-config/build.rs"]
mod config_build;

#[path = "../../ha-plugins/build.rs"]
mod plugins_build;

#[path = "../../ha-store/build.rs"]
mod store_build;

#[path = "../../ha-operators/build.rs"]
mod operators_build;

#[path = "../../ha-server/build.rs"]
mod server_build;

#[path = "../build.rs"]
mod runtime_build;

#[path = "../../ha-ui/build.rs"]
mod ui_build;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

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
        let dir = base.join(format!("wave1_gate_{}_{}_{}", label, std::process::id(), id));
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
        if let Err(err) = fs::remove_dir_all(&self.path) {
            eprintln!("cleanup temp crate dir {} failed: {err}", self.path.display());
        }
    }
}

#[test]
fn all_crates_enforce_g15_and_types_config_have_zero_g15_allowlist() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let crates_dir = manifest_dir.parent().expect("crates dir");

    let g15_bad = r#"
pub fn bad_match(raw: &str) -> u8 {
    match raw {
        "a" => 1,
        "b" => 2,
        _ => 0,
    }
}
pub fn bad_matches_macro(raw: &str) -> bool {
    matches!(raw, "x" | "y")
}
pub fn bad_if_chain(raw: &str) -> u8 {
    if raw == "p" {
        1
    } else if raw == "q" {
        2
    } else {
        0
    }
}
"#;

    for (label, check_fn) in [
        ("ha-types", types_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("ha-config", config_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("ha-plugins", plugins_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("ha-store", store_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("ha-operators", operators_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("ha-server", server_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("ha-runtime", runtime_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("ha-ui", ui_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
    ] {
        let tmp = TempCrateDir::new(&format!("{label}_g15"));
        if label == "ha-server" {
            tmp.write_file(
                "Cargo.toml",
                "[package]\nname = \"ha-server\"\n[dependencies]\nha-runtime = { path = \"../ha-runtime\" }\n",
            );
        }
        tmp.write_file("src/new_unpinned.rs", g15_bad);
        let errs = check_fn(&tmp.path)
            .expect_err(&format!("{label} build.rs must reject G15 violations"));
        let g15_count = errs
            .iter()
            .filter(|msg| msg.contains("COMPILE_GATE_VIOLATION [G15]"))
            .count();
        assert_eq!(
            g15_count,
            3,
            "{label} must catch all 3 G15 forms (match + matches! + if-chain), got:\n{}",
            errs.join("\n")
        );
    }

    // ha-operators/src/subjects/ must have ZERO G15 allowlist exceptions.
    let ops_subj = TempCrateDir::new("ops_subjects_g15");
    ops_subj.write_file("src/subjects/new_subj.rs", g15_bad);
    let subj_errs = operators_build::check_crate_dir(&ops_subj.path)
        .expect_err("ha-operators/src/subjects/ must reject G15");
    assert_eq!(
        subj_errs
            .iter()
            .filter(|m| m.contains("COMPILE_GATE_VIOLATION [G15]"))
            .count(),
        3
    );

    // ha-cua/build.rs must also wire check_crate_dir with G13b, G13c, and G15.
    let cua_build_src = fs::read_to_string(crates_dir.join("ha-cua/build.rs"))
        .expect("read ha-cua/build.rs");
    for required in [
        "pub fn check_crate_dir(",
        "check_forbidden_proof_struct_literals(",
        "check_forbidden_mint_seal_usage(",
        "check_handwritten_string_match(",
    ] {
        assert!(
            cua_build_src.contains(required),
            "ha-cua/build.rs missing `{required}`"
        );
    }

    // ha-types and ha-config must enforce G15 with empty `&[]` allowlists and pass on real sources.
    for zero_crate in ["ha-types", "ha-config"] {
        let build_src = fs::read_to_string(crates_dir.join(zero_crate).join("build.rs"))
            .expect("read build.rs");
        assert!(
            build_src.contains("const ALLOWED_G15_LEGACY_STRING_MATCH_FNS: &[&str] = &[];"),
            "{zero_crate}/build.rs must maintain an empty G15 allowlist (`&[]`)"
        );
    }

    // Real production crates must all pass their build.rs gates cleanly.
    types_build::check_crate_dir(&crates_dir.join("ha-types")).expect("live ha-types clean");
    config_build::check_crate_dir(&crates_dir.join("ha-config")).expect("live ha-config clean");
    plugins_build::check_crate_dir(&crates_dir.join("ha-plugins")).expect("live ha-plugins clean");
    store_build::check_crate_dir(&crates_dir.join("ha-store")).expect("live ha-store clean");
    operators_build::check_crate_dir(&crates_dir.join("ha-operators")).expect("live ha-operators clean");
    server_build::check_crate_dir(&crates_dir.join("ha-server")).expect("live ha-server clean");
    runtime_build::check_crate_dir(&crates_dir.join("ha-runtime")).expect("live ha-runtime clean");
    ui_build::check_crate_dir(&crates_dir.join("ha-ui")).expect("live ha-ui clean");
}

#[test]
fn ontology_boundary_gates_cover_non_ontology_types_config_and_non_subject_operators() {
    // 1. ha-types outside `src/ontology/` must still enforce G12, G13a, G13b, G13c, and G14.
    let tmp_types = TempCrateDir::new("types_outside_ontology");
    tmp_types.write_file(
        "src/outside_ontology.rs",
        r#"
#[derive(Deserialize)]
#[serde(transparent)]
pub struct LeakyOutsideId(String);

pub struct AdmittedOutsideProof {
    pub raw: String,
}

impl Deref for LeakyOutsideId {
    type Target = str;
    fn deref(&self) -> &str { &self.0 }
}

pub fn forge_outside() -> ha_types::AdmittedTaskCreate {
    let _s = crate::ontology::seal::__mint_seal();
    ha_types::AdmittedTaskCreate { ok: true }
}
"#,
    );
    let errs = types_build::check_crate_dir(&tmp_types.path)
        .expect_err("ha-types non-ontology file must enforce G12/G13a/G13b/G13c/G14");
    let joined = errs.join("\n");
    for code in ["[G12]", "[G13]", "[G13c]", "[G14]"] {
        assert!(
            joined.contains(code),
            "expected {code} on src/outside_ontology.rs, got:\n{joined}"
        );
    }

    // 2. ha-config and ha-operators (outside `src/subjects/`) must enforce BOTH G13b and G13c.
    let forge_src = r#"
pub fn forge() -> ha_types::AdmittedTaskCreate {
    let _s = ha_types::ontology::seal::__mint_seal();
    ha_types::AdmittedTaskCreate { ok: true }
}
"#;
    for (label, check_fn) in [
        ("ha-config", config_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
        ("ha-operators", operators_build::check_crate_dir as fn(&Path) -> Result<(), Vec<String>>),
    ] {
        let tmp = TempCrateDir::new(&format!("{label}_g13bc"));
        tmp.write_file("src/non_subject.rs", forge_src);
        let errs = check_fn(&tmp.path).expect_err(&format!("{label} must reject G13b+G13c"));
        let joined = errs.join("\n");
        assert!(joined.contains("COMPILE_GATE_VIOLATION [G13]"), "{label} missing G13b:\n{joined}");
        assert!(joined.contains("COMPILE_GATE_VIOLATION [G13c]"), "{label} missing G13c:\n{joined}");
    }
}

#[test]
fn intake_post_table_override_is_deleted_and_pre_commit_runs_quality_gates() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("repo root");

    let intake_src = fs::read_to_string(manifest_dir.join("src/intake.rs"))
        .expect("read ha-runtime/src/intake.rs");
    assert!(
        !intake_src.contains("&& explicit_bound_tid.is_none()"),
        "ha-runtime/src/intake.rs must not override DETERMINISTIC_INTAKE_FASTPATH_TABLE post-hoc"
    );

    let pre_commit = fs::read_to_string(repo_root.join(".githooks/pre-commit"))
        .expect("read .githooks/pre-commit");
    assert!(
        pre_commit.contains("scripts/quality-gates.mjs"),
        ".githooks/pre-commit must invoke scripts/quality-gates.mjs"
    );
}
