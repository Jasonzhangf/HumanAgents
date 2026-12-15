//! Exportable AppSDK `CompositeChip` catalog for `agent-inference-chips` (all 13 typed chips).

use crate::context::{checkpoint_rotate_chip, context_assemble_chip, step_budget_gate_chip};
use crate::inference::{
    model_error_adjudicate_chip, step_entry_route_chip, step_output_adjudicate_chip,
    tool_batch_plan_chip, tool_result_reduce_chip, turn_finalize_chip,
};
use crate::protocol::{
    decode_sse_batch_chip, encode_anthropic_request_chip, encode_model_request_chip,
    encode_responses_request_chip,
};
use pipeline_runtime::ontology::{CompositeChip, Inspection};
use serde_json::{json, Value};

/// Category + compiled `Inspection` for every shared chip exported by `agent-inference-chips`.
pub struct ChipCatalogEntry {
    pub category: &'static str,
    pub inspection: Inspection,
}

/// Returns all 13 `#[compile_chips(typed)]` chip inspections verified at compile time.
pub fn all_inference_chip_inspections() -> Vec<ChipCatalogEntry> {
    vec![
        ChipCatalogEntry {
            category: "context",
            inspection: context_assemble_chip().inspect(),
        },
        ChipCatalogEntry {
            category: "context",
            inspection: step_budget_gate_chip().inspect(),
        },
        ChipCatalogEntry {
            category: "context",
            inspection: checkpoint_rotate_chip().inspect(),
        },
        ChipCatalogEntry {
            category: "protocol",
            inspection: encode_responses_request_chip().inspect(),
        },
        ChipCatalogEntry {
            category: "protocol",
            inspection: encode_anthropic_request_chip().inspect(),
        },
        ChipCatalogEntry {
            category: "protocol",
            inspection: encode_model_request_chip().inspect(),
        },
        ChipCatalogEntry {
            category: "protocol",
            inspection: decode_sse_batch_chip().inspect(),
        },
        ChipCatalogEntry {
            category: "inference",
            inspection: step_entry_route_chip().inspect(),
        },
        ChipCatalogEntry {
            category: "inference",
            inspection: step_output_adjudicate_chip().inspect(),
        },
        ChipCatalogEntry {
            category: "inference",
            inspection: model_error_adjudicate_chip().inspect(),
        },
        ChipCatalogEntry {
            category: "inference",
            inspection: tool_batch_plan_chip().inspect(),
        },
        ChipCatalogEntry {
            category: "inference",
            inspection: tool_result_reduce_chip().inspect(),
        },
        ChipCatalogEntry {
            category: "inference",
            inspection: turn_finalize_chip().inspect(),
        },
    ]
}

/// Serializes the full 13-chip SESE catalog JSON for inspection or downstream AppSDK ingestion.
pub fn export_inference_chip_catalog_json() -> Value {
    let chips: Vec<Value> = all_inference_chip_inspections()
        .into_iter()
        .map(|entry| {
            let insp = entry.inspection;
            let steps: Vec<Value> = insp
                .graph
                .nodes
                .iter()
                .map(|node| {
                    let in_port = node.inputs.first().map(String::as_str).unwrap_or("");
                    let effect = insp
                        .execution
                        .iter()
                        .find(|s| s.chip == node.id)
                        .and_then(|s| s.effect)
                        .map(|e| format!("{e:?}"))
                        .unwrap_or_else(|| "Pure".to_string());
                    json!({
                        "name": node.id,
                        "inputPort": in_port,
                        "outputPort": node.output.id,
                        "effect": effect,
                    })
                })
                .collect();
            json!({
                "name": insp.graph.id,
                "category": entry.category,
                "entryPort": insp.graph.inputs.first().map(|a| a.id.as_str()).unwrap_or(""),
                "exitPort": insp.graph.outputs.first().map(String::as_str).unwrap_or(""),
                "steps": steps,
                "graph": serde_json::to_value(&insp.graph).expect("serialize compiler Graph"),
            })
        })
        .collect();
    json!({
        "crate": "agent-inference-chips",
        "chipCount": chips.len(),
        "chips": chips,
    })
}
