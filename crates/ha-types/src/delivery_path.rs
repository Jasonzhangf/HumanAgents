//! Shared delivery-source path policy.
//!
//! One declarative table decides which workspace paths may count as a delivery source.
//! Both the collection side (`ha-operators` snapshots) and the registration side
//! (`ha-store` checkpoint reduction) query this single table through the shared
//! `appsdk-table-engine`; no path blacklist is written inline anywhere else.
use std::path::{Component, Path};

pub struct DeliveryPathRule {
    /// Path component that excludes the path; `None` is the catch-all decision row.
    pub component: Option<&'static str>,
    pub include: bool,
}

/// Ordered table: the exclude rows precede the single catch-all inclusion row.
/// `appsdk_table_engine::Mode::Ordered` picks the plan; this crate never re-decides.
// @table:decisions object=DeliveryPathRule module=ha_types kind=delivery_source
pub const DELIVERY_PATH_RULES: &[DeliveryPathRule] = &[
    DeliveryPathRule {
        component: Some(".git"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".ha-scratch"),
        include: false,
    },
    DeliveryPathRule {
        component: Some("target"),
        include: false,
    },
    DeliveryPathRule {
        component: Some("node_modules"),
        include: false,
    },
    DeliveryPathRule {
        component: None,
        include: true,
    },
];

/// True when the table admits `path` as a delivery source.
///
/// The final catch-all row makes the table exhaustive, so an engine rejection means the
/// table itself was edited into a non-exhaustive state: that is reported loudly instead of
/// being converted into "not a delivery source".
pub fn delivery_path_included(path: &Path) -> bool {
    let plan = appsdk_table_engine::decide(
        DELIVERY_PATH_RULES,
        appsdk_table_engine::Mode::Ordered,
        |row| {
            row.component.map_or(true, |name| {
                path.components()
                    .any(|c| matches!(c, Component::Normal(n) if n == name))
            })
        },
        |row| Ok(row.include),
    )
    .expect("DELIVERY_PATH_RULES must stay exhaustive with a catch-all row");
    plan.first()
        .copied()
        .expect("DELIVERY_PATH_RULES produced no decision")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_admits_sources_and_rejects_work_products() {
        for admitted in ["crates/ha-types/src/lib.rs", "docs/ui/app.js", "README.md"] {
            assert!(delivery_path_included(Path::new(admitted)), "{admitted}");
        }
        for rejected in [
            ".git/index",
            ".ha-scratch/run.log",
            "target/debug/app",
            "docs/ui/node_modules/x/y.js",
        ] {
            assert!(!delivery_path_included(Path::new(rejected)), "{rejected}");
        }
    }
}

/// Wire format of the checkpoint delivery policy. Only absent keys predate versioning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeliveryPolicyVersion {
    Missing,
    Current,
    Invalid,
}

impl DeliveryPolicyVersion {
    pub const KEY: &'static str = "deliverySourcePolicyVersion";
    pub const CURRENT: u64 = 1;

    pub fn decode(value: Option<&serde_json::Value>) -> Self {
        match value {
            None => Self::Missing,
            Some(v) if v.as_u64() == Some(Self::CURRENT) => Self::Current,
            Some(_) => Self::Invalid,
        }
    }
}
