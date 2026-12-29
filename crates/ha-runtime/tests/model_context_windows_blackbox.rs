use ha_runtime::KernelRuntime;
use serde_json::json;
use std::path::PathBuf;

fn make_temp_runtime(tag: &str, settings: serde_json::Value) -> (std::sync::Arc<KernelRuntime>, PathBuf) {
    let dir = PathBuf::from(ha_types::test_tmp_root()).join(format!(
        "ha-model-windows-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create temp data root");
    std::fs::write(
        dir.join("runtime-settings.json"),
        serde_json::to_string_pretty(&settings).unwrap(),
    )
    .expect("seed runtime settings");
    let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    (KernelRuntime::new(cfg, true), dir)
}

#[test]
fn model_context_windows_resolve_by_provider_model_and_reload() {
    let (rt, dir) = make_temp_runtime(
        "resolve",
        json!({
            "modelContextWindows": {
                "rcc/gpt-5.4": 400000,
                "claude-sonnet-4-6": 1000000,
                "prov-only": 123456,
                "bad-small": 1000
            }
        }),
    );
    let fallback = rt.context_window_tokens();
    assert_eq!(
        rt.context_window_tokens_for_route(Some("rcc"), Some("gpt-5.4")),
        400000
    );
    assert_eq!(
        rt.context_window_tokens_for_route(Some("RCC"), Some("GPT-5.4")),
        400000
    );
    assert_eq!(
        rt.context_window_tokens_for_route(Some("other"), Some("claude-sonnet-4-6")),
        1000000
    );
    assert_eq!(
        rt.context_window_tokens_for_route(Some("prov-only"), Some("any-model")),
        123456
    );
    assert_eq!(
        rt.context_window_tokens_for_route(Some("bad-small"), Some("bad-small")),
        fallback
    );
    assert_eq!(
        rt.context_window_tokens_for_route(Some("unknown"), Some("unknown")),
        fallback
    );

    std::fs::write(
        dir.join("runtime-settings.json"),
        serde_json::to_string_pretty(&json!({
            "modelContextWindows": { "rcc/gpt-5.4": 512000 }
        }))
        .unwrap(),
    )
    .expect("update runtime settings");
    rt.reload_runtime_settings_from_disk()
        .expect("reload runtime settings");
    assert_eq!(
        rt.context_window_tokens_for_route(Some("rcc"), Some("gpt-5.4")),
        512000
    );
    assert_eq!(
        rt.context_window_tokens_for_route(Some("other"), Some("claude-sonnet-4-6")),
        fallback
    );
}
