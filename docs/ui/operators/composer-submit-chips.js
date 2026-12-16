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
export const COMPOSER_ATTACHMENT_POLICY_TABLE = Object.freeze({
  maxCount: 8,
  maxBytes: 10 * 1024 * 1024,
  imageExtRe: /\.(png|jpe?g|gif|webp|bmp|svg|avif)$/i,
  defaultNamePrefix: 'pasted-',
  defaultExt: 'png',
  defaultMimeType: 'image/png',
});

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
    return Object.freeze({
      admitted: false,
      reason: `不支持的文件类型「${name}」（目前仅支持图片附件）`,
    });
  }
  if (Number(currentCount) >= COMPOSER_ATTACHMENT_POLICY_TABLE.maxCount) {
    return Object.freeze({
      admitted: false,
      reason: `最多只能附加 ${COMPOSER_ATTACHMENT_POLICY_TABLE.maxCount} 张图片（已跳过「${name}」）`,
    });
  }
  if (Number(sizeBytes) > COMPOSER_ATTACHMENT_POLICY_TABLE.maxBytes) {
    const mb = (Number(sizeBytes) / (1024 * 1024)).toFixed(1);
    return Object.freeze({
      admitted: false,
      reason: `图片「${name}」大小为 ${mb}MB，超过单张 10MB 上限`,
    });
  }
  return Object.freeze({ admitted: true, reason: null });
}

export function validateImageDataUrl(dataUrl, fileName = '') {
  const name = String(fileName || '').trim() || '图片';
  const raw = typeof dataUrl === 'string' ? dataUrl : '';
  if (!raw.startsWith('data:image/') || !raw.includes(';base64,')) {
    return Object.freeze({
      admitted: false,
      reason: `图片「${name}」编码格式无效，读取失败`,
    });
  }
  return Object.freeze({ admitted: true, reason: null });
}

function buildOutgoingComposerText(trimmedInput, targetRef, isSlashCmd) {
  if (!trimmedInput) return '';
  if (!isSlashCmd && targetRef?.taskId && !trimmedInput.includes(targetRef.taskId)) {
    const ticketSeg = targetRef.ticketId ? ` · Ticket ${targetRef.ticketId}` : '';
    return `[针对任务 ${targetRef.taskId}${ticketSeg} · ${targetRef.title}]\n${trimmedInput}`;
  }
  return trimmedInput;
}

/**
 * @table:ui object=ComposerSubmitRoute kind=composer_submit_route module=composer_submit_chips
 * Mutually-exclusive total routing table for ALL composer triggers (`submit` | `steer`).
 */
