use ha_operators::daemon_permission_op::{
    resolve_macos_signing_identity, validate_macos_codesign_verify_output,
};
use std::fs;
use std::path::Path;

#[test]
fn daemon_service_install_never_uses_adhoc_codesign() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let src = fs::read_to_string(repo_root.join("crates/ha-server/src/daemon/service_install.rs"))
        .expect("read service_install.rs");
    assert!(
        !src.contains("\"-\",\n            \"--identifier\""),
        "service_install.rs must never hardcode ad-hoc codesign ('-')"
    );
    assert!(
        src.contains("resolve_macos_signing_identity"),
        "service_install.rs must delegate signing identity selection to daemon_permission_op::resolve_macos_signing_identity"
    );
    assert!(
        src.contains("validate_macos_codesign_verify_output"),
        "service_install.rs must validate codesign -dv output against ad-hoc"
    );
}

#[test]
fn signing_policy_rejects_adhoc_and_prefers_apple_certificate() {
    assert!(resolve_macos_signing_identity(Some("-"), "").is_err());
    assert!(resolve_macos_signing_identity(Some("adhoc"), "").is_err());
    assert!(resolve_macos_signing_identity(Some("ad-hoc"), "").is_err());

    let sample = r#"
  1) 68A9727C718D0F91D0F1AB3BF580A9C98333CF21 "ZTerm Local Code Signing"
  2) 46132DEF70D4C4C52D3E1D983FD58EA1943402F6 "Apple Development: 2094423@qq.com (KP5U6FRSFY)"
     2 valid identities found
"#;
    assert_eq!(
        resolve_macos_signing_identity(None, sample).unwrap(),
        "46132DEF70D4C4C52D3E1D983FD58EA1943402F6"
    );
    assert!(resolve_macos_signing_identity(None, "0 valid identities found").is_err());
    assert!(validate_macos_codesign_verify_output("Signature=adhoc\n").is_err());
    assert!(
        validate_macos_codesign_verify_output(
            "Authority=Apple Development: 2094423@qq.com (KP5U6FRSFY)\nTeamIdentifier=7UH9F8D28A"
        )
        .is_ok()
    );
}
