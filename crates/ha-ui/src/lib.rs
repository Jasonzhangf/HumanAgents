//! `crates/ha-ui` — Pure Rust → WebAssembly UI V2 Core for HumanAgent.
//!
//! Strictly implements the 3-tier chip-based ablation architecture (`docs/ui-v2/README.md`)
//! replacing `docs/ui/`'s 87 handwritten `.js` files (43,342 lines):
//! - **Tier 0 (`icons` + `ops`)**: 42 bespoke flat planar `20x20` white/gray SVG icons with
//!   strict two-color status micro-dots (`#22c55e` green = normal, `#ef4444` red = abnormal, zero blue),
//!   1:1 bound to `ha_config::TOOL_DISPLAY_TABLE`, plus all 12 shared base operators (`O01`..`O12`).
//! - **Tier 1 (`micro_chips`)**: 10 shared micro-chips (`MC01`..`MC10`) built strictly on `O01`..`O12`.
//! - **Tier 2 (`store` + `chips`)**: Unified `UiV2AppStore` and all 7 composite business surface
//!   chips (`C1 AppShellChip` .. `C7 DualLayerSettingsChip`) composed via `UiCircuit2`/`UiCircuit3`.
//! - **Host ABI (`wasm_abi`)**: Zero-NPM `wasm32-unknown-unknown` C-ABI boundary shared across Web,
//!   macOS/iOS (`WKWebView`), Android (`WebView`), and HarmonyOS NEXT (`ArkWeb`).

pub mod chips;
pub mod icons;
pub mod micro_chips;
pub mod ops;
pub mod store;
pub mod wasm_abi;

pub use chips::*;
pub use icons::*;
pub use micro_chips::*;
pub use ops::*;
pub use store::*;
pub use wasm_abi::*;
