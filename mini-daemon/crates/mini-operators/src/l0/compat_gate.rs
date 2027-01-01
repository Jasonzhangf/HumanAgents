// @chip:circuit-pure
//! L0 SemVer protocol & capability Fail-Closed negotiation chip.
//!
//! Delegates strict SemVer parsing, capability bitmask encoding, and
//! protocol/kernel/capability negotiation to `pipeline_runtime::operators::compat`.

use mini_config::{
    CompatHandshake, CompatManifest, CompatNegotiationResult, CompatNegotiationStatus, SemVer,
    KERNEL_PROTOCOL_MAJOR, KERNEL_PROTOCOL_MINOR, KERNEL_VERSION,
};
use pipeline_runtime::operators::{
    cmp::eq,
    compat::{
        self as core_compat, CompatPolicy as CoreCompatPolicy, CompatRequest as CoreCompatRequest,
        CompatVerdict, SemVer as CoreSemVer,
    },
    logic::{and, not, or},
    mux::{mux2, mux2_owned, require},
};

/// Cold policy governing kernel SemVer compatibility negotiation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompatPolicy {
    pub kernel_version: SemVer,
    pub protocol_major: u32,
    pub protocol_minor: u32,
    pub required_caps_mask: u64,
    pub optional_caps_mask: u64,
    pub fail_closed_on_missing_cap: bool,
}

pub const DEFAULT_COMPAT_POLICY: CompatPolicy = CompatPolicy {
    kernel_version: SemVer::KERNEL,
    protocol_major: KERNEL_PROTOCOL_MAJOR,
    protocol_minor: KERNEL_PROTOCOL_MINOR,
    required_caps_mask: 0,
    optional_caps_mask: u64::MAX,
    fail_closed_on_missing_cap: true,
};

/// Compact `Copy` wire for L0 compatibility negotiation (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompatWire {
    pub plugin_major: u32,
    pub plugin_minor: u32,
    pub min_kernel: SemVer,
    pub max_kernel: Option<SemVer>,
    pub provided_caps_mask: u64,
    pub required_caps_mask: u64,
    pub status: CompatNegotiationStatus,
}

const _: () = assert!(std::mem::size_of::<CompatWire>() <= 64);

impl CompatWire {
    pub const fn new(
        plugin_major: u32,
        plugin_minor: u32,
        min_kernel: SemVer,
        max_kernel: Option<SemVer>,
        provided_caps_mask: u64,
        required_caps_mask: u64,
    ) -> Self {
        Self {
            plugin_major,
            plugin_minor,
            min_kernel,
            max_kernel,
            provided_caps_mask,
            required_caps_mask,
            status: CompatNegotiationStatus::Compatible,
        }
    }
}

const MAX_SEMVER: CoreSemVer = CoreSemVer::new(u32::MAX, u32::MAX, u32::MAX);

#[inline(always)]
const fn to_core_semver(v: SemVer) -> CoreSemVer {
    CoreSemVer::new(v.major, v.minor, v.patch)
}

#[inline(always)]
fn eval_core_verdict(
    policy: &CompatPolicy,
    min_kernel: SemVer,
    max_kernel: Option<SemVer>,
    plugin_major: u32,
    plugin_minor: u32,
    provided_caps: u64,
    required_caps: u64,
) -> Result<CompatVerdict, &'static str> {
    let core_policy = CoreCompatPolicy {
        protocol_major: policy.protocol_major,
        min_protocol_minor: 0,
        max_protocol_minor: policy.protocol_minor,
        min_kernel: to_core_semver(min_kernel),
        max_kernel: max_kernel.map(to_core_semver).unwrap_or(MAX_SEMVER),
        required_capabilities: required_caps,
    };
    let req = CoreCompatRequest {
        protocol_major: plugin_major,
        protocol_minor: plugin_minor,
        kernel: to_core_semver(policy.kernel_version),
        provided_capabilities: provided_caps,
    };
    core_compat::negotiate_compat(&core_policy, &req)
}

