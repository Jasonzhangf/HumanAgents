import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

import {
  COMPOSER_ATTACHMENT_POLICY_TABLE,
  COMPOSER_SUBMIT_ROUTE_TABLE,
  evaluateAttachmentCandidate,
  isImageFileLike,
  planComposerSubmit,
  validateImageDataUrl,
} from '../../docs/ui/operators/composer-submit-chips.js';

const explicitAgent = { key: 'proj-1:explicit', role: 'explicit' };
const ceoAgent = { key: 'global:ceo', role: 'ceo' };
const sampleImage = {
  id: 'img-1',
  name: 'shot.png',
  mimeType: 'image/png',
  dataUrl: 'data:image/png;base64,AAAA',
  sizeBytes: 128,
};

test('composer-submit-chips: attachment admission table rejects unsupported/oversize/excess/invalid explicitly', () => {
  assert.equal(Object.isFrozen(COMPOSER_ATTACHMENT_POLICY_TABLE), true);
  assert.equal(Object.isFrozen(COMPOSER_SUBMIT_ROUTE_TABLE), true);

  assert.equal(isImageFileLike({ name: 'pic.PNG', type: '' }), true);
  assert.equal(isImageFileLike({ name: 'doc.pdf', type: 'application/pdf' }), false);

  const ok = evaluateAttachmentCandidate({
    fileName: 'shot.png',
    mimeType: 'image/png',
    sizeBytes: 1024,
    currentCount: 0,
  });
  assert.deepEqual(ok, { admitted: true, reason: null });

  const badType = evaluateAttachmentCandidate({
    fileName: 'notes.txt',
    mimeType: 'text/plain',
    sizeBytes: 120,
    currentCount: 0,
  });
  assert.equal(badType.admitted, false);
  assert.match(badType.reason, /notes\.txt/);

  const tooMany = evaluateAttachmentCandidate({
    fileName: '9th.png',
    mimeType: 'image/png',
    sizeBytes: 120,
    currentCount: COMPOSER_ATTACHMENT_POLICY_TABLE.maxCount,
  });
  assert.equal(tooMany.admitted, false);
  assert.match(tooMany.reason, /最多只能附加 8 张图片/);

  const tooBig = evaluateAttachmentCandidate({
    fileName: 'huge.png',
    mimeType: 'image/png',
    sizeBytes: COMPOSER_ATTACHMENT_POLICY_TABLE.maxBytes + 1,
    currentCount: 0,
  });
  assert.equal(tooBig.admitted, false);
  assert.match(tooBig.reason, /超过单张 10MB 上限/);

  const badUrl = validateImageDataUrl('data:text/plain;base64,QQ==', 'fake.png');
  assert.equal(badUrl.admitted, false);
  assert.match(badUrl.reason, /编码格式无效/);
  assert.equal(validateImageDataUrl(sampleImage.dataUrl, sampleImage.name).admitted, true);
});

test('composer-submit-chips: steer trigger preserves images, image-only send, taskId, providerId, and targetRef', () => {
  // 1. Steer with text + image + selectedTaskId + providerId + targetRef
  const steerWithImg = planComposerSubmit({
    trigger: 'steer',
    rawInput: '看截图改这个图标',
    images: [sampleImage],
    agent: explicitAgent,
    selectedProviderId: 'rcc-responses',
    selectedTaskId: 'task-run-1',
    composerTargetRef: { taskId: 'task-ref-9', ticketId: 'tkt-9', title: 'UI 修复' },
  });
  assert.equal(steerWithImg.action, 'send');
  assert.equal(steerWithImg.effectId, 'chat.send');
  assert.equal(steerWithImg.clearTargetRef, true);
  assert.equal(steerWithImg.payload.mode, 'steer');
  assert.equal(steerWithImg.payload.taskId, 'task-run-1');
  assert.equal(steerWithImg.payload.providerId, 'rcc-responses');
  assert.equal(steerWithImg.payload.images.length, 1);
  assert.equal(steerWithImg.payload.images[0].dataUrl, sampleImage.dataUrl);
  assert.match(steerWithImg.payload.input, /\[针对任务 task-ref-9 · Ticket tkt-9 · UI 修复\]/);

  // 2. Steer with image ONLY (no text) must NOT be ignored!
  const steerImageOnly = planComposerSubmit({
    trigger: 'steer',
    rawInput: '   ',
    images: [sampleImage],
    agent: ceoAgent,
    focusedLiveTaskId: 'task-live-2',
  });
  assert.equal(steerImageOnly.action, 'send');
  assert.equal(steerImageOnly.payload.mode, 'steer');
  assert.equal(steerImageOnly.payload.taskId, 'task-live-2');
  assert.equal(steerImageOnly.payload.input, '');
  assert.equal(steerImageOnly.payload.images.length, 1);
  assert.equal(steerImageOnly.pendingText, '（已附 1 张图片）');
});

