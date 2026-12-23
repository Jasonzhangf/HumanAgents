import { bindTypedChips, chip } from './typed-chip.js';

/**
 * AppSDK Pure Decision Circuit for Composer Attachments & Submit Routing (`composer-submit-chips.js`).
 *
 * Zero DOM, zero network, zero mutable global state.
 * Unifies attachment admission (`COMPOSER_ATTACHMENT_POLICY_TABLE`) and
 * Send / Steer / Rerun / Slash routing (`COMPOSER_SUBMIT_ROUTE_TABLE`) into a single source of truth.
 */

import { isPinnedModelAgent, isUserFacingAgent } from './op-table.js';

/**
 * @table:ui object=ComposerAttachmentPolicy kind=composer_attachment_policy module=composer_submit_chips
 * Declarative image attachment admission limits and supported extensions.
 */
export const COMPOSER_ATTACHMENT_POLICY_TABLE = {
  maxCount: 8,
  maxBytes: 10 * 1024 * 1024,
  imageExtRe: /\.(png|jpe?g|gif|webp|bmp|svg|avif)$/i,
  defaultNamePrefix: 'pasted-',
  defaultExt: 'png',
  defaultMimeType: 'image/png',
};

const COMPOSER_FILE_ATTACHMENT_POLICY_TABLE = {
  maxCount: 8,
  maxBytes: 25 * 1024 * 1024,
};

export function evaluateFileAttachmentCandidate({ fileName = '', mimeType = '', sizeBytes = 0, currentCount = 0 } = {}) {
  const name = String(fileName || '').trim() || '未命名文件';
  if (Number(currentCount) >= COMPOSER_FILE_ATTACHMENT_POLICY_TABLE.maxCount) {
    return {
      admitted: false,
      reason: `最多只能附加 ${COMPOSER_FILE_ATTACHMENT_POLICY_TABLE.maxCount} 个文件（已跳过「${name}」）`,
    };
  }
  const size = Number(sizeBytes) || 0;
  if (size <= 0) {
    return {
      admitted: false,
      reason: `文件「${name}」为空，无法附加`,
    };
  }
  if (size > COMPOSER_FILE_ATTACHMENT_POLICY_TABLE.maxBytes) {
    const mb = (size / (1024 * 1024)).toFixed(1);
    return {
      admitted: false,
      reason: `文件「${name}」大小为 ${mb}MB，超过单个 25MB 上限`,
    };
  }
  return { admitted: true, reason: null, mimeType: String(mimeType || 'application/octet-stream') };
}

function formatInboundSizeLabel(sizeBytes) {
  const size = Math.max(0, Number(sizeBytes) || 0);
  if (size >= 1024 * 1024) return `${(size / (1024 * 1024)).toFixed(1)} MB`;
  if (size >= 1024) return `${(size / 1024).toFixed(1)} KB`;
  return `${size} B`;
}

export function formatInboundFileContextLines(files = []) {
  const list = Array.isArray(files) ? files.filter((f) => f && f.hostPath) : [];
  if (list.length === 0) return '';
  return list
    .map((f) => `[附件文档] ${f.hostPath}（${formatInboundSizeLabel(f.sizeBytes)}）\n请使用 file.read 读取上述完整文档并按用户要求处理。`)
    .join('\n\n');
}

export function isImageFileLike(file) {
  return Boolean(
    file && (
      String(file.type || '').toLowerCase().startsWith('image/')
      || COMPOSER_ATTACHMENT_POLICY_TABLE.imageExtRe.test(String(file.name || ''))
    ),
  );
}

/**
 * Evaluates a candidate file before reading its bytes. Returns explicit rejection reasons (zero silent drop).
 */
export function evaluateAttachmentCandidate({ fileName = '', mimeType = '', sizeBytes = 0, currentCount = 0 } = {}) {
  const name = String(fileName || '').trim() || '未命名文件';
  const fileLike = { name, type: String(mimeType || '') };
  if (!isImageFileLike(fileLike)) {
    return {
      admitted: false,
      reason: `不支持的文件类型「${name}」（目前仅支持图片附件）`,
    };
  }
  if (Number(currentCount) >= COMPOSER_ATTACHMENT_POLICY_TABLE.maxCount) {
    return {
      admitted: false,
      reason: `最多只能附加 ${COMPOSER_ATTACHMENT_POLICY_TABLE.maxCount} 张图片（已跳过「${name}」）`,
    };
  }
  if (Number(sizeBytes) > COMPOSER_ATTACHMENT_POLICY_TABLE.maxBytes) {
    const mb = (Number(sizeBytes) / (1024 * 1024)).toFixed(1);
    return {
      admitted: false,
      reason: `图片「${name}」大小为 ${mb}MB，超过单张 10MB 上限`,
    };
  }
  return { admitted: true, reason: null };
}

