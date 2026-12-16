//! First-class runtime Subjects. Each Subject owns one horizontal responsibility domain
//! declared in `ha_config::ONTOLOGY_SUBJECTS_TABLE`.
pub mod s1_governance;
pub mod s2_archive;
pub mod s3_commitment;
pub mod s4_execution;
pub mod s5_turn_verification;
pub mod s6_escalation_intake;
pub mod s7_patrol_telemetry;
pub mod s8_knowledge_design;
pub mod s9_edge_channels;
pub mod s10_provider_routing;
pub mod s11_projection;
