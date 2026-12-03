import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createKernelHttpServer, TaskRunner } from '../../packages/kernel/dist/index.js';

const { chromium } = await import('/opt/homebrew/lib/node_modules/playwright/index.mjs');

const dataRoot = mkdtempSync(join(tmpdir(), 'ha-e2e-sem-data-'));
const workspaceRoot = mkdtempSync(join(tmpdir(), 'ha-e2e-sem-ws-'));

let turn = 0;
const runner = new TaskRunner({
  dataRoot,
  workspaceRoot,
  endpoints: {
    default: { protocol: 'responses', baseUrl: 'http://127.0.0.1:4444', model: 'test-model' },
  },
  async *modelStreamer(req) {
    if (!req.tools?.some((t) => t.name === 'file.write')) {
      yield { type: 'text_delta', delta: '收到，开始执行任务。' };
      yield { type: 'done', usage: { inputTokens: 5, outputTokens: 5 } };
      return;
    }
    turn += 1;
    if (turn === 1) {
      yield { type: 'tool_call', call: { callId: 'c-write-init', name: 'file.write', arguments: { path: 'demo.txt', content: 'alpha\nbeta' } } };
      yield { type: 'done', usage: { inputTokens: 10, outputTokens: 10 } };
      return;
    }
    if (turn === 2) {
      yield { type: 'tool_call', call: { callId: 'c-edit-fail', name: 'file.edit', arguments: { path: 'demo.txt', target: 'nonexistent-line', replacement: 'x' } } };
      yield { type: 'done', usage: { inputTokens: 10, outputTokens: 10 } };
      return;
    }
    if (turn === 3) {
      yield {
        type: 'tool_call',
        call: {
          callId: 'c-rollback',
          name: 'turn.end',
          arguments: {
            outcome: 'rollback',
            purpose: '尝试替换不存在的目标行',
            process: '执行 file.edit 匹配 nonexistent-line 失败',
            result: '需要回退并重试正确目标行',
            summary: '替换 nonexistent-line 失败并回退',
            detail: '失败分支详细流水：nonexistent-line 未命中，回退后改用 beta。',
            rollback: { shouldRollback: true, reason: '目标行不存在' },
          },
        },
      };
      yield { type: 'done', usage: { inputTokens: 10, outputTokens: 10 } };
      return;
    }
    if (turn === 4) {
      yield { type: 'tool_call', call: { callId: 'c-edit-ok', name: 'file.edit', arguments: { path: 'demo.txt', target: 'beta', replacement: 'beta-updated' } } };
      yield { type: 'done', usage: { inputTokens: 10, outputTokens: 10 } };
      return;
    }
    if (turn === 5) {
      await new Promise((r) => setTimeout(r, 800));
      yield { type: 'tool_call', call: { callId: 'c-read', name: 'file.read', arguments: { path: 'demo.txt' } } };
      yield { type: 'done', usage: { inputTokens: 10, outputTokens: 10 } };
      return;
    }
    if (turn === 6) {
      yield { type: 'tool_call', call: { callId: 'c-bash', name: 'bash.exec', arguments: { command: 'cat demo.txt' } } };
      yield { type: 'done', usage: { inputTokens: 10, outputTokens: 10 } };
      return;
    }
    yield {
      type: 'tool_call',
      call: {
        callId: 'c-end-2',
        name: 'turn.end',
        arguments: {
          outcome: 'succeeded',
          purpose: '更新并验证 demo.txt',
          process: '1) 将 beta 替换为 beta-updated; 2) 读取文件内容核验',
          result: '完成 demo.txt 修改与读取验证。\n\n| 目标 | 实测结果 |\n| --- | --- |\n| 替换 `beta` | 已更新为 `beta-updated` |',
          summary: '完成 demo.txt 修改与读取验证',
          detail: '最终轮详细流水：\n\n1. 成功局部替换 `beta` -> `beta-updated`\n2. 读取 `demo.txt` 核验通过',
          keyFacts: ['demo.txt updated'],
          artifacts: ['demo.txt'],
        },
      },
    };
    yield { type: 'done', usage: { inputTokens: 10, outputTokens: 10 } };
  },
});

const server = createKernelHttpServer(runner, { uiRoot: join(process.cwd(), 'docs', 'ui') });
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const addr = server.address();
const baseUrl = `http://127.0.0.1:${addr.port}`;

const browser = await chromium.launch({ headless: true });

