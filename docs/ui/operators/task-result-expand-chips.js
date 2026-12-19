import { bindTypedChips, chip } from './typed-chip.js';

/**
 * Pure table-driven chips for:
 * 1. Expanding/collapsing truncated or long task deliverables (`renderTaskConclusion`).
 * 2. Preserving already-hydrated full task payloads across subsequent compact SSE/snapshot patches.
 */

const TRUNCATED_SUFFIX_RE = /(?:\u2026|\.\.\.)\(truncated\)\s*$/;
const DEFAULT_RESULT_PREVIEW_CHARS = 420;
const DEFAULT_RESULT_PREVIEW_LINES = 8;

/**
 * @table:decisions object=TaskResultDisplayPolicy module=task_result_expand_chips
 * Deterministic priority rules governing task conclusion result display & hydration state.
 */
export const TASK_RESULT_DISPLAY_POLICY_TABLE = [
  {
    isLoading: true,
    isBackendTruncated: null,
    hasCachedFull: null,
    exceedsPreview: null,
    isExpanded: null,
    mode: 'loading',
    needsHydration: true,
    isCollapsible: true,
    isExpandedView: false,
    toggleLabel: '加载完整内容…',
  },
  {
    isLoading: false,
    isBackendTruncated: null,
    hasCachedFull: true,
    exceedsPreview: null,
    isExpanded: true,
    mode: 'full_cached',
    needsHydration: false,
    isCollapsible: true,
    isExpandedView: true,
    toggleLabel: '收起全文 ▴',
  },
  {
    isLoading: false,
    isBackendTruncated: true,
    hasCachedFull: true,
    exceedsPreview: null,
    isExpanded: false,
    mode: 'preview_cached',
    needsHydration: false,
    isCollapsible: true,
    isExpandedView: false,
    toggleLabel: '展开全文 ▾',
  },
  {
    isLoading: false,
    isBackendTruncated: true,
    hasCachedFull: false,
    exceedsPreview: null,
    isExpanded: null,
    mode: 'preview_needs_fetch',
    needsHydration: true,
    isCollapsible: true,
    isExpandedView: false,
    toggleLabel: '展开全文 ▾',
  },
  {
    isLoading: false,
    isBackendTruncated: false,
    hasCachedFull: null,
    exceedsPreview: true,
    isExpanded: true,
    mode: 'full_inline',
    needsHydration: false,
    isCollapsible: true,
    isExpandedView: true,
    toggleLabel: '收起全文 ▴',
  },
  {
    isLoading: false,
    isBackendTruncated: false,
    hasCachedFull: null,
    exceedsPreview: true,
    isExpanded: false,
    mode: 'preview_inline',
    needsHydration: false,
    isCollapsible: true,
    isExpandedView: false,
    toggleLabel: '展开全文 ▾',
  },
  {
    isLoading: null,
    isBackendTruncated: null,
    hasCachedFull: null,
    exceedsPreview: null,
    isExpanded: null,
    mode: 'full_short',
    needsHydration: false,
    isCollapsible: false,
    isExpandedView: false,
    toggleLabel: '',
  },
];

/**
 * @table:decisions object=TaskCompactPreservePolicy module=task_result_expand_chips
 * Preserves full hydrated checkpoint/directive fields when compact SSE/snapshot updates
 * arrive for the exact same `checkpointId`, while replacing cleanly on new checkpoints.
 */
export const TASK_COMPACT_PRESERVE_POLICY_TABLE = [
  {
    sameTask: true,
    sameCheckpointId: true,
    nextCheckpointTruncatedOrEmpty: true,
    preserveFullCheckpoint: true,
  },
  {
    sameTask: null,
    sameCheckpointId: null,
    nextCheckpointTruncatedOrEmpty: null,
    preserveFullCheckpoint: false,
  },
];

export function hasBackendTruncatedSuffix(text) {
  return TRUNCATED_SUFFIX_RE.test(String(text || ''));
}

function stripTruncatedSuffix(text) {
  const s = String(text || '');
  return TRUNCATED_SUFFIX_RE.test(s) ? s.replace(TRUNCATED_SUFFIX_RE, '…') : s;
}

