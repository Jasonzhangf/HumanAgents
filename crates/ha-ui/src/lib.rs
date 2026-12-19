//! `crates/ha-ui` — Pure Rust → WebAssembly UI V2 Core for HumanAgent.
//!
//! Wave UI-1 establishes the frozen foundation before micro-chip and composite-chip migration:
//! - `icons` (`O02 icon_glyph_op`): 42 bespoke flat planar `20x20` white/gray SVG icons with
//!   strict two-color status micro-dots (`#22c55e` green = normal, `#ef4444` red = abnormal, zero blue),
//!   1:1 bound to `ha_config::TOOL_DISPLAY_TABLE`.
//! - `ops`: All 12 Tier-0 shared base operators (`O01`..`O12`), directly reusing `ha-types`
//!   (`TaskSnapshot`, `JsonOpArgs`) and `ha-config` (`HTTP_UI_OP_CONTRACT_TABLE`, `TOOL_DISPLAY_TABLE`).
//! - `wasm_abi`: Zero-NPM `wasm32-unknown-unknown` C-ABI host boundary shared across Web,
//!   macOS/iOS (`WKWebView`), Android (`WebView`), and HarmonyOS NEXT (`ArkWeb`).

pub mod icons;
pub mod ops;
pub mod wasm_abi;

pub use icons::*;
pub use ops::*;
pub use wasm_abi::*;
