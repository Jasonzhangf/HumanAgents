//! Append-Only WAL (`JsonlStore`), COW snapshots, checkpoints, cold archive `.pack.jsonl.idx`,
//! immutable version staging (`N=3` retention), and unified entity ledger persistence.

pub mod archive;
pub mod atomic;
pub mod aux_ledgers;
pub mod config_loader;
pub mod error;
pub(crate) mod idempotency;
pub mod ledger;
mod ledger_cold;
pub mod ledger_snapshot;
pub mod memory_store;
pub mod retention;
pub mod wal;
pub(crate) mod wal_tail;

pub use archive::{append_archive_pack_entry, ArchiveIndexCache, ArchivePackSlice};
pub use atomic::{
    atomic_write_bytes, atomic_write_json, atomic_write_ptr, create_immutable_version_dir,
    prune_version_dirs, read_json_optional, read_ptr, read_slot_pins, stage_declarative_version,
    stage_plugin_version, stage_version_dir, validate_safe_rel_path, validate_safe_segment,
};
pub use aux_ledgers::ChatHistoryTailPage;
pub use config_loader::{kernel_config_from_toml_map, load_rcc_config, parse_simple_toml};
pub use error::{StoreError, StoreResult};
pub use ledger::{EntityRecord, LeaseState, RuntimeSnapshot};
pub use memory_store::{
    advance_consolidation_watermark, delete_tagged_memory, list_tagged_memory_index,
    load_consolidation_watermark, read_tagged_memory_detail, render_l1_memory_context,
    upsert_tagged_memory, ConsolidationWatermark, MemoryScope, TaggedMemoryIndexRow,
    TaggedMemoryUpsert,
};
pub use mini_config::storage_memory_policy::{
    is_interactive_chat_filename, normalize_and_validate_memory_tags, CORE_MEMORY_TAGS,
    DEFAULT_BACKSTOP_DAYS, DEFAULT_RETENTION_DAYS,
};
pub use retention::{
    offload_terminal_task_dir, run_retention_cleanup, RetentionCleanupOptions,
    RetentionCleanupReport,
};
pub use wal::{
    parse_journal_lenient, parse_jsonl_crash_tolerant, CorruptLine, JsonlReplay, JsonlStore,
};

use std::path::{Path, PathBuf};

/// Root directory handle retained for backward compatibility with Phase A callers.
#[derive(Debug, Clone)]
pub struct MiniStoreRoot {
    root: PathBuf,
}

impl MiniStoreRoot {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn path(&self) -> &Path {
        &self.root
    }

    pub fn open_store(&self) -> JsonlStore {
        JsonlStore::new(&self.root)
    }
}
