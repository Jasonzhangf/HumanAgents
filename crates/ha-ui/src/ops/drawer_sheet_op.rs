//! Tier-0 Operator `O09 drawer_sheet_op`: Adaptive Four-Tier Responsive Projection.
//!
//! Single declarative responsive projection driving:
//! - Compact / Phone (`< 600px`): Pure `var(--bg)` borderless 1-column canvas + top bar
//!   + half/full bottom sheet drawer on demand;
//! - Foldable / Small Tablet (`600px .. 1023px`): Docked collapsible left `C2 SpaceIndex` (`240px`)
//!   + center stage + floating right overlay drawer on demand;
//! - Desktop (`1024px .. 1439px`): Docked collapsible left `C2 SpaceIndex` (`260px`)
//!   + center stage + floating right overlay drawer on demand;
//! - Wide Desktop (`>= 1440px`): Clean 2-column default (left docked + full center stage),
//!   expanding to 3-column (right focused drawer docked) only when explicitly opened.

use serde::{Deserialize, Serialize};

pub const FOLDABLE_SPLIT_BREAKPOINT_PX: u32 = 600;
pub const DESKTOP_DOCK_BREAKPOINT_PX: u32 = 1024;
pub const DESKTOP_THREE_COL_BREAKPOINT_PX: u32 = 1440;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellTier {
    #[default]
    Compact,
    Foldable,
    Desktop,
    Wide,
}

impl ShellTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Foldable => "foldable",
            Self::Desktop => "desktop",
            Self::Wide => "wide",
        }
    }
}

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
    GlobalWorkers,
    ContextLayers,
    MediaPreview,
    HtmlPreview,
    MarkdownPreview,
    ChangesDiff,
    ProjectOrGlobalPanel,
    DualLayerSettings,
    MobileExec,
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
    pub tier: ShellTier,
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
            drawer_kind: if viewport_width_px >= FOLDABLE_SPLIT_BREAKPOINT_PX {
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
        if self.viewport_width_px >= FOLDABLE_SPLIT_BREAKPOINT_PX {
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

    /// Evaluates the 4-tier responsive shell projection from current viewport width and open state.
    pub const fn project(&self) -> ShellProjection {
        if self.viewport_width_px >= DESKTOP_THREE_COL_BREAKPOINT_PX {
            ShellProjection { tier: ShellTier::Wide, form_factor: ShellFormFactor::DesktopDockedSplit, show_top_left_trigger: self.left_sidebar_collapsed, left_space_docked: !self.left_sidebar_collapsed, left_sheet_overlay_open: false, right_drawer_docked: self.drawer_open, right_drawer_overlay_open: false, bottom_drawer_sheet_open: false, bottom_drawer_fullscreen: false, }
        } else if self.viewport_width_px >= DESKTOP_DOCK_BREAKPOINT_PX {
            ShellProjection { tier: ShellTier::Desktop, form_factor: ShellFormFactor::DesktopDockedSplit, show_top_left_trigger: self.left_sidebar_collapsed, left_space_docked: !self.left_sidebar_collapsed, left_sheet_overlay_open: false, right_drawer_docked: false, right_drawer_overlay_open: self.drawer_open, bottom_drawer_sheet_open: false, bottom_drawer_fullscreen: false, }
        } else if self.viewport_width_px >= FOLDABLE_SPLIT_BREAKPOINT_PX {
            ShellProjection { tier: ShellTier::Foldable, form_factor: ShellFormFactor::DesktopDockedSplit, show_top_left_trigger: self.left_sidebar_collapsed, left_space_docked: !self.left_sidebar_collapsed, left_sheet_overlay_open: false, right_drawer_docked: false, right_drawer_overlay_open: self.drawer_open, bottom_drawer_sheet_open: false, bottom_drawer_fullscreen: false, }
        } else {
            ShellProjection { tier: ShellTier::Compact, form_factor: ShellFormFactor::MobileFourCorner, show_top_left_trigger: true, left_space_docked: false, left_sheet_overlay_open: self.left_sheet_open, right_drawer_docked: false, right_drawer_overlay_open: false, bottom_drawer_sheet_open: self.drawer_open, bottom_drawer_fullscreen: self.drawer_open && self.drawer_fullscreen, }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_compact_foldable_desktop_and_wide_tiers() {
        let wide_boot = DrawerSheetState::new(1512);
        let wp_boot = wide_boot.project();
        assert_eq!(wp_boot.tier, ShellTier::Wide);
        assert_eq!(wp_boot.tier.as_str(), "wide");
        assert!(!wide_boot.drawer_open);
        assert!(!wp_boot.right_drawer_docked);
        assert!(wp_boot.left_space_docked);

        // Compact phone (390px): 1-col canvas, left sheet overlay, bottom drawer sheet.
        let mut state = DrawerSheetState::new(390);
        let cp0 = state.project();
        assert_eq!(cp0.tier, ShellTier::Compact);
        assert_eq!(cp0.tier.as_str(), "compact");
        assert_eq!(cp0.form_factor, ShellFormFactor::MobileFourCorner);
        assert!(cp0.show_top_left_trigger);
        assert!(!cp0.left_space_docked);
        assert!(!cp0.bottom_drawer_sheet_open);

        state.toggle_left_space_sheet();
        assert!(state.project().left_sheet_overlay_open);

        state.open_settings(SettingsLayer::ClientConnectionAndAccount);
        let cp1 = state.project();
        assert!(!cp1.left_sheet_overlay_open);
        assert!(cp1.bottom_drawer_sheet_open);

        // Foldable inner screen (768px): left sidebar docked & collapsible, right overlay drawer.
        state.viewport_width_px = 768;
        let fp = state.project();
        assert_eq!(fp.tier, ShellTier::Foldable);
        assert_eq!(fp.tier.as_str(), "foldable");
        assert_eq!(fp.form_factor, ShellFormFactor::DesktopDockedSplit);
        assert!(fp.left_space_docked);
        assert!(!fp.left_sheet_overlay_open);
        assert!(!fp.right_drawer_docked);
        assert!(fp.right_drawer_overlay_open);
        assert!(!fp.show_top_left_trigger);

        state.toggle_left_space_sheet();
        let fp_collapsed = state.project();
        assert!(!fp_collapsed.left_space_docked);
        assert!(fp_collapsed.show_top_left_trigger);
        state.toggle_left_space_sheet();
        assert!(state.project().left_space_docked);

        // Desktop (1280px): left docked, right drawer overlays without squeezing center chat.
        state.viewport_width_px = 1280;
        let dp = state.project();
        assert_eq!(dp.tier, ShellTier::Desktop);
        assert_eq!(dp.tier.as_str(), "desktop");
        assert_eq!(dp.form_factor, ShellFormFactor::DesktopDockedSplit);
        assert!(dp.left_space_docked);
        assert!(!dp.right_drawer_docked);
        assert!(dp.right_drawer_overlay_open);

        // Wide desktop (1512px): both left space and right drawer dock cleanly when opened.
        state.viewport_width_px = 1512;
        let wp = state.project();
        assert_eq!(wp.tier, ShellTier::Wide);
        assert_eq!(wp.form_factor, ShellFormFactor::DesktopDockedSplit);
        assert!(wp.left_space_docked);
        assert!(wp.right_drawer_docked);
        assert!(!wp.right_drawer_overlay_open);
        assert!(!wp.show_top_left_trigger);
    }
}
