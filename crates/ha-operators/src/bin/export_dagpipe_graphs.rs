//! Exports compiler-backed S1–S11 SESE DAG JSON files into `docs/dagpipe/graphs/`.

use ha_operators::fsm::runtime_policy_dag::{
    generate_subject_dagpipe_graph_json, SUBJECT_DAGPIPE_GRAPHS,
};
use std::fs;
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or("failed to resolve workspace root from CARGO_MANIFEST_DIR")?;
    let graphs_dir = workspace_root.join("docs/dagpipe/graphs");
    fs::create_dir_all(&graphs_dir)?;

    for (_subject_id, file_stem) in SUBJECT_DAGPIPE_GRAPHS {
        let graph_value = generate_subject_dagpipe_graph_json(file_stem);
        let mut serialized = serde_json::to_string_pretty(&graph_value)?;
        serialized.push('\n');
        let out_path = graphs_dir.join(format!("{file_stem}.graph.json"));
        fs::write(&out_path, serialized)?;
        println!("exported {}", out_path.display());
    }

    Ok(())
}
