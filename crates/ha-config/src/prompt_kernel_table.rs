//! Single source for kernel limits injected into compiled prompts.

pub const RETRY_MAX_ATTEMPTS: usize = 10;
pub const REVIEW_MAX_REJECT_ROUNDS: usize = 10;
pub const REVIEW_TIER_L0_MAX_FILES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptKernelTokenRule {
    pub token: &'static str,
    pub value: usize,
}

// @table:decisions object=PromptKernelTokenPolicy module=prompt_kernel_table
pub const PROMPT_KERNEL_TOKEN_TABLE: &[PromptKernelTokenRule] = &[
    PromptKernelTokenRule {
        token: "{{RETRY_MAX_ATTEMPTS}}",
        value: RETRY_MAX_ATTEMPTS,
    },
    PromptKernelTokenRule {
        token: "{{REVIEW_MAX_REJECT_ROUNDS}}",
        value: REVIEW_MAX_REJECT_ROUNDS,
    },
    PromptKernelTokenRule {
        token: "{{REVIEW_TIER_L0_MAX_FILES}}",
        value: REVIEW_TIER_L0_MAX_FILES,
    },
];