export function validateImageDataUrl(dataUrl, fileName = '') {
  const name = String(fileName || '').trim() || '图片';
  const raw = typeof dataUrl === 'string' ? dataUrl : '';
  if (!raw.startsWith('data:image/') || !raw.includes(';base64,')) {
    return {
      admitted: false,
      reason: `图片「${name}」编码格式无效，读取失败`,
    };
  }
  return { admitted: true, reason: null };
}

function buildOutgoingComposerText(trimmedInput, targetRef, isSlashCmd, pendingFiles = []) {
  let out = trimmedInput;
  if (out && !isSlashCmd && targetRef?.taskId && !out.includes(targetRef.taskId)) {
    const ticketSeg = targetRef.ticketId ? ` · Ticket ${targetRef.ticketId}` : '';
    out = `[针对任务 ${targetRef.taskId}${ticketSeg} · ${targetRef.title}]\n${out}`;
  }
  if (!isSlashCmd) {
    const fileLines = formatInboundFileContextLines(pendingFiles);
    if (fileLines) {
      out = out ? `${out}\n\n${fileLines}` : fileLines;
    }
  }
  return out;
}

/**
 * @table:ui object=ComposerSubmitRoute kind=composer_submit_route module=composer_submit_chips
 * Mutually-exclusive total routing table for ALL composer triggers (`submit` | `steer`).
 */
export const COMPOSER_SUBMIT_ROUTE_TABLE = [
  {
    id: 'reject_non_user_facing',
    when: (ctx) => !ctx.isUserFacingAgent,
    build: () => ({ action: 'ignore', reason: 'non_user_facing_agent' }),
  },
  {
    id: 'reject_empty',
    when: (ctx) => ctx.isUserFacingAgent && !ctx.trimmedInput && ctx.effectiveImages.length === 0 && ctx.effectiveFiles.length === 0,
    build: () => ({ action: 'ignore', reason: 'empty_input_and_attachments' }),
  },
  {
    id: 'rerun',
    when: (ctx) => ctx.isUserFacingAgent && (ctx.trimmedInput !== '' || ctx.effectiveImages.length > 0 || ctx.effectiveFiles.length > 0) && ctx.trigger === 'submit' && ctx.isRerun,
    build: (ctx) => ({
      action: 'rerun',
      effectId: 'session.rerun',
      isSlash: false,
      clearTargetRef: Boolean(ctx.activeTargetRef),
      pendingText: ctx.outgoingInput || `（已附 ${ctx.effectiveImages.length} 张图片）`,
      payload: {
        agentKey: ctx.agentKey,
        ...(ctx.agentMode ? { agentMode: ctx.agentMode } : {}),
        seq: ctx.rerunSeq,
        input: ctx.outgoingInput,
        ...(ctx.providerId ? { providerId: ctx.providerId } : {}),
        ...(ctx.modelOverride ? { modelOverride: ctx.modelOverride } : {}),
        ...(ctx.effectiveImages.length > 0 ? { images: ctx.effectiveImages } : {}),
      },
    }),
  },
  {
    id: 'steer_button',
    when: (ctx) => ctx.isUserFacingAgent && (ctx.trimmedInput !== '' || ctx.imagesToSend.length > 0 || ctx.effectiveFiles.length > 0) && ctx.trigger === 'steer',
    build: (ctx) => ({
      action: 'send',
      effectId: 'chat.send',
      isSlash: false,
      clearTargetRef: Boolean(ctx.activeTargetRef),
      pendingText: ctx.outgoingInput || `（已附 ${ctx.imagesToSend.length} 张图片）`,
      payload: {
        input: ctx.outgoingInput,
        ...(ctx.imagesToSend.length > 0 ? { images: ctx.imagesToSend } : {}),
        agentKey: ctx.agentKey,
        ...(ctx.agentMode ? { agentMode: ctx.agentMode } : {}),
        mode: 'steer',
        ...(ctx.steerTaskId ? { taskId: ctx.steerTaskId } : {}),
        ...(ctx.providerId ? { providerId: ctx.providerId } : {}),
        ...(ctx.modelOverride ? { modelOverride: ctx.modelOverride } : {}),
        ...(ctx.selectedMcpServers.length > 0 ? { selectedMcpServers: ctx.selectedMcpServers } : {}),
      },
    }),
  },
  {
    id: 'queue_button',
    when: (ctx) => ctx.isUserFacingAgent && (ctx.trimmedInput !== '' || ctx.imagesToSend.length > 0 || ctx.effectiveFiles.length > 0) && ctx.trigger === 'queue',
    build: (ctx) => ({
      action: 'send',
      effectId: 'chat.send',
      isSlash: false,
      clearTargetRef: Boolean(ctx.activeTargetRef),
      pendingText: ctx.outgoingInput || `（已附 ${ctx.imagesToSend.length} 张图片）`,
      payload: {
        input: ctx.outgoingInput,
        ...(ctx.imagesToSend.length > 0 ? { images: ctx.imagesToSend } : {}),
        agentKey: ctx.agentKey,
        ...(ctx.agentMode ? { agentMode: ctx.agentMode } : {}),
        mode: 'queue',
        ...(ctx.steerTaskId ? { taskId: ctx.steerTaskId } : {}),
        ...(ctx.providerId ? { providerId: ctx.providerId } : {}),
        ...(ctx.modelOverride ? { modelOverride: ctx.modelOverride } : {}),
        ...(ctx.selectedMcpServers.length > 0 ? { selectedMcpServers: ctx.selectedMcpServers } : {}),
      },
    }),
  },
  {
    id: 'slash_command',
    when: (ctx) => ctx.isUserFacingAgent && (ctx.trimmedInput !== '' || ctx.imagesToSend.length > 0 || ctx.effectiveFiles.length > 0) && ctx.trigger === 'submit' && !ctx.isRerun && ctx.isSlashCmd,
    build: (ctx) => ({
      action: 'send',
      effectId: 'chat.send',
      isSlash: true,
      clearTargetRef: false,
      pendingText: null,
      payload: {
        input: ctx.outgoingInput,
        ...(ctx.imagesToSend.length > 0 ? { images: ctx.imagesToSend } : {}),
        agentKey: ctx.agentKey,
        mode: ctx.submitMode,
        ...(ctx.focusedLiveTaskId ? { taskId: ctx.focusedLiveTaskId } : {}),
        ...(ctx.providerId ? { providerId: ctx.providerId } : {}),
        ...(ctx.modelOverride ? { modelOverride: ctx.modelOverride } : {}),
      },
    }),
  },
  {
    id: 'normal_submit',
    when: (ctx) => ctx.isUserFacingAgent && (ctx.trimmedInput !== '' || ctx.imagesToSend.length > 0 || ctx.effectiveFiles.length > 0) && ctx.trigger === 'submit' && !ctx.isRerun && !ctx.isSlashCmd,
    build: (ctx) => ({
      action: 'send',
      effectId: 'chat.send',
      isSlash: false,
      clearTargetRef: Boolean(ctx.activeTargetRef),
      pendingText: ctx.outgoingInput || `（已附 ${ctx.imagesToSend.length} 张图片）`,
      payload: {
        input: ctx.outgoingInput,
        ...(ctx.imagesToSend.length > 0 ? { images: ctx.imagesToSend } : {}),
        agentKey: ctx.agentKey,
        ...(ctx.agentMode ? { agentMode: ctx.agentMode } : {}),
        mode: ctx.submitMode,
        ...(ctx.focusedLiveTaskId ? { taskId: ctx.focusedLiveTaskId } : {}),
        ...(ctx.providerId ? { providerId: ctx.providerId } : {}),
        ...(ctx.modelOverride ? { modelOverride: ctx.modelOverride } : {}),
        ...(ctx.selectedMcpServers.length > 0 ? { selectedMcpServers: ctx.selectedMcpServers } : {}),
      },
    }),
  },
];

