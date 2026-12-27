use ha_config::{resolve_kernel_config, ConfigOverrides, SubagentDefaultConfig};
use ha_runtime::KernelRuntime;
use std::path::PathBuf;

#[test]
fn update_ceo_provider_override_persists_and_clears_effort_without_clobbering_model() {
    let tmp = PathBuf::from(format!(
        "/Volumes/extension/tmp/humanagent/ceo-effort-test-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&tmp).expect("create temp data root");
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    rt.update_ceo_provider_override(Some("rcc-responses".into()), Some("gpt-5.4".into()), None)
        .expect("set ceo model");
    let patch_xhigh = SubagentDefaultConfig {
        effort: Some("xhigh".into()),
        ..Default::default()
    };
    let view = rt
        .update_ceo_provider_override(None, None, Some(&patch_xhigh))
        .expect("set ceo effort");
    assert_eq!(view["subagentDefaults"]["ceo"]["model"], "gpt-5.4");
    assert_eq!(view["subagentDefaults"]["ceo"]["effort"], "xhigh");

    let patch_clear = SubagentDefaultConfig {
        effort: Some("".into()),
        ..Default::default()
    };
    let cleared = rt
        .update_ceo_provider_override(None, None, Some(&patch_clear))
        .expect("clear ceo effort");
    assert_eq!(cleared["subagentDefaults"]["ceo"]["model"], "gpt-5.4");
    assert!(cleared["subagentDefaults"]["ceo"].get("effort").is_none());

    std::fs::remove_dir_all(&tmp).expect("cleanup temp data root");
}
