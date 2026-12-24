//! Tier-0 Operator `O09 drawer_sheet_op`: Adaptive Three-Tier Responsive Projection.
//!
//! Single declarative responsive projection driving:
//! - Mobile / Narrow Window (`< 720px`): Pure `#000000` borderless 1-column canvas + top bar
//!   + half/full bottom sheet drawer on demand;
//! - Medium Desktop (`720px .. 1319px`): Docked left `C2 SpaceIndex` (`256px`) + full-width center
//!   stage (`Session` or direct project/global view) + floating right overlay drawer on demand;
//! - Widescreen Desktop (`>= 1320px`): Clean 2-column default (`264px` left + full center stage),
//!   expanding to 3-column (`416px` right focused drawer) only when an inspector/picker/settings
//!   drawer is explicitly opened.

use serde::{Deserialize, Serialize};

pub const DESKTOP_DOCK_BREAKPOINT_PX: u32 = 720;
pub const DESKTOP_THREE_COL_BREAKPOINT_PX: u32 = 1320;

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
    ModelPicker,
    McpPicker,
    AllowedPaths,
    CeoPulseApprovals,
    ContextLayers,
    MediaPreview,
    HtmlPreview,
    MarkdownPreview,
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
    pub right_drawer_overlay_open: bool,
    pub bottom_drawer_sheet_open: bool,
    pub bottom_drawer_fullscreen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DrawerSheetState {
    pub viewport_width_px: u32,
    pub left_sheet_open: bool,
    pub left_sidebar_collapsed: bool,
    pub drawer_open: bool,
    pub drawer_fullscreen: bool,
    pub drawer_kind: DrawerKind,
    pub active_panel_tab: String,
    pub settings_layer: SettingsLayer,
    pub settings_server_tab: String,
}

impl DrawerSheetState {
    pub fn new(viewport_width_px: u32) -> Self {
        Self {
            viewport_width_px,
            left_sheet_open: false,
            left_sidebar_collapsed: false,
            drawer_open: false,
            drawer_fullscreen: false,
            drawer_kind: if viewport_width_px >= DESKTOP_DOCK_BREAKPOINT_PX {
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
        if self.viewport_width_px >= DESKTOP_DOCK_BREAKPOINT_PX {
            self.left_sidebar_collapsed = !self.left_sidebar_collapsed;
            self.left_sheet_open = false;
        } else {
            self.left_sheet_open = !self.left_sheet_open;
            if self.left_sheet_open {
                self.drawer_open = false;
            }
        }
    }

    pub fn close_overlays(&mut self) {
        self.left_sheet_open = false;
        self.drawer_open = false;
        self.drawer_fullscreen = false;
    }

    /// Evaluates the 3-tier responsive shell projection from current viewport width and open state.
    pub const fn project(&self) -> ShellProjection {
        if self.viewport_width_px >= DESKTOP_THREE_COL_BREAKPOINT_PX {
            ShellProjection {
                form_factor: ShellFormFactor::DesktopDockedSplit,
                show_top_left_trigger: self.left_sidebar_collapsed,
                left_space_docked: !self.left_sidebar_collapsed,
                left_sheet_overlay_open: false,
                right_drawer_docked: self.drawer_open,
                right_drawer_overlay_open: false,
                bottom_drawer_sheet_open: false,
                bottom_drawer_fullscreen: false,
            }
        } else if self.viewport_width_px >= DESKTOP_DOCK_BREAKPOINT_PX {
            ShellProjection {
                form_factor: ShellFormFactor::DesktopDockedSplit,
                show_top_left_trigger: self.left_sidebar_collapsed,
                left_space_docked: !self.left_sidebar_collapsed,
                left_sheet_overlay_open: false,
                right_drawer_docked: false,
                right_drawer_overlay_open: self.drawer_open,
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
                right_drawer_overlay_open: false,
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
    fn projects_mobile_medium_desktop_overlay_and_widescreen_docked_columns() {
        let desktop_boot = DrawerSheetState::new(1440);
        assert!(!desktop_boot.drawer_open);
        assert!(!desktop_boot.project().right_drawer_docked);
        assert!(desktop_boot.project().left_space_docked);

        let mut mobile = DrawerSheetState::new(392);
        assert_eq!(mobile.project().form_factor, ShellFormFactor::MobileFourCorner);
        assert!(!mobile.project().bottom_drawer_sheet_open);

        mobile.toggle_left_space_sheet();
        assert!(mobile.project().left_sheet_overlay_open);

        mobile.open_settings(SettingsLayer::ClientConnectionAndAccount);
        let mp = mobile.project();
        assert!(!mp.left_sheet_overlay_open);
        assert!(mp.bottom_drawer_sheet_open);

        // Compact 16:9 tablet (800px): left sidebar stays docked, not collapsed into a drawer.
        mobile.viewport_width_px = 800;
        let tab = mobile.project();
        assert_eq!(tab.form_factor, ShellFormFactor::DesktopDockedSplit);
        assert!(tab.left_space_docked);
        assert!(!tab.show_top_left_trigger);

        // Medium desktop (960px): left docked, right drawer overlays without squeezing center chat
        mobile.viewport_width_px = 960;
        let med = mobile.project();
        assert_eq!(med.form_factor, ShellFormFactor::DesktopDockedSplit);
        assert!(med.left_space_docked);
        assert!(!med.right_drawer_docked);
        assert!(med.right_drawer_overlay_open);

        // Widescreen desktop (1440px): both left space and right drawer dock cleanly when opened
        mobile.viewport_width_px = 1440;
        let dp = mobile.project();
        assert_eq!(dp.form_factor, ShellFormFactor::DesktopDockedSplit);
        assert!(dp.left_space_docked);
        assert!(dp.right_drawer_docked);
        assert!(!dp.right_drawer_overlay_open);
        assert!(!dp.show_top_left_trigger);
    }
}