export function buildTaskResultCacheKey(taskId, checkpointId = '') {
  return `${String(taskId || '').trim()}::${String(checkpointId || '').trim()}`;
}

export function extractFullTaskResultText(task) {
  if (!task || typeof task !== 'object') return '';
  const candidates = [
    task.checkpoint?.compressed?.result,
    task.checkpoint?.detail,
    task.checkpoint?.compressed?.summary,
    task.checkpoint?.summary,
    task.output,
  ];
  for (const cand of candidates) {
    const text = String(cand || '').trim();
    if (text && text !== '已完成' && !hasBackendTruncatedSuffix(text)) {
      return text;
    }
  }
  const ckpts = Array.isArray(task.checkpoints) ? task.checkpoints : [];
  for (let i = ckpts.length - 1; i >= 0; i -= 1) {
    const c = ckpts[i];
    for (const cand of [c?.compressed?.result, c?.detail, c?.compressed?.summary, c?.summary]) {
      const text = String(cand || '').trim();
      if (text && text !== '已完成' && !hasBackendTruncatedSuffix(text)) {
        return text;
      }
    }
  }
  return '';
}

function buildTextPreview(text, maxChars, maxLines) {
  const clean = stripTruncatedSuffix(String(text || '').trim());
  const lines = clean.split('\n');
  let truncated = false;
  let clipped = clean;
  if (lines.length > maxLines) {
    clipped = lines.slice(0, maxLines).join('\n');
    truncated = true;
  }
  if (clipped.length > maxChars) {
    clipped = clipped.slice(0, maxChars).trimEnd();
    truncated = true;
  }
  if (!truncated) return clean;
  return clipped.endsWith('…') ? clipped : `${clipped}\n…`;
}

function exceedsPreviewBounds(text, maxChars, maxLines) {
  const s = String(text || '');
  if (!s) return false;
  if (s.length > maxChars) return true;
  return s.split('\n').length > maxLines;
}

function matchDecisionRow(table, facts) {
  for (const row of table) {
    let ok = true;
    for (const key of Object.keys(facts)) {
      if (row[key] !== null && row[key] !== undefined && row[key] !== facts[key]) {
        ok = false;
        break;
      }
    }
    if (ok) return row;
  }
  return table[table.length - 1];
}

export function resolveTaskResultExpandView({
  taskId = '',
  checkpointId = '',
  rawResult = '',
  cachedFullResult = '',
  isExpanded = false,
  isLoading = false,
  previewChars = DEFAULT_RESULT_PREVIEW_CHARS,
  previewLines = DEFAULT_RESULT_PREVIEW_LINES,
} = {}) {
  const raw = String(rawResult || '');
  const cached = String(cachedFullResult || '').trim();
  const isBackendTruncated = hasBackendTruncatedSuffix(raw);
  const fullSource = cached || (!isBackendTruncated ? raw : '');
  const hasCachedFull = Boolean(cached);
  const exceedsPreview = Boolean(fullSource) && exceedsPreviewBounds(fullSource, previewChars, previewLines);
  const rule = matchDecisionRow(TASK_RESULT_DISPLAY_POLICY_TABLE, {
    isLoading: Boolean(isLoading),
    isBackendTruncated,
    hasCachedFull,
    exceedsPreview,
    isExpanded: Boolean(isExpanded),
  });

  let displayText = raw;
  if (rule.isExpandedView && fullSource) {
    displayText = fullSource;
  } else if (isBackendTruncated) {
    displayText = fullSource ? buildTextPreview(fullSource, previewChars, previewLines) : stripTruncatedSuffix(raw);
  } else if (exceedsPreview) {
    displayText = buildTextPreview(fullSource, previewChars, previewLines);
  }

  return {
    taskId: String(taskId || ''),
    checkpointId: String(checkpointId || ''),
    mode: rule.mode,
    isBackendTruncated,
    needsHydration: rule.needsHydration,
    isCollapsible: rule.isCollapsible,
    isExpandedView: rule.isExpandedView,
    isLoading: Boolean(isLoading),
    toggleLabel: rule.toggleLabel,
    displayText,
  };
}

