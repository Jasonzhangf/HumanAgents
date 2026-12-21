use ha_types::task_projection_core::BoardLane;
use ha_ui::dispatch_ui_command_json;
use serde_json::json;

#[test]
fn blackbox_ui_public_entry_and_shared_core_types_are_available() {
    let boot = dispatch_ui_command_json(&json!({ "cmd": "boot", "viewport_width_px": 1280 }).to_string());
    let boot_val: serde_json::Value = serde_json::from_str(&boot).unwrap();
    assert_eq!(boot_val["ok"], true);
    let rendered = dispatch_ui_command_json(
        &json!({ "cmd": "render_surface", "surface": "c6" }).to_string(),
    );
    let rendered_val: serde_json::Value = serde_json::from_str(&rendered).unwrap();
    assert_eq!(rendered_val["ok"], true);
    assert_eq!(BoardLane::ReadyForReview.label(), "待验收");
}
