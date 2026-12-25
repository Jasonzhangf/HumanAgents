//! Single source for kernel limits injected into compiled prompts.

pub const RETRY_MAX_ATTEMPTS: usize = 10;
pub const REVIEW_MAX_REJECT_ROUNDS: usize = 10;
pub const REVIEW_TIER_L0_MAX_FILES: usize = 3;

// @table:decisions object=PromptKernelTokenPolicy module=prompt_kernel_table
pub const PROMPT_KERNEL_TOKEN_TABLE: &[(&'static str, usize)] = &[
    ("{{RETRY_MAX_ATTEMPTS}}", RETRY_MAX_ATTEMPTS),
    ("{{REVIEW_MAX_REJECT_ROUNDS}}", REVIEW_MAX_REJECT_ROUNDS),
    ("{{REVIEW_TIER_L0_MAX_FILES}}", REVIEW_TIER_L0_MAX_FILES),
];