/// Pure helper converting `core_compat::parse_semver_strict` into `mini_config::SemVer`.
pub fn parse_semver_strict(raw: &str) -> Result<SemVer, &'static str> {
    core_compat::parse_semver_strict(raw)
        .map(|v| SemVer::new(v.major, v.minor, v.patch))
        .map_err(|err| mux2(eq(err, "COMPAT_SEMVER_OVERFLOW"), "PARSE_SEMVER_OVERFLOW", err))
}

/// Encode string capabilities (trimmed, ASCII case-insensitive) into a 64-bit mask.
pub fn encode_capability_mask(caps: &[String], catalog: &[&str]) -> u64 {
    let lower_catalog_owned: Vec<String> = catalog.iter().map(|s| s.trim().to_ascii_lowercase()).collect();
    let lower_catalog: Vec<&str> = lower_catalog_owned.iter().map(String::as_str).collect();
    let lower_caps: Vec<String> = caps.iter().map(|s| s.trim().to_ascii_lowercase()).collect();
    core_compat::encode_capability_mask(&lower_caps, &lower_catalog)
}

/// Step 1: Verify protocol major match and monotonic minor version compatibility.
pub fn compat_check_protocol(policy: &CompatPolicy, wire: CompatWire) -> Result<CompatWire, String> {
    let verdict = eval_core_verdict(
        policy,
        wire.min_kernel,
        Some(wire.min_kernel),
        wire.plugin_major,
        wire.plugin_minor,
        0,
        0,
    )
    .map_err(str::to_string)?;
    require(
        not(eq(verdict, CompatVerdict::ProtocolMajorMismatch)),
        "COMPAT_PROTOCOL_MAJOR_MISMATCH",
    )
    .map_err(str::to_string)?;
    require(
        not(eq(verdict, CompatVerdict::ProtocolMinorUnsupported)),
        "COMPAT_PROTOCOL_MINOR_UNSUPPORTED",
    )
    .map_err(str::to_string)?;
    Ok(wire)
}

/// Step 2: Verify kernel SemVer lies inside `[min_kernel_compat, max_kernel_compat]`.
pub fn compat_check_kernel_range(
    policy: &CompatPolicy,
    wire: CompatWire,
) -> Result<CompatWire, String> {
    let verdict = eval_core_verdict(
        policy,
        wire.min_kernel,
        wire.max_kernel,
        policy.protocol_major,
        policy.protocol_minor,
        0,
        0,
    )
    .map_err(|_| "COMPAT_KERNEL_VERSION_OUT_OF_RANGE".to_string())?;
    require(
        not(eq(verdict, CompatVerdict::KernelOutOfRange)),
        "COMPAT_KERNEL_VERSION_OUT_OF_RANGE",
    )
    .map_err(str::to_string)?;
    Ok(wire)
}

/// Step 3: Verify capability bits satisfy both policy and manifest requirements (Fail-Closed).
pub fn compat_check_capabilities(
    policy: &CompatPolicy,
    mut wire: CompatWire,
) -> Result<CompatWire, String> {
    let required = policy.required_caps_mask | wire.required_caps_mask;
    let has_missing = core_compat::missing_capabilities_mask(required, wire.provided_caps_mask) != 0;
    let rejected = and(has_missing, policy.fail_closed_on_missing_cap);
    require(not(rejected), "COMPAT_MISSING_REQUIRED_CAPABILITY").map_err(str::to_string)?;
    wire.status = mux2(
        has_missing,
        CompatNegotiationStatus::DegradedCapabilities,
        CompatNegotiationStatus::Compatible,
    );
    Ok(wire)
}

/// Pure single-call negotiation over compact `CompatWire`.
pub fn negotiate_compat(policy: &CompatPolicy, wire: CompatWire) -> Result<CompatWire, String> {
    compat_check_protocol(policy, wire)
        .and_then(|w| compat_check_kernel_range(policy, w))
        .and_then(|w| compat_check_capabilities(policy, w))
}

fn build_malformed_result(reason: &str) -> CompatNegotiationResult {
    CompatNegotiationResult {
        compatible: false,
        status: CompatNegotiationStatus::MalformedVersion,
        negotiated_protocol_major: KERNEL_PROTOCOL_MAJOR,
        negotiated_protocol_minor: KERNEL_PROTOCOL_MINOR,
        kernel_version: KERNEL_VERSION.to_string(),
        granted_capabilities: Vec::new(),
        missing_capabilities: Vec::new(),
        reason: Some(reason.to_string()),
        extra: Default::default(),
    }
}

