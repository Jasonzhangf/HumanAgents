//! Owns shared domain types, identities, lifecycle states, and error contracts.
//! Re-exports cluster, identity, provider, task, and ticket/bug types at the crate root.
//! This foundation depends on serialization and error support, not runtime or I/O layers.
pub mod atomic_fs;
mod cluster;
pub mod codec;
mod design;
mod delivery_path;
mod identity;
pub mod ontology;
pub mod op_args;
pub mod table_select;
mod provider;
mod task;
mod ticket_bug;

pub use atomic_fs::*;
pub use cluster::*;
pub use codec::*;
pub use design::*;
pub use delivery_path::*;
pub use identity::*;
pub use ontology::*;
pub use op_args::*;
pub use provider::*;
pub use task::*;
pub use ticket_bug::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_status_serializes_exact_three_states() {
        assert_eq!(serde_json::to_string(&AgentRuntimeStatus::Idle).unwrap(), "\"idle\"");
        assert_eq!(serde_json::to_string(&AgentRuntimeStatus::Busy).unwrap(), "\"busy\"");
        assert_eq!(serde_json::to_string(&AgentRuntimeStatus::Offline).unwrap(), "\"offline\"");
    }

    #[test]
    fn image_attachment_roundtrips_camel_case() {
        let img = ImageAttachment {
            id: Some("img-1".into()),
            name: Some("screen.png".into()),
            mime_type: "image/png".into(),
            data_url: "data:image/png;base64,AA==".into(),
            size_bytes: Some(2),
        };
        let raw = serde_json::to_string(&img).unwrap();
        assert!(raw.contains("\"mimeType\":\"image/png\""));
        assert!(raw.contains("\"dataUrl\":\"data:image/png;base64,AA==\""));
        let back: ImageAttachment = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, img);
    }

    #[test]
    fn task_category_and_design_key_policy_roundtrip() {
        assert!(is_design_agent_key("design:sess-1:agent-1"));
        assert!(!is_design_agent_key("proj-1:explicit"));
        assert_eq!(TaskCategory::parse_loose("design_member"), Some(TaskCategory::DesignMember));
        assert_eq!(TaskCategory::parse_loose("deep_audit"), Some(TaskCategory::DeepAudit));
        assert_eq!(TaskCategory::parse_loose("system_diagnostic"), Some(TaskCategory::SystemDiagnostic));
        assert_eq!(TaskCategory::parse_loose("memory_audit"), Some(TaskCategory::MemoryAudit));
        assert_eq!(serde_json::to_string(&TaskCategory::DeepAudit).unwrap(), "\"deep_audit\"");
        assert!(TaskCategory::Standard.is_standard());
        assert!(!TaskCategory::DesignMember.is_standard());
    }
}