// @table:ui object=BusyInputSecondaryMode kind=busy_secondary_action module=composer_submit_chips
export const BUSY_INPUT_SECONDARY_ACTION_TABLE = {
  steer: {
    defaultMode: 'steer',
    secondaryTrigger: 'queue',
    secondaryMode: 'queue',
    secondaryLabel: 'Q 排队',
    secondaryTitle: '当前默认 Steer 转向；点击将本条输入加入排队，等待下一轮执行',
    sendTitle: '发送（Enter 发送，忙碌时默认 Steer 直接引导转向）',
  },
  queue: {
    defaultMode: 'queue',
    secondaryTrigger: 'steer',
    secondaryMode: 'steer',
    secondaryLabel: 'Steer 转向',
    secondaryTitle: '当前默认排队；点击将本条输入直接引导模型转向',
    sendTitle: '发送（Enter 发送，忙碌时默认 Q 排队）',
  },
};

// @table:ui object=ComposerTrigger kind=composer_trigger module=composer_submit_chips
export const COMPOSER_TRIGGER_TABLE = {
  steer: 'steer',
  queue: 'queue',
  submit: 'submit',
};

// @table:ui object=ComposerSubmitErrorPrefix kind=composer_error_prefix module=composer_submit_chips
export const COMPOSER_SUBMIT_ERROR_PREFIX_TABLE = {
  queue: '排队请求发送失败',
  steer: 'Steer 请求发送失败',
  submit: '请求发送失败',
};