/// Full string-level SemVer + capability negotiation over `CompatManifest`.
pub fn negotiate_compat_manifest(
    policy: &CompatPolicy,
    manifest: &CompatManifest,
    required_caps: &[&str],
) -> CompatNegotiationResult {
    let min_res = parse_semver_strict(&manifest.min_kernel_compat);
    let max_res = manifest
        .max_kernel_compat
        .as_deref()
        .map(parse_semver_strict)
        .transpose();

    min_res
        .and_then(|min_v| max_res.map(|max_v| (min_v, max_v)))
        .map(|(min_v, max_v)| {
            let missing_capabilities: Vec<String> = required_caps
                .iter()
                .filter(|req| {
                    let trimmed = req.trim();
                    let present = manifest.capability_set.iter().fold(false, |acc, cap| {
                        or(acc, cap.eq_ignore_ascii_case(trimmed))
                    });
                    not(present)
                })
                .map(|s| (*s).to_string())
                .collect();
            let granted_capabilities: Vec<String> = manifest.capability_set.clone();
            let required_flag = u64::from(not(missing_capabilities.is_empty()));

            let verdict = eval_core_verdict(
                policy,
                min_v,
                max_v,
                manifest.protocol_major,
                manifest.protocol_minor,
                0,
                required_flag,
            )
            .unwrap_or(CompatVerdict::KernelOutOfRange);

            let is_major = eq(verdict, CompatVerdict::ProtocolMajorMismatch);
            let is_minor = eq(verdict, CompatVerdict::ProtocolMinorUnsupported);
            let is_kernel = eq(verdict, CompatVerdict::KernelOutOfRange);
            let is_caps = eq(verdict, CompatVerdict::MissingCapabilities);

            let status = mux2(
                is_major,
                CompatNegotiationStatus::IncompatibleProtocolMajor,
                mux2(
                    is_minor,
                    CompatNegotiationStatus::IncompatibleProtocolMajor,
                    mux2(
                        is_kernel,
                        CompatNegotiationStatus::IncompatibleKernelVersion,
                        mux2(
                            is_caps,
                            CompatNegotiationStatus::DegradedCapabilities,
                            CompatNegotiationStatus::Compatible,
                        ),
                    ),
                ),
            );
            let compatible = eq(verdict, CompatVerdict::Compatible)
                || and(is_caps, not(policy.fail_closed_on_missing_cap));
            let reason = mux2_owned(
                compatible,
                None,
                Some(
                    mux2(
                        is_major,
                        "protocol major mismatch",
                        mux2(
                            is_minor,
                            "protocol minor newer than kernel",
                            mux2(
                                is_kernel,
                                "kernel version outside [min_kernel_compat, max_kernel_compat]",
                                "missing required capabilities",
                            ),
                        ),
                    )
                    .to_string(),
                ),
            );

            CompatNegotiationResult {
                compatible,
                status,
                negotiated_protocol_major: policy.protocol_major,
                negotiated_protocol_minor: policy.protocol_minor.min(manifest.protocol_minor),
                kernel_version: format!(
                    "{}.{}.{}",
                    policy.kernel_version.major,
                    policy.kernel_version.minor,
                    policy.kernel_version.patch
                ),
                granted_capabilities,
                missing_capabilities,
                reason,
                extra: Default::default(),
            }
        })
        .unwrap_or_else(build_malformed_result)
}

/// Convenience wrapper for Sidecar `plugin.handshake` payloads.
pub fn negotiate_compat_handshake(
    policy: &CompatPolicy,
    handshake: &CompatHandshake,
    required_caps: &[&str],
) -> CompatNegotiationResult {
    let manifest = CompatManifest {
        protocol_major: handshake.protocol_major,
        protocol_minor: handshake.protocol_minor,
        min_kernel_compat: handshake.min_kernel_compat.clone(),
        max_kernel_compat: handshake.max_kernel_compat.clone(),
        capability_set: handshake.capability_set.clone(),
        extra: Default::default(),
    };
    negotiate_compat_manifest(policy, &manifest, required_caps)
}