try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
  // Create a workspace first to ensure initial page load still defaults to focusing CEO
  await fetch(`${baseUrl}/api/workspaces`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ name: 'other-ws', cwd: workspaceRoot }),
  });
  await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('#chat-input');
  await page.waitForFunction(() => document.querySelector('.agent-row.active')?.textContent?.includes('CEO'), { timeout: 5000 });

  // Verify workspace projects start collapsed and expand on click
  assert.strictEqual(await page.locator('#workspace-tree .agent-stack').count(), 0, 'workspace projects should start collapsed');
  await page.locator('#workspace-tree [data-select-proj]').first().click();
  await page.waitForSelector('#workspace-tree .agent-stack .agent-row', { timeout: 5000 });
  // Click again to collapse and return to CEO agent session
  await page.locator('#workspace-tree [data-select-proj]').first().click();
  assert.strictEqual(await page.locator('#workspace-tree .agent-stack').count(), 0, 'workspace project should collapse on second click');
  await page.locator('#global-proj-list [data-select-agent]').first().click();
  await page.waitForFunction(() => document.querySelector('.agent-row.active')?.textContent?.includes('CEO'), { timeout: 5000 });

  await page.fill('#chat-input', '修改 demo.txt 并读取验证');
  await page.click('#send-btn');

  // While task is live: verify pulsing task pill in Session/Board bar -> click opens popover card -> click opens right drawer
  await page.waitForSelector('.task-card.active-run', { timeout: 10000 });
  const pillBtn = page.locator('#task-pill-bar .task-pill').first();
  assert.ok((await pillBtn.count()) >= 1, 'expected live .task-pill in #task-pill-bar');
  await pillBtn.click();
  await page.waitForSelector('.task-pill-popover .task-card', { timeout: 5000 });
  await page.locator('.task-pill-popover button[data-open-drawer-task]').click();
  await page.waitForSelector('#side-panel:not(.hidden)', { timeout: 5000 });
  await page.locator('#close-panel-btn').click();

  await page.reload({ waitUntil: 'domcontentloaded' });

  // After turn.end completes, live .task-steps on the task card is replaced by .checkpoint-tree and live pill bar clears
  await page.waitForFunction(() => {
    const text = document.body.innerText;
    return text.includes('已完成')
      && document.querySelectorAll('.ckpt-node').length >= 1
      && document.querySelectorAll('.failed-branch').length >= 1
      && document.querySelectorAll('.task-card > .task-steps').length === 0
      && document.querySelectorAll('#task-pill-bar .task-pill').length === 0;
  }, { timeout: 15000 });

  // Expand checkpoint detail & failed branch detail via detailRef pointer
  const detailButtons = await page.locator('#agent-session button[data-detail-task]').all();
  assert.ok(detailButtons.length >= 2, `expected >= 2 detail buttons, got ${detailButtons.length}`);
  for (const btn of detailButtons) {
    await btn.click();
  }

  await page.waitForFunction(() => {
    return document.querySelectorAll('.ckpt-detail-box:not([hidden]) .task-step').length >= 3;
  }, { timeout: 10000 });

  // Click View changes on .edited-files-card
  const viewChangesBtn = page.locator('.edited-files-card button[data-toggle-changes]').first();
  assert.ok((await viewChangesBtn.count()) >= 1, 'expected View changes button on .edited-files-card');
  await viewChangesBtn.click();
  await page.waitForFunction(() => !document.querySelector('.edited-files-diffs')?.hidden, { timeout: 5000 });
  await page.waitForSelector('#changes-modal:not(.hidden) .changes-file-item', { timeout: 5000 });
  await page.waitForSelector('#changes-modal .changes-diff-row.diff-add', { timeout: 5000 });
  await page.locator('#changes-modal button[data-close-changes-modal]').click();
  await page.waitForSelector('#changes-modal.hidden', { state: 'attached', timeout: 5000 });
  await page.waitForSelector('#debug-pane details.debug-fold', { timeout: 5000 });

  const domReport = await page.evaluate(() => {
    const ckptNodes = [...document.querySelectorAll('.ckpt-node')].map((el) => el.textContent?.trim());
    const failedBranches = [...document.querySelectorAll('.failed-branch')].map((el) => el.textContent?.trim());
    const writeOk = [...document.querySelectorAll('.ckpt-detail-box .task-step.write-ok')];
    const failed = [...document.querySelectorAll('.ckpt-detail-box .task-step.failed')];
    const okDots = [...document.querySelectorAll('.ckpt-detail-box .step-dot.ok')];
    const failDots = [...document.querySelectorAll('.ckpt-detail-box .step-dot.fail')];
    const diffAdds = [...document.querySelectorAll('.edited-files-diffs .diff-add, .ckpt-detail-box .diff-add')].map((el) => el.textContent?.trim());
    const diffDels = [...document.querySelectorAll('.edited-files-diffs .diff-del, .ckpt-detail-box .diff-del')].map((el) => el.textContent?.trim());
    const readPres = [...document.querySelectorAll('.ckpt-detail-box details pre')].map((el) => el.textContent ?? '');
    const bodyText = document.body.innerText;
    return {
      ckptCount: ckptNodes.length,
      failedBranchCount: failedBranches.length,
      hasConclusionBlock: document.querySelectorAll('.task-conclusion').length >= 1
        && (document.querySelector('.task-conclusion')?.textContent?.includes('目标') ?? false)
        && (document.querySelector('.task-conclusion')?.textContent?.includes('做了什么') ?? false)
        && (document.querySelector('.task-conclusion')?.textContent?.includes('结果') ?? false),
      hasEditedFilesCard: document.querySelectorAll('.edited-files-card').length >= 1
        && (document.querySelector('.edited-files-card')?.textContent?.includes('demo.txt') ?? false),
      hasWorkedToggle: document.querySelectorAll('.worked-toggle').length >= 1,
      hasDebugPaneVisible: Boolean(document.querySelector('#debug-pane') && !document.querySelector('#debug-pane')?.classList.contains('hidden')),
      hasDebugFoldedStatic: document.querySelectorAll('#debug-pane details.debug-fold').length >= 3
        && [...document.querySelectorAll('#debug-pane details.debug-fold')].every((el) => !el.hasAttribute('open')),
      hasDebugCheckpointsAndLifetime: (document.querySelector('#debug-pane')?.textContent?.includes('Checkpoints') ?? false)
        && (document.querySelector('#debug-pane')?.textContent?.includes('Lifetime / Live Turn') ?? false),
      hasFormattedMdList: document.querySelectorAll('.ckpt-detail-box .md-body ol li, .ckpt-detail-box .md-body ul li').length >= 2,
      hasFormattedTable: document.querySelectorAll('.task-conclusion .md-table td').length >= 2 || document.querySelectorAll('.ckpt-node .md-table td').length >= 2,
      hasNoGreenOuterCardBorder: getComputedStyle(document.querySelector('.task-card.succeeded')).borderTopColor === 'rgba(0, 0, 0, 0)',
      hasPurposeProcessResult: bodyText.includes('目的') && bodyText.includes('过程') && bodyText.includes('结果'),
      hasNoExecCmdLabel: !bodyText.includes('执行命令'),
      hasNoLineCountStats: !/已读取 \d+ 行|已写入（\d+ 行|输出 \d+ 行/.test(bodyText),
      writeOkCount: writeOk.length,
      failedCount: failed.length,
      stepBorderStyle: writeOk[0] ? getComputedStyle(writeOk[0]).borderTopStyle : null,
      okDotColor: okDots[0] ? getComputedStyle(okDots[0]).backgroundColor : null,
      failDotColor: failDots[0] ? getComputedStyle(failDots[0]).backgroundColor : null,
      diffAdds,
      diffDels,
      readPres,
    };
  });

  assert.ok(domReport.ckptCount >= 1);

  // Verify CEO formal task history entry shows completed tasks separately from Board/Ticket/Inbox/Patrol
  await page.locator('[data-open-history="ceo"]').click();
  await page.waitForSelector('.history-list .task-card', { timeout: 5000 });
  await page.locator('[data-back-to-session]').click();
  await page.waitForSelector('#agent-session:not(.hidden)', { timeout: 5000 });

  // Verify 2-part Debug inspector (Request + Response), click-to-lock, turn nav, and highlighted Diff
  await page.waitForSelector('#debug-pane .debug-part-req', { timeout: 5000 });
  await page.waitForSelector('#debug-pane .debug-part-resp', { timeout: 5000 });
  const firstUserMsg = page.locator('.msg.user[data-user-seq]').first();
  if ((await firstUserMsg.count()) > 0) {
    await firstUserMsg.click();
    await page.waitForSelector('#debug-pane .debug-bind-banner.locked', { timeout: 5000 });
  }
  const turnPills = page.locator('#debug-pane .debug-turn-pill');
  const pillCount = await turnPills.count();
  assert.ok(pillCount >= 2, `expected >= 2 debug turns in session, got ${pillCount}`);
  await turnPills.nth(pillCount - 1).click();
  await page.waitForSelector('#debug-pane .debug-diff-card .diff-line', { timeout: 5000 });
  const prevBtn = page.locator('#debug-pane button[data-debug-nav="prev"]');
  await prevBtn.click();
  await page.waitForSelector('#debug-pane .debug-bind-banner.locked', { timeout: 5000 });
  assert.ok(domReport.failedBranchCount >= 1);
  assert.equal(domReport.hasConclusionBlock, true, 'completed task must render .task-conclusion with 目标/做了什么/结果');
  assert.equal(domReport.hasEditedFilesCard, true, 'completed task must render Codex-style .edited-files-card');
  assert.equal(domReport.hasWorkedToggle, true, 'completed task must render .worked-toggle');
  assert.equal(domReport.hasDebugPaneVisible, true, 'debug pane must be visible by default');
  assert.equal(domReport.hasDebugFoldedStatic, true, 'static prompts/tools in debug pane must be folded');
  assert.equal(domReport.hasDebugCheckpointsAndLifetime, true, 'debug pane must show Checkpoints and Lifetime');
  assert.equal(domReport.hasFormattedMdList, true, 'markdown lists must render as HTML <li> elements');
  assert.equal(domReport.hasFormattedTable, true, 'markdown table must render as HTML <table>');
  assert.equal(domReport.hasNoGreenOuterCardBorder, true, 'succeeded task card must not have green outer border');
  assert.equal(domReport.hasPurposeProcessResult, true, 'checkpoint must display 目的/过程/结果');
  assert.equal(domReport.hasNoExecCmdLabel, true, 'must not render 执行命令');
  assert.equal(domReport.hasNoLineCountStats, true, 'must not render line/byte count stats');
  assert.ok(domReport.writeOkCount >= 1, 'expanded detail must render .task-step.write-ok');
  assert.ok(domReport.failedCount >= 1, 'expanded failed branch detail must render .task-step.failed');
  assert.equal(domReport.stepBorderStyle, 'none', 'tool steps must be borderless');
  assert.equal(domReport.okDotColor, 'rgb(22, 163, 74)');
  assert.equal(domReport.failDotColor, 'rgb(220, 38, 38)');
  assert.ok(domReport.diffDels.some((l) => l.includes('- beta')));
  assert.ok(domReport.diffAdds.some((l) => l.includes('+ beta-updated')));
  assert.ok(domReport.readPres.some((p) => p.includes('beta-updated')));

  // Reload page to verify checkpoint tree + failed branch persist
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForFunction(() => document.querySelectorAll('.ckpt-node').length >= 1 && document.querySelectorAll('.failed-branch').length >= 1, { timeout: 10000 });

  // Send a follow-up message and verify strict chronological order: Task 1 card precedes Message 2
  await page.fill('#chat-input', '第二轮追问：什么是 HumanAgent？');
  await page.click('#send-btn');
  await page.waitForFunction(() => document.querySelectorAll('#chat-feed .msg.user').length >= 2, { timeout: 10000 });
  const isChronological = await page.evaluate(() => {
    const taskCard = document.querySelector('#chat-feed .task-card');
    const userMsgs = document.querySelectorAll('#chat-feed .msg.user');
    const secondUserMsg = userMsgs[1];
    if (!taskCard || !secondUserMsg) return false;
    return Boolean(taskCard.compareDocumentPosition(secondUserMsg) & Node.DOCUMENT_POSITION_FOLLOWING);
  });
  assert.equal(isChronological, true, 'follow-up user message must appear AFTER earlier task card');

  // Remove checkpoint from UI and verify dynamic sync in both timeline and #debug-pane
  const removeCkptBtn = page.locator('button[data-remove-ckpt-id]').first();
  if ((await removeCkptBtn.count()) > 0) {
    await removeCkptBtn.click();
    await page.waitForFunction(() => document.querySelectorAll('.ckpt-node').length === 0, { timeout: 5000 });
    await page.waitForFunction(() => document.querySelector('#debug-pane')?.textContent?.includes('Checkpoints（0）'), { timeout: 5000 });
  }

  console.log(JSON.stringify({ ok: true, baseUrl, domReport, isChronological }, null, 2));
} finally {
  await browser.close();
  await new Promise((resolve) => server.close(resolve));
  rmSync(dataRoot, { recursive: true, force: true });
  rmSync(workspaceRoot, { recursive: true, force: true });
}
