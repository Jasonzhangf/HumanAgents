// @chip:circuit-pure
//! L0 SemVer protocol & capability Fail-Closed negotiation chip.
//!
//! Rejects protocol major mismatch, out-of-range `[min_kernel_compat, max_kernel_compat]`,
//! or missing required capabilities (returning structured `CompatNegotiationResult`).

use mini_config::{
    CompatHandshake, CompatManifest, CompatNegotiationResult, CompatNegotiationStatus, SemVer,
    KERNEL_PROTOCOL_MAJOR, KERNEL_PROTOCOL_MINOR, KERNEL_VERSION,
};
use pipeline_runtime::operators::{
    cmp::{eq, ge, le, lt},
    logic::{and, not, or},
    mux::{mux2, mux2_owned, require},
    parse_gate::parse_semver_core,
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

/// Pure helper converting `parse_semver_core` result into `mini_config::SemVer`.
pub fn parse_semver_strict(raw: &str) -> Result<SemVer, &'static str> {
    parse_semver_core(raw).and_then(|(maj, min, pat)| {
        let maj_u32 = u32::try_from(maj).map_err(|_| "PARSE_SEMVER_OVERFLOW")?;
        let min_u32 = u32::try_from(min).map_err(|_| "PARSE_SEMVER_OVERFLOW")?;
        let pat_u32 = u32::try_from(pat).map_err(|_| "PARSE_SEMVER_OVERFLOW")?;
        Ok(SemVer::new(maj_u32, min_u32, pat_u32))
    })
}

/// Encode string capabilities into a 64-bit mask against a static capability catalog.
pub fn encode_capability_mask(caps: &[String], catalog: &[&str]) -> u64 {
    caps.iter().fold(0u64, |acc, cap| {
        let pos = catalog
            .iter()
            .position(|entry| entry.eq_ignore_ascii_case(cap.trim()));
        let bit = pos
            .filter(|&i| i < 64)
            .map(|i| 1u64 << i)
            .unwrap_or(0u64);
        acc | bit
    })
}

/// Step 1: Verify protocol major match and monotonic minor version compatibility.
pub fn compat_check_protocol(policy: &CompatPolicy, wire: CompatWire) -> Result<CompatWire, String> {
    let major_ok = eq(wire.plugin_major, policy.protocol_major);
    let minor_ok = le(wire.plugin_minor, policy.protocol_minor);
    require(major_ok, "COMPAT_PROTOCOL_MAJOR_MISMATCH").map_err(str::to_string)?;
    require(minor_ok, "COMPAT_PROTOCOL_MINOR_UNSUPPORTED").map_err(str::to_string)?;
    Ok(wire)
}

/// Step 2: Verify kernel SemVer lies inside `[min_kernel_compat, max_kernel_compat]`.
pub fn compat_check_kernel_range(
    policy: &CompatPolicy,
    wire: CompatWire,
) -> Result<CompatWire, String> {
    let min_ok = ge(policy.kernel_version, wire.min_kernel);
    let max_ok = wire
        .max_kernel
        .is_none_or(|upper| le(policy.kernel_version, upper));
    let bounds_ok = wire
        .max_kernel
        .is_none_or(|upper| not(lt(upper, wire.min_kernel)));
    require(
        and(bounds_ok, and(min_ok, max_ok)),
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
    let missing_mask = required & !wire.provided_caps_mask;
    let has_missing = missing_mask != 0;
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

    let pair_res = min_res.and_then(|min_v| max_res.map(|max_v| (min_v, max_v)));
    pair_res
        .map(|(min_v, max_v)| {
            let missing_capabilities: Vec<String> = required_caps
                .iter()
                .filter(|req| {
                    not(manifest
                        .capability_set
                        .iter()
                        .any(|cap| cap.eq_ignore_ascii_case(req.trim())))
                })
                .map(|s| (*s).to_string())
                .collect();
            let granted_capabilities: Vec<String> = manifest.capability_set.clone();

            let major_mismatch = not(eq(manifest.protocol_major, policy.protocol_major));
            let minor_too_new = not(le(manifest.protocol_minor, policy.protocol_minor));
            let min_fail = not(ge(policy.kernel_version, min_v));
            let max_fail = max_v.is_some_and(|upper| not(le(policy.kernel_version, upper)));
            let range_inverted = max_v.is_some_and(|upper| lt(upper, min_v));
            let kernel_fail = or(range_inverted, or(min_fail, max_fail));
            let caps_missing = not(missing_capabilities.is_empty());

            let status = mux2(
                or(major_mismatch, minor_too_new),
                CompatNegotiationStatus::IncompatibleProtocolMajor,
                mux2(
                    kernel_fail,
                    CompatNegotiationStatus::IncompatibleKernelVersion,
                    mux2(
                        caps_missing,
                        CompatNegotiationStatus::DegradedCapabilities,
                        CompatNegotiationStatus::Compatible,
                    ),
                ),
            );
            let compatible = and(
                eq(status, CompatNegotiationStatus::Compatible),
                true,
            ) || and(
                eq(status, CompatNegotiationStatus::DegradedCapabilities),
                not(policy.fail_closed_on_missing_cap),
            );
            let reason = mux2_owned(
                compatible,
                None,
                Some(
                    mux2(
                        major_mismatch,
                        "protocol major mismatch",
                        mux2(
                            minor_too_new,
                            "protocol minor newer than kernel",
                            mux2(
                                kernel_fail,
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
