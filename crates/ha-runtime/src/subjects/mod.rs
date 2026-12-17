//! First-class runtime Subjects. Each Subject owns one horizontal responsibility domain
//! declared in `ha_config::ONTOLOGY_SUBJECTS_TABLE`.
pub mod s2_archive;
pub mod s3_commitment;
pub mod s4_execution;
pub mod s10_provider_routing;
