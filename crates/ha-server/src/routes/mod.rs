//! Owns domain HTTP handlers and static-UI responses for the server router.
//! api re-exports memory, cluster/patrol, provider, system, task, and ticket/bug handlers.
//! ui serves the frontend; crate-level router assembly remains the single routing entry.
//! Handlers adapt requests to runtime services rather than owning the runtime state machine.
pub mod api;
mod design;
mod memory;
mod patrol_cluster;
mod providers;
mod system;
mod tasks;
mod tickets_bugs;
pub mod ui;