export const COMPOSER_SUBMIT_ROUTE_TABLE = Object.freeze([
  Object.freeze({
    id: 'reject_non_user_facing',
    when: (ctx) => !ctx.isUserFacingAgent,
    build: () => Object.freeze({ action: 'ignore', reason: 'non_user_facing_agent' }),
  }),
  Object.freeze({
    id: 'reject_empty',
    when: (ctx) => ctx.isUserFacingAgent && !ctx.trimmedInput && ctx.effectiveImages.length === 0,
    build: () => Object.freeze({ action: 'ignore', reason: 'empty_input_and_attachments' }),
  }),
  Object.freeze({
    id: 'rerun',
    when: (ctx) => ctx.isUserFacingAgent && (ctx.trimmedInput !== '' || ctx.effectiveImages.length > 0) && ctx.trigger === 'submit' && ctx.isRerun,
    build: (ctx) => Object.freeze({
      action: 'rerun',
      effectId: 'session.rerun',
      isSlash: false,
      clearTargetRef: Boolean(ctx.activeTargetRef),
      pendingText: ctx.outgoingInput || `（已附 ${ctx.effectiveImages.length} 张图片）`,
      payload: Object.freeze({
        agentKey: ctx.agentKey,
        seq: ctx.rerunSeq,
        input: ctx.outgoingInput,
        ...(ctx.providerId ? { providerId: ctx.providerId } : {}),
        ...(ctx.effectiveImages.length > 0 ? { images: ctx.effectiveImages } : {}),
      }),
    }),
  }),
  Object.freeze({
    id: 'steer_button',
    when: (ctx) => ctx.isUserFacingAgent && (ctx.trimmedInput !== '' || ctx.imagesToSend.length > 0) && ctx.trigger === 'steer',
    build: (ctx) => Object.freeze({
      action: 'send',
      effectId: 'chat.send',
      isSlash: false,
      clearTargetRef: Boolean(ctx.activeTargetRef),
      pendingText: ctx.outgoingInput || `（已附 ${ctx.imagesToSend.length} 张图片）`,
      payload: Object.freeze({
        input: ctx.outgoingInput,
        ...(ctx.imagesToSend.length > 0 ? { images: ctx.imagesToSend } : {}),
        agentKey: ctx.agentKey,
        mode: 'steer',
        ...(ctx.steerTaskId ? { taskId: ctx.steerTaskId } : {}),
        ...(ctx.providerId ? { providerId: ctx.providerId } : {}),
      }),
    }),
  }),
  Object.freeze({
    id: 'slash_command',
    when: (ctx) => ctx.isUserFacingAgent && (ctx.trimmedInput !== '' || ctx.imagesToSend.length > 0) && ctx.trigger === 'submit' && !ctx.isRerun && ctx.isSlashCmd,
    build: (ctx) => Object.freeze({
      action: 'send',
      effectId: 'chat.send',
      isSlash: true,
      clearTargetRef: false,
      pendingText: null,
      payload: Object.freeze({
        input: ctx.outgoingInput,
        ...(ctx.imagesToSend.length > 0 ? { images: ctx.imagesToSend } : {}),
        agentKey: ctx.agentKey,
        mode: ctx.submitMode,
        ...(ctx.focusedLiveTaskId ? { taskId: ctx.focusedLiveTaskId } : {}),
        ...(ctx.providerId ? { providerId: ctx.providerId } : {}),
      }),
    }),
  }),
  Object.freeze({
    id: 'normal_submit',
    when: (ctx) => ctx.isUserFacingAgent && (ctx.trimmedInput !== '' || ctx.imagesToSend.length > 0) && ctx.trigger === 'submit' && !ctx.isRerun && !ctx.isSlashCmd,
    build: (ctx) => Object.freeze({
      action: 'send',
      effectId: 'chat.send',
      isSlash: false,
      clearTargetRef: Boolean(ctx.activeTargetRef),
      pendingText: ctx.outgoingInput || `（已附 ${ctx.imagesToSend.length} 张图片）`,
      payload: Object.freeze({
        input: ctx.outgoingInput,
        ...(ctx.imagesToSend.length > 0 ? { images: ctx.imagesToSend } : {}),
        agentKey: ctx.agentKey,
        mode: ctx.submitMode,
        ...(ctx.focusedLiveTaskId ? { taskId: ctx.focusedLiveTaskId } : {}),
        ...(ctx.providerId ? { providerId: ctx.providerId } : {}),
      }),
    }),
  }),
]);

/**
 * Pure single-entry planner for composer `submit` and `steer` button actions.
 */
export function planComposerSubmit({
  trigger = 'submit',
  rawInput = '',
  images = [],
  agent = null,
  rerunFromSeq = null,
  rerunAgentKey = '',
  rerunImages = [],
  selectedProviderId = '',
  busyInputMode = 'steer',
  focusedLiveTaskId = null,
  selectedTaskId = null,
  composerTargetRef = null,
} = {}) {
  const normalizedTrigger = trigger === 'steer' ? 'steer' : 'submit';
  const trimmedInput = String(rawInput || '').trim();
  const imagesToSend = Array.isArray(images) ? images.slice() : [];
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
  const outgoingInput = buildOutgoingComposerText(trimmedInput, activeTargetRef, isSlashCmd);
  const providerId = isPinnedModelAgent(agent) ? '' : String(selectedProviderId || '');
  const submitMode = busyInputMode === 'queue' ? 'queue' : 'steer';
  const steerTaskId = focusedLiveTaskId || selectedTaskId || null;

  const ctx = {
    trigger: normalizedTrigger,
    trimmedInput,
    imagesToSend,
    effectiveImages,
    isUserFacingAgent: isUserFacing,
    isRerun,
    rerunSeq: isRerun ? rerunFromSeq : null,
    isSlashCmd,
    activeTargetRef,
    outgoingInput,
    providerId,
    submitMode,
    focusedLiveTaskId,
    steerTaskId,
    agentKey: agent?.key || '',
  };

  const matched = COMPOSER_SUBMIT_ROUTE_TABLE.filter((row) => row.when(ctx));
  if (matched.length !== 1) {
    throw new Error(`COMPOSER_SUBMIT_ROUTE_TABLE partition violation (matches=${matched.length}, trigger=${normalizedTrigger})`);
  }
  return matched[0].build(ctx);
}