export function resolveComposerSubmitErrorPrefix(trigger = 'submit') {
  const normalized = COMPOSER_TRIGGER_TABLE[trigger] || COMPOSER_TRIGGER_TABLE.submit;
  return COMPOSER_SUBMIT_ERROR_PREFIX_TABLE[normalized] || COMPOSER_SUBMIT_ERROR_PREFIX_TABLE.submit;
}

export function resolveBusyInputSecondaryAction(busyInputMode = 'steer') {
  return BUSY_INPUT_SECONDARY_ACTION_TABLE[busyInputMode] || BUSY_INPUT_SECONDARY_ACTION_TABLE.steer;
}

/**
 * Pure single-entry planner for composer `submit`, `steer`, and `queue` button actions.
 */
export function planComposerSubmit({
  trigger = 'submit',
  rawInput = '',
  images = [],
  pendingFiles = [],
  agent = null,
  rerunFromSeq = null,
  rerunAgentKey = '',
  rerunImages = [],
  selectedProviderId = '',
  selectedModelId = '',
  busyInputMode = 'steer',
  focusedLiveTaskId = null,
  selectedTaskId = null,
  composerTargetRef = null,
  selectedMcpServers = [],
  techMasterMode = false,
} = {}) {
  const normalizedTrigger = COMPOSER_TRIGGER_TABLE[trigger] || COMPOSER_TRIGGER_TABLE.submit;
  const trimmedInput = String(rawInput || '').trim();
  const imagesToSend = Array.isArray(images) ? images.slice() : [];
  const effectiveFiles = Array.isArray(pendingFiles) ? pendingFiles.filter((f) => f && f.hostPath) : [];
  const isUserFacing = isUserFacingAgent(agent);
  const hasRerunSeq = rerunFromSeq !== null && rerunFromSeq !== undefined;
  const isRerun = normalizedTrigger === 'submit'
    && Boolean(agent && hasRerunSeq && (!rerunAgentKey || rerunAgentKey === agent.key));
  const rerunImagesSnapshot = isRerun && Array.isArray(rerunImages) ? rerunImages.slice() : [];
  const effectiveImages = isRerun
    ? (imagesToSend.length > 0 ? imagesToSend : rerunImagesSnapshot)
    : imagesToSend;
  const isSlashCmd = !isRerun && normalizedTrigger === 'submit' && /^\/(compact|clear|new)(\s|$)/i.test(trimmedInput);
  const activeTargetRef = !isSlashCmd && composerTargetRef?.taskId ? composerTargetRef : null;
  const outgoingInput = buildOutgoingComposerText(trimmedInput, activeTargetRef, isSlashCmd, effectiveFiles);
  const providerId = isPinnedModelAgent(agent) ? '' : String(selectedProviderId || '');
  const modelOverride = isPinnedModelAgent(agent) ? '' : String(selectedModelId || '');
  const submitMode = (BUSY_INPUT_SECONDARY_ACTION_TABLE[busyInputMode] || BUSY_INPUT_SECONDARY_ACTION_TABLE.steer).defaultMode;
  const steerTaskId = focusedLiveTaskId || selectedTaskId || null;
  const normalizedMcpServers = Array.from(new Set(
    (Array.isArray(selectedMcpServers) ? selectedMcpServers : [])
      .map((item) => String(item || '').trim())
      .filter(Boolean),
  )).sort((a, b) => a.localeCompare(b));

  const ctx = {
    trigger: normalizedTrigger,
    trimmedInput,
    imagesToSend,
    effectiveImages,
    effectiveFiles,
    isUserFacingAgent: isUserFacing,
    isRerun,
    rerunSeq: isRerun ? rerunFromSeq : null,
    isSlashCmd,
    activeTargetRef,
    outgoingInput,
    providerId,
    modelOverride,
    submitMode,
    focusedLiveTaskId,
    steerTaskId,
    agentKey: agent?.key || '',
    selectedMcpServers: normalizedMcpServers,
    agentMode: techMasterMode && ['ceo', 'explicit'].includes(String(agent?.role || '')) ? 'tech_master' : '',
  };

  const matched = COMPOSER_SUBMIT_ROUTE_TABLE.filter((row) => row.when(ctx));
  if (matched.length !== 1) {
    throw new Error(`COMPOSER_SUBMIT_ROUTE_TABLE partition violation (matches=${matched.length}, trigger=${normalizedTrigger})`);
  }
  return matched[0].build(ctx);
}

// cold: &UiProjectionPolicyTable
export const UiComposerSubmitCircuit = bindTypedChips('UiComposerSubmitCircuit', 'ui_input', 'ui_output', [chip('ValidateUiComposerSubmit', 'ui_input', 'ui_mid', 'Pure', 'evaluateUiState'), chip('ProjectUiComposerSubmit', 'ui_mid', 'ui_output', 'Pure', 'evaluateUiState')]);
