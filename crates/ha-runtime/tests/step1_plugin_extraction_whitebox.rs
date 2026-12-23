use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use std::path::Path;

#[tokio::test]
async fn step1_runtime_core_has_no_hardcoded_qqbot_pi_agy_modules_and_uses_plugin_registry() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src_dir = manifest_dir.join("src");
    assert!(
        !src_dir.join("qqbot.rs").exists(),
        "qqbot.rs must be extracted out of ha-runtime core into ha-plugins"
    );
    assert!(
        !src_dir.join("ext_cli_common.rs").exists(),
        "ext_cli_common.rs must be extracted out of ha-runtime core into ha-plugins"
    );
    assert!(
        !src_dir.join("pi_backend").exists(),
        "pi_backend/ must be extracted out of ha-runtime core into ha-plugins"
    );
    assert!(
        !src_dir.join("agy_backend").exists(),
        "agy_backend/ must be extracted out of ha-runtime core into ha-plugins"
    );

    let cargo_toml = std::fs::read_to_string(manifest_dir.join("Cargo.toml")).unwrap();
    assert!(
        !cargo_toml.contains("ha-plugins"),
        "ha-runtime must remain completely independent of ha-plugins"
    );

    let dir = std::env::temp_dir().join(format!(
        "ha-step1-plugin-wb-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);

    // Without ha-plugins mounted, core runtime reports zero CLI/gateway plugins installed
    // and fails closed cleanly instead of embedding external bot/CLI implementations.
    assert_eq!(rt.registered_cli_backend_ids(), Vec::<&'static str>::new());
    assert_eq!(rt.registered_edge_gateway_ids(), Vec::<&'static str>::new());
    let st = rt.qqbot_status().await;
    assert_eq!(st["pluginLoaded"], false);
    assert!(rt.qqbot_send(Some("hi"), None, None, None).await.is_err());

    let _ = std::fs::remove_dir_all(&dir);
}
