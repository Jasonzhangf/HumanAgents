// @chip:circuit-pure
//! Table-driven coalescing and deduplication policy for `global:memory`
//! immediate user-correction reviews (`needsUserCorrection=true`).
//! Zero hand-written discrete control flow.

use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};

pub const MAX_MEMORY_CORRECTION_QUEUE: usize = 12;
pub const MEMORY_CORRECTION_COOLDOWN_SECS: i64 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryCorrectionCoalesceDisposition {
    CoalesceIntoExisting,
    SkipRecentDuplicate,
    DropQueueFull,
    SpawnNew,
}

// @table:decisions id=memory_coalesce_op.policy object=MemoryCorrectionCoalesce hit=unique
// Fact vector: [has_active_same_project, has_recent_completed_same_source, queue_at_cap]
pub const MEMORY_CORRECTION_COALESCE_TABLE: &[FlagRow<MemoryCorrectionCoalesceDisposition, 3>] = &[
    FlagRow {
        when: [IS, ANY, ANY],
        out: MemoryCorrectionCoalesceDisposition::CoalesceIntoExisting,
    },
    FlagRow {
        when: [NOT, IS, ANY],
        out: MemoryCorrectionCoalesceDisposition::SkipRecentDuplicate,
    },
    FlagRow {
        when: [NOT, NOT, IS],
        out: MemoryCorrectionCoalesceDisposition::DropQueueFull,
    },
    FlagRow {
        when: [NOT, NOT, NOT],
        out: MemoryCorrectionCoalesceDisposition::SpawnNew,
    },
];

pub fn evaluate_memory_correction_coalesce(
    has_active_same_project: bool,
    has_recent_completed_same_source: bool,
    queue_at_cap: bool,
) -> MemoryCorrectionCoalesceDisposition {
    FlagRowPolicy {
        rules: MEMORY_CORRECTION_COALESCE_TABLE,
    }
    .decide([
        has_active_same_project,
        has_recent_completed_same_source,
        queue_at_cap,
    ])
    .expect("exhaustive unique MemoryCorrectionCoalesce table")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_correction_coalesce_table_covers_all_8_combinations() {
        for has_recent in [false, true] {
            for at_cap in [false, true] {
                assert_eq!(
                    evaluate_memory_correction_coalesce(true, has_recent, at_cap),
                    MemoryCorrectionCoalesceDisposition::CoalesceIntoExisting
                );
            }
        }
        for at_cap in [false, true] {
            assert_eq!(
                evaluate_memory_correction_coalesce(false, true, at_cap),
                MemoryCorrectionCoalesceDisposition::SkipRecentDuplicate
            );
        }
        assert_eq!(
            evaluate_memory_correction_coalesce(false, false, true),
            MemoryCorrectionCoalesceDisposition::DropQueueFull
        );
        assert_eq!(
            evaluate_memory_correction_coalesce(false, false, false),
            MemoryCorrectionCoalesceDisposition::SpawnNew
        );
    }
}