export function mergeTaskPreservingFullPayload(prev, next) {
  if (!next || typeof next !== 'object') return prev || next;
  if (!prev || typeof prev !== 'object') return next;
  const sameTask = Boolean(prev.taskId && next.taskId && prev.taskId === next.taskId);
  const prevCkptId = String(prev.checkpoint?.checkpointId || '').trim();
  const nextCkptId = String(next.checkpoint?.checkpointId || '').trim();
  const sameCheckpointId = Boolean(prevCkptId && nextCkptId && prevCkptId === nextCkptId);

  const prevFullResult = String(prev.checkpoint?.compressed?.result || '').trim();
  const prevDetail = String(prev.checkpoint?.detail || '').trim();
  const nextResult = String(next.checkpoint?.compressed?.result || '').trim();
  const nextDetail = String(next.checkpoint?.detail || '').trim();
  const prevIsRicher = (!hasBackendTruncatedSuffix(prevFullResult) && prevFullResult.length > 0 && (hasBackendTruncatedSuffix(nextResult) || nextResult.length < prevFullResult.length))
    || (prevDetail.length > 0 && nextDetail.length < prevDetail.length)
    || (Array.isArray(prev.checkpoints) && prev.checkpoints.length > (Array.isArray(next.checkpoints) ? next.checkpoints.length : 0));

  const rule = matchDecisionRow(TASK_COMPACT_PRESERVE_POLICY_TABLE, {
    sameTask,
    sameCheckpointId,
    nextCheckpointTruncatedOrEmpty: prevIsRicher,
  });

  let merged = next;
  if (sameTask && typeof prev.directive === 'string' && typeof next.directive === 'string'
    && !hasBackendTruncatedSuffix(prev.directive) && hasBackendTruncatedSuffix(next.directive)) {
    const cleanPrefix = next.directive.replace(TRUNCATED_SUFFIX_RE, '');
    if (!cleanPrefix || prev.directive.startsWith(cleanPrefix.slice(0, Math.min(80, cleanPrefix.length)))) {
      merged = { ...merged, directive: prev.directive };
    }
  }

  if (!rule.preserveFullCheckpoint) return merged;

  const prevCompressed = prev.checkpoint?.compressed || {};
  const nextCompressed = next.checkpoint?.compressed || {};
  const preservedCompressed = {
    ...prevCompressed,
    ...nextCompressed,
    result: (!hasBackendTruncatedSuffix(prevFullResult) && (hasBackendTruncatedSuffix(nextResult) || nextResult.length < prevFullResult.length))
      ? prev.checkpoint.compressed.result
      : nextCompressed.result,
    process: (nextCompressed.process && String(nextCompressed.process).trim())
      ? nextCompressed.process
      : prevCompressed.process,
    purpose: (nextCompressed.purpose && String(nextCompressed.purpose).trim())
      ? nextCompressed.purpose
      : prevCompressed.purpose,
    fileChanges: (Array.isArray(nextCompressed.fileChanges) && nextCompressed.fileChanges.length > 0)
      ? nextCompressed.fileChanges
      : prevCompressed.fileChanges,
  };

  return {
    ...merged,
    checkpoint: {
      ...prev.checkpoint,
      ...next.checkpoint,
      detail: prevDetail.length > nextDetail.length ? prev.checkpoint.detail : next.checkpoint?.detail,
      compressed: preservedCompressed,
    },
    checkpoints: (Array.isArray(prev.checkpoints) && prev.checkpoints.length > (Array.isArray(next.checkpoints) ? next.checkpoints.length : 0))
      ? prev.checkpoints
      : next.checkpoints,
  };
}

// cold: &UiProjectionPolicyTable
export const UiTaskResultExpandCircuit = bindTypedChips('UiTaskResultExpandCircuit', 'ui_input', 'ui_output', [chip('ValidateUiTaskResultExpand', 'ui_input', 'ui_mid', 'Pure', 'evaluateUiState'), chip('ProjectUiTaskResultExpand', 'ui_mid', 'ui_output', 'Pure', 'evaluateUiState')]);