test('composer-submit-chips: submit trigger handles normal queue/steer, rerun images, slash commands, and empty rejection', () => {
  const ignoredNonUser = planComposerSubmit({
    trigger: 'steer',
    rawInput: 'hello',
    images: [sampleImage],
    agent: { key: 'proj-1:implicit', role: 'implicit' },
  });
  assert.equal(ignoredNonUser.action, 'ignore');

  const ignoredEmpty = planComposerSubmit({
    trigger: 'submit',
    rawInput: '  ',
    images: [],
    agent: explicitAgent,
  });
  assert.equal(ignoredEmpty.action, 'ignore');

  const normalQueue = planComposerSubmit({
    trigger: 'submit',
    rawInput: '排队执行',
    images: [sampleImage],
    agent: explicitAgent,
    busyInputMode: 'queue',
    focusedLiveTaskId: 'task-busy-1',
  });
  assert.equal(normalQueue.action, 'send');
  assert.equal(normalQueue.payload.mode, 'queue');
  assert.equal(normalQueue.payload.taskId, 'task-busy-1');
  assert.equal(normalQueue.payload.images.length, 1);

  const slashCmd = planComposerSubmit({
    trigger: 'submit',
    rawInput: '/compact 保留关键结论',
    images: [],
    agent: explicitAgent,
    composerTargetRef: { taskId: 'task-1', title: 'ignored' },
  });
  assert.equal(slashCmd.isSlash, true);
  assert.equal(slashCmd.pendingText, null);
  assert.equal(slashCmd.clearTargetRef, false);
  assert.equal(slashCmd.payload.input, '/compact 保留关键结论');

  // Rerun inherits previous images if user did not attach new ones, or overrides if new ones attached
  const rerunInherited = planComposerSubmit({
    trigger: 'submit',
    rawInput: '重跑一下',
    images: [],
    agent: explicitAgent,
    rerunFromSeq: 42,
    rerunAgentKey: explicitAgent.key,
    rerunImages: [sampleImage],
  });
  assert.equal(rerunInherited.action, 'rerun');
  assert.equal(rerunInherited.effectId, 'session.rerun');
  assert.equal(rerunInherited.payload.seq, 42);
  assert.equal(rerunInherited.payload.images.length, 1);
});

test('composer-events.js and message-list.js have no split steer handler or dropped task.input images', () => {
  const repoRoot = path.resolve(import.meta.dirname, '../..');
  const eventsSrc = fs.readFileSync(path.join(repoRoot, 'docs/ui/events/session/composer-events.js'), 'utf8');
  assert.equal(eventsSrc.includes('let pendingImages'), false, 'must use canonical state.attachments instead of closure pendingImages');
  assert.equal(eventsSrc.includes("submitComposer('steer')"), true);
  assert.equal(eventsSrc.includes("submitComposer('submit')"), true);
  assert.equal((eventsSrc.match(/runUiEffect\('chat\.send'/g) || []).length, 0, 'submit and steer must share runUiEffect(plan.effectId, ...)');

  const msgListSrc = fs.readFileSync(path.join(repoRoot, 'docs/ui/views/session/message-list.js'), 'utf8');
  assert.equal(msgListSrc.includes('renderMessageImagesHtml(inputImages)'), true, 'task.input / Steer bubbles must render attached images');
  assert.equal(msgListSrc.includes('data-stop-intake-id='), true, 'active intake card must render a Stop button');

  const apiClientSrc = fs.readFileSync(path.join(repoRoot, 'docs/ui/api/client.js'), 'utf8');
  assert.equal(apiClientSrc.includes("['stopIntake', 'runtime', idArg, 'stop_intake'"), true, 'apiClient must expose runtime.stop_intake');

  const taskEventsSrc = fs.readFileSync(path.join(repoRoot, 'docs/ui/events/session/task-action-events.js'), 'utf8');
  assert.equal(taskEventsSrc.includes('button[data-stop-intake-id]'), true, 'session actions must wire data-stop-intake-id click to apiClient.stopIntake');
  assert.equal(taskEventsSrc.includes('apiClient.stopIntake('), true);
});
