//! Project-scoped plugin slot routing strictly governed by `PLUGIN_ROUTING_DECISION_TABLE`.
//!
//! Ensures Rehearsal Projects route to `vNext` while production projects remain on `vCurrent`,
//! and fails closed when a bound rehearsal candidate is unhealthy.

use super::registry::PluginRegistry;
use ha_operators::fsm::{evaluate_plugin_routing_decision, PluginRouteTarget};
use ha_types::RehearsalProjectRoute;

/// Resolved execution slot returned for a `(project_id, plugin_id)` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedPluginSlot {
    RehearsalCandidate { version: String },
    ActiveSlot { version: String },
    FailClosedUnavailable { reason: String },
}

pub fn bind_rehearsal_project(
    registry: &PluginRegistry,
    project_id: &str,
    plugin_id: &str,
    candidate_version: &str,
) -> Result<RehearsalProjectRoute, String> {
    registry.bind_rehearsal_route(project_id, plugin_id, candidate_version)
}

pub fn unbind_rehearsal_project(
    registry: &PluginRegistry,
    project_id: &str,
    plugin_id: &str,
) -> Result<Option<RehearsalProjectRoute>, String> {
    registry.unbind_rehearsal_route(project_id, plugin_id)
}

/// Resolves the target plugin slot for `project_id` strictly through
/// `PLUGIN_ROUTING_DECISION_TABLE`.
pub fn resolve_plugin_slot_for_project_with_health(
    registry: &PluginRegistry,
    project_id: &str,
    plugin_id: &str,
    is_version_healthy: impl Fn(&str) -> bool,
) -> Result<ResolvedPluginSlot, String> {
    let state = registry.load_state()?;
    let route_key = PluginRegistry::route_key(project_id, plugin_id);
    let rehearsal_route = state.rehearsal_routes.get(&route_key);
    let active_version = state
        .plugins
        .get(plugin_id)
        .and_then(|e| e.active_version.as_deref());

    let has_rehearsal_route = rehearsal_route.is_some();
    let candidate_healthy = rehearsal_route.is_some_and(|r| is_version_healthy(&r.candidate_version));
    let active_healthy = active_version.is_some_and(&is_version_healthy);

    match evaluate_plugin_routing_decision(has_rehearsal_route, candidate_healthy, active_healthy) {
        PluginRouteTarget::RehearsalCandidate => {
            let version = rehearsal_route
                .map(|r| r.candidate_version.clone())
                .unwrap_or_default();
            Ok(ResolvedPluginSlot::RehearsalCandidate { version })
        }
        PluginRouteTarget::ActiveSlot => {
            let version = active_version.unwrap_or_default().to_string();
            Ok(ResolvedPluginSlot::ActiveSlot { version })
        }
        PluginRouteTarget::FailClosedUnavailable => {
            let reason = if has_rehearsal_route {
                format!(
                    "rehearsal candidate for project '{project_id}' plugin '{plugin_id}' is unhealthy"
                )
            } else {
                format!("no healthy active version for plugin '{plugin_id}'")
            };
            Ok(ResolvedPluginSlot::FailClosedUnavailable { reason })
        }
    }
}
