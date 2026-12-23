import test from 'node:test';
import { readFile } from 'node:fs/promises';
import {
  SESSION_HISTORY_WINDOW_POLICY,
  hydrateUiSchemaFromBackend,
} from '../../docs/ui/operators/op-table.js';
import assert from 'node:assert/strict';

import {
  BUSY_INPUT_SECONDARY_ACTION_TABLE,
  COMPOSER_ATTACHMENT_POLICY_TABLE,
  COMPOSER_SUBMIT_ERROR_PREFIX_TABLE,
  COMPOSER_SUBMIT_ROUTE_TABLE,
  COMPOSER_TRIGGER_TABLE,
  evaluateAttachmentCandidate,
  isImageFileLike,
  planComposerSubmit,
  resolveBusyInputSecondaryAction,
  resolveComposerSubmitErrorPrefix,
  validateImageDataUrl,
} from '../../docs/ui/operators/composer-submit-chips.js';

const UI_SCHEMA_FIXTURE = JSON.parse(await readFile(new URL('../fixtures/ui-schema.json', import.meta.url), 'utf8'));
hydrateUiSchemaFromBackend(UI_SCHEMA_FIXTURE);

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

  const normalDefaultSteer = planComposerSubmit({
    trigger: 'submit',
    rawInput: '补充：它有一个后台模式',
    images: [],
    agent: explicitAgent,
    busyInputMode: 'steer',
    focusedLiveTaskId: 'task-busy-1',
  });
  assert.equal(normalDefaultSteer.action, 'send');
  assert.equal(normalDefaultSteer.payload.mode, 'steer');
  assert.equal(normalDefaultSteer.payload.taskId, 'task-busy-1');

  const altQueueTrigger = planComposerSubmit({
    trigger: 'queue',
    rawInput: '先排队稍后处理',
    images: [],
    agent: explicitAgent,
    busyInputMode: 'steer',
    focusedLiveTaskId: 'task-busy-1',
  });
  assert.equal(altQueueTrigger.action, 'send');
  assert.equal(altQueueTrigger.payload.mode, 'queue');

  const secWhenSteer = resolveBusyInputSecondaryAction('steer');
  assert.equal(secWhenSteer.secondaryTrigger, 'queue');
  assert.equal(secWhenSteer.secondaryMode, 'queue');
  assert.ok(BUSY_INPUT_SECONDARY_ACTION_TABLE.steer.secondaryLabel.includes('Q'));

  const secWhenQueue = resolveBusyInputSecondaryAction('queue');
  assert.equal(secWhenQueue.secondaryTrigger, 'steer');
  assert.equal(secWhenQueue.secondaryMode, 'steer');
  assert.ok(BUSY_INPUT_SECONDARY_ACTION_TABLE.queue.secondaryLabel.includes('Steer'));

  assert.ok(SESSION_HISTORY_WINDOW_POLICY.initialTailLimit <= 15);
  assert.equal(SESSION_HISTORY_WINDOW_POLICY.autoPrependBatches, 0);

  const explicitSteer = planComposerSubmit({
    trigger: 'steer',
    rawInput: '紧急转向',
    images: [],
    agent: explicitAgent,
    busyInputMode: 'steer',
    focusedLiveTaskId: 'task-busy-1',
  });
  assert.equal(explicitSteer.action, 'send');
  assert.equal(explicitSteer.payload.mode, 'steer');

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


test('V1 immediate chronological user display does not suppress pending bubble via active intake and invalidates chat cache on send', async () => {
  const streamChipsSrc = await readFile(new URL('../../docs/ui/operators/session-stream-chips.js', import.meta.url), 'utf8');
  assert.ok(
    !streamChipsSrc.includes("matchingIntakesAll.some((it) => String(it.text || '').trim() === pendingText.trim())"),
    'alreadyPersisted must not hide user input just because an active intake exists',
  );
  const effectSrc = await readFile(new URL('../../docs/ui/operators/ui-effect-table.js', import.meta.url), 'utf8');
  const sendSection = effectSrc.slice(effectSrc.indexOf("'chat.send'"), effectSrc.indexOf("'chat.queue_delete'"));
  assert.ok(
    sendSection.includes('invalidateChatCache') && !sendSection.includes("decision?.kind === 'slash_command'"),
    'chat.send must unconditionally invalidate chat cache on success',
  );
});

test('composer-submit-chips: trigger and error prefix tables drive composer events with zero ternaries', () => {
  assert.equal(COMPOSER_TRIGGER_TABLE.steer, 'steer');
  assert.equal(COMPOSER_TRIGGER_TABLE.queue, 'queue');
  assert.equal(COMPOSER_TRIGGER_TABLE.submit, 'submit');

  assert.equal(COMPOSER_SUBMIT_ERROR_PREFIX_TABLE.queue, '排队请求发送失败');
  assert.equal(COMPOSER_SUBMIT_ERROR_PREFIX_TABLE.steer, 'Steer 请求发送失败');
  assert.equal(COMPOSER_SUBMIT_ERROR_PREFIX_TABLE.submit, '请求发送失败');

  assert.equal(resolveComposerSubmitErrorPrefix('queue'), '排队请求发送失败');
  assert.equal(resolveComposerSubmitErrorPrefix('steer'), 'Steer 请求发送失败');
  assert.equal(resolveComposerSubmitErrorPrefix('submit'), '请求发送失败');
  assert.equal(resolveComposerSubmitErrorPrefix('unknown'), '请求发送失败');
});

test('composer-submit-chips: techMasterMode publishes agentMode only for ceo/explicit interactive agents', () => {
  for (const agent of [explicitAgent, ceoAgent]) {
    const normal = planComposerSubmit({
      trigger: 'submit',
      rawInput: '深入排查架构问题',
      images: [],
      agent,
      techMasterMode: true,
    });
    assert.equal(normal.action, 'send');
    assert.equal(normal.payload.agentMode, 'tech_master');

    const queued = planComposerSubmit({
      trigger: 'submit',
      rawInput: '排队执行',
      images: [],
      agent,
      busyInputMode: 'queue',
      focusedLiveTaskId: 'task-busy-1',
      techMasterMode: true,
    });
    assert.equal(queued.payload.mode, 'queue');
    assert.equal(queued.payload.agentMode, 'tech_master');

    const rerun = planComposerSubmit({
      trigger: 'submit',
      rawInput: '重跑',
      images: [],
      agent,
      rerunFromSeq: 7,
      rerunAgentKey: agent.key,
      techMasterMode: true,
    });
    assert.equal(rerun.action, 'rerun');
    assert.equal(rerun.payload.agentMode, 'tech_master');
  }

  const implicit = planComposerSubmit({
    trigger: 'steer',
    rawInput: 'hello',
    images: [],
    agent: { key: 'proj-1:implicit', role: 'implicit' },
    techMasterMode: true,
  });
  assert.equal(implicit.action, 'ignore');

  const unchecked = planComposerSubmit({
    trigger: 'submit',
    rawInput: '普通模式',
    images: [],
    agent: explicitAgent,
    techMasterMode: false,
  });
  assert.equal('agentMode' in unchecked.payload, false);
});
