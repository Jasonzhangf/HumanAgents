// @chip:circuit-pure
//! L2 top-level scenario circuits wiring L0/L1 chips with cold `&PolicyTable` inputs.

pub mod board_ticket_parity;
pub mod boot_reconcile;
pub mod dispatch_governance_parity;
pub mod entity_engine;
pub mod journal_turn_parity;
pub mod plugin_lifecycle;
pub mod reasoning_turn;

pub use board_ticket_parity::*;
pub use boot_reconcile::*;
pub use dispatch_governance_parity::*;
pub use entity_engine::*;
pub use journal_turn_parity::*;
pub use plugin_lifecycle::*;
pub use reasoning_turn::*;
