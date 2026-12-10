//! Compatibility facade for the route assembly in `crate::build_router_with_options`.
//! Domain handlers and their request types retain their existing `api::*` paths.

pub use super::design::*;
pub use super::memory::*;
pub use super::patrol_cluster::*;
pub use super::providers::*;
pub use super::resource_op::*;
pub use super::system::*;
pub use super::tasks::*;
pub use super::tickets_bugs::*;

use ha_operators::projection_op::{compact_snapshot_for_list, enrich_task_projection_json};
use serde_json::{json, Value};

pub fn compact_projected_task(mut t: ha_runtime::ProjectedTask) -> Value {
    compact_snapshot_for_list(&mut t.snapshot);
    let v = json!(t);
    enrich_task_projection_json(v, &t.snapshot)
}

