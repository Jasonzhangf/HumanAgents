//! Tier-0 Operator `O09 drawer_sheet_op`: Adaptive Four-Corner Bottom Drawer ↔ Widescreen Side-Dock Projection.
//!
//! Single declarative `UI_SHELL_PROJECTION_TABLE` driving both:
//! - Mobile / Narrow Floating Window (`<= 820px`): Pure `#000000` borderless canvas + Four-Corner
//!   origin entrypoints + half/full bottom sheet drawer;
//! - Desktop Widescreen (`> 820px`): Same Rust WASM state projected into docked left space column
//!   + center stream + optional docked right inspector/settings column.
//!
//! Replaces `panel-lifecycle.js`, `mobile-select-sheet.js`, and 7 separate modal controllers.

use serde::{Deserialize, Serialize};

pub const DESKTOP_DOCK_BREAKPOINT_PX: u32 = 821;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellFormFactor {
    #[default]
    MobileFourCorner,
    DesktopDockedSplit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawerKind {
    #[default]
    BentoHub,
    ComposerInject,
    CeoPulseApprovals,
    ContextLayers,
    MediaPreview,
    HtmlPreview,
    ChangesDiff,
    ProjectOrGlobalPanel,
    DualLayerSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsLayer {
    #[default]
    ClientConnectionAndAccount,
    RemoteServerAndProviders,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellProjection {
    pub form_factor: ShellFormFactor,
    pub show_top_left_trigger: bool,
    pub left_space_docked: bool,
    pub left_sheet_overlay_open: bool,
    pub right_drawer_docked: bool,
    pub bottom_drawer_sheet_open: bool,
    pub bottom_drawer_fullscreen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DrawerSheetState {
    pub viewport_width_px: u32,
    pub left_sheet_open: bool,
    pub drawer_open: bool,
    pub drawer_fullscreen: bool,
    pub drawer_kind: DrawerKind,
    pub active_panel_tab: String,
    pub settings_layer: SettingsLayer,
    pub settings_server_tab: String,
}

impl DrawerSheetState {
    pub fn new(viewport_width_px: u32) -> Self {
        let is_desktop = viewport_width_px >= DESKTOP_DOCK_BREAKPOINT_PX;
        Self {
            viewport_width_px,
            left_sheet_open: false,
            drawer_open: is_desktop,
            drawer_fullscreen: false,
            drawer_kind: if is_desktop {
                DrawerKind::ProjectOrGlobalPanel
            } else {
                DrawerKind::BentoHub
            },
            active_panel_tab: "board".to_string(),
            settings_layer: SettingsLayer::ClientConnectionAndAccount,
            settings_server_tab: "providers".to_string(),
        }
    }

    pub fn open_drawer(&mut self, kind: DrawerKind, fullscreen: bool) {
        self.drawer_kind = kind;
        self.drawer_open = true;
        self.drawer_fullscreen = fullscreen;
        self.left_sheet_open = false;
    }

    pub fn open_settings(&mut self, layer: SettingsLayer) {
        self.settings_layer = layer;
        self.open_drawer(DrawerKind::DualLayerSettings, false);
    }

    pub fn toggle_left_space_sheet(&mut self) {
        self.left_sheet_open = !self.left_sheet_open;
        if self.left_sheet_open && self.viewport_width_px < DESKTOP_DOCK_BREAKPOINT_PX {
            self.drawer_open = false;
        }
    }

    pub fn close_overlays(&mut self) {
        self.left_sheet_open = false;
        self.drawer_open = false;
        self.drawer_fullscreen = false;
    }

    /// Evaluates the responsive shell projection from current viewport width and open state.
    pub const fn project(&self) -> ShellProjection {
        if self.viewport_width_px >= DESKTOP_DOCK_BREAKPOINT_PX {
            ShellProjection {
                form_factor: ShellFormFactor::DesktopDockedSplit,
                show_top_left_trigger: false,
                left_space_docked: true,
                left_sheet_overlay_open: false,
                right_drawer_docked: self.drawer_open,
                bottom_drawer_sheet_open: false,
                bottom_drawer_fullscreen: false,
            }
        } else {
            ShellProjection {
                form_factor: ShellFormFactor::MobileFourCorner,
                show_top_left_trigger: true,
                left_space_docked: false,
                left_sheet_overlay_open: self.left_sheet_open,
                right_drawer_docked: false,
                bottom_drawer_sheet_open: self.drawer_open,
                bottom_drawer_fullscreen: self.drawer_open && self.drawer_fullscreen,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_same_state_to_mobile_bottom_drawer_and_desktop_docked_columns() {
        let mut mobile = DrawerSheetState::new(392);
        assert_eq!(mobile.project().form_factor, ShellFormFactor::MobileFourCorner);
        assert!(!mobile.project().bottom_drawer_sheet_open);

        mobile.toggle_left_space_sheet();
        assert!(mobile.project().left_sheet_overlay_open);

        // Opening settings on mobile closes left sheet and opens bottom drawer on Client layer
        mobile.open_settings(SettingsLayer::ClientConnectionAndAccount);
        let mp = mobile.project();
        assert!(!mp.left_sheet_overlay_open);
        assert!(mp.bottom_drawer_sheet_open);

        // Expanding viewport to desktop 1280px docks left space & right drawer automatically
        mobile.viewport_width_px = 1280;
        let dp = mobile.project();
        assert_eq!(dp.form_factor, ShellFormFactor::DesktopDockedSplit);
        assert!(dp.left_space_docked);
        assert!(dp.right_drawer_docked);
        assert!(!dp.show_top_left_trigger);
    }
}
