//! Shared delivery-source path policy.
//!
//! One declarative table decides which workspace paths may count as a delivery source.
//! Both the collection side (`ha-operators` snapshots) and the registration side
//! (`ha-store` checkpoint reduction) query this single table through the shared
//! `appsdk-table-engine`; no path blacklist is written inline anywhere else.
use crate::provider::FileChangeRecord;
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
        component: Some(".worktrees"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".build"),
        include: false,
    },
    DeliveryPathRule {
        component: Some("build"),
        include: false,
    },
    DeliveryPathRule {
        component: Some("dist"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".gradle"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".venv"),
        include: false,
    },
    DeliveryPathRule {
        component: Some("DerivedData"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".next"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".cache"),
        include: false,
    },
    DeliveryPathRule {
        component: Some("Pods"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".agent-collab"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".worker-runs"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".dart_tool"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".hvigor"),
        include: false,
    },
    DeliveryPathRule {
        component: Some("oh_modules"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".ohos_toolchain"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".cxx"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".sdk"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".idea"),
        include: false,
    },
    DeliveryPathRule {
        component: Some(".pub-cache"),
        include: false,
    },
    DeliveryPathRule {
        component: Some("__pycache__"),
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
            row.component.is_none_or(|name| {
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


/// Wire format of the delivery evidence policy. Only absent keys predate versioning.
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

/// How much proof a recorded file change must carry before it counts as a delivery source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeliveryEvidencePolicy {
    /// Legacy entries carry no proof either way; a non-empty record list was all they had.
    Legacy,
    /// Current entries must name an admitted path and carry byte evidence proving the change.
    Verified,
    /// An unrecognised version proves nothing, so it never registers.
    Unknown,
}

/// Every policy version resolves to exactly one evidence policy.
// @table:decisions object=DeliveryEvidencePolicy module=ha_types kind=delivery_source
pub const DELIVERY_EVIDENCE_POLICIES: &[(DeliveryPolicyVersion, DeliveryEvidencePolicy)] = &[
    (
        DeliveryPolicyVersion::Missing,
        DeliveryEvidencePolicy::Legacy,
    ),
    (
        DeliveryPolicyVersion::Current,
        DeliveryEvidencePolicy::Verified,
    ),
    (
        DeliveryPolicyVersion::Invalid,
        DeliveryEvidencePolicy::Unknown,
    ),
];

/// The single place that maps a stored policy version onto an evidence policy.
pub fn delivery_evidence_policy(version: DeliveryPolicyVersion) -> DeliveryEvidencePolicy {
    appsdk_table_engine::decide(
        DELIVERY_EVIDENCE_POLICIES,
        appsdk_table_engine::Mode::Unique,
        |(key, _)| *key == version,
        |(_, policy)| Ok(*policy),
    )
    .expect("every delivery policy version has exactly one row")[0]
}

/// The single delivery-source predicate.
///
/// Both registration points ask this one function, so there is exactly one place that
/// decides whether recorded bytes are a delivery source: the write-time registration in the
/// tool loop and the checkpoint reduction in the journal reducer. Anything that cannot prove
/// a real admitted-path byte change fails closed and registers nothing.
pub fn file_changes_prove_delivery(
    changes: &[FileChangeRecord],
    version: DeliveryPolicyVersion,
) -> bool {
    match delivery_evidence_policy(version) {
        DeliveryEvidencePolicy::Legacy => !changes.is_empty(),
        DeliveryEvidencePolicy::Verified => changes.iter().any(|fc| {
            delivery_path_included(Path::new(&fc.path))
                && fc.byte_evidence.as_ref().is_some_and(|e| e.proves_change())
        }),
        DeliveryEvidencePolicy::Unknown => false,
    }
}
