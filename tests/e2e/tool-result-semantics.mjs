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
      yield { type: 'tool_call', call: { callId: 'c-write', name: 'file.write', arguments: { path: 'demo.txt', content: 'alpha\nbeta' } } };
      yield { type: 'done', usage: { inputTokens: 10, outputTokens: 10 } };
      return;
    }
    if (turn === 2) {
      yield { type: 'tool_call', call: { callId: 'c-edit-ok', name: 'file.edit', arguments: { path: 'demo.txt', target: 'beta', replacement: 'beta-updated' } } };
      yield { type: 'done', usage: { inputTokens: 10, outputTokens: 10 } };
      return;
    }
    if (turn === 3) {
      yield { type: 'tool_call', call: { callId: 'c-read', name: 'file.read', arguments: { path: 'demo.txt' } } };
      yield { type: 'done', usage: { inputTokens: 10, outputTokens: 10 } };
      return;
    }
    if (turn === 4) {
      yield { type: 'tool_call', call: { callId: 'c-edit-fail', name: 'file.edit', arguments: { path: 'demo.txt', target: 'nonexistent-line', replacement: 'x' } } };
      yield { type: 'done', usage: { inputTokens: 10, outputTokens: 10 } };
      return;
    }
    yield {
      type: 'tool_call',
      call: {
        callId: 'c-end',
        name: 'turn.end',
        arguments: { outcome: 'succeeded', summary: '已完成文件读写与修改验证', keyFacts: ['demo.txt updated'], artifacts: ['demo.txt'] },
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
  await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('#chat-input');

  await page.fill('#chat-input', '修改 demo.txt 并读取验证');
  await page.click('#send-btn');

  await page.waitForFunction(() => {
    const text = document.body.innerText;
    return text.includes('已完成')
      && document.querySelectorAll('.task-step.write-ok').length >= 2
      && document.querySelectorAll('.task-step.failed').length >= 1
      && document.querySelectorAll('.task-step').length >= 4;
  }, { timeout: 15000 }).catch(async (err) => {
    const tasksSnap = await fetch(`${baseUrl}/api/tasks`).then((r) => r.json()).catch(() => ({}));
    const bodyText = await page.evaluate(() => document.body.innerText).catch(() => '');
    throw new Error(`${err.message}\ntasks=${JSON.stringify(tasksSnap)}\nbody=${bodyText.slice(0, 600)}`);
  });

  const domReport = await page.evaluate(() => {
    const writeOk = [...document.querySelectorAll('.task-step.write-ok')];
    const failed = [...document.querySelectorAll('.task-step.failed')];
    const paths = [...document.querySelectorAll('.task-step-path')].map((el) => el.textContent?.trim());
    const diffAdds = [...document.querySelectorAll('.diff-add')].map((el) => el.textContent?.trim());
    const diffDels = [...document.querySelectorAll('.diff-del')].map((el) => el.textContent?.trim());
    const readSummaries = [...document.querySelectorAll('.task-step details summary')].map((el) => el.textContent?.trim());
    const readPres = [...document.querySelectorAll('.task-step details pre')].map((el) => el.textContent ?? '');
    const writeBorderColor = writeOk[0] ? getComputedStyle(writeOk[0]).borderTopColor : null;
    const failBorderColor = failed[0] ? getComputedStyle(failed[0]).borderTopColor : null;
    return {
      writeOkCount: writeOk.length,
      failedCount: failed.length,
      writeBorderColor,
      failBorderColor,
      paths,
      diffAdds,
      diffDels,
      readSummaries,
      readPres,
    };
  });

  assert.ok(domReport.writeOkCount >= 2, `expected >= 2 .task-step.write-ok, got ${domReport.writeOkCount}`);
  assert.ok(domReport.failedCount >= 1, `expected >= 1 .task-step.failed, got ${domReport.failedCount}`);
  assert.ok(domReport.writeBorderColor && domReport.writeBorderColor !== 'rgba(0, 0, 0, 0)', 'write-ok must have visible green border');
  assert.ok(domReport.failBorderColor && domReport.failBorderColor !== 'rgba(0, 0, 0, 0)', 'failed must have visible red border');
  assert.notEqual(domReport.writeBorderColor, domReport.failBorderColor, 'write-ok and failed border colors must differ');
  assert.ok(domReport.paths.includes('demo.txt'), 'targetPath demo.txt must render');
  assert.ok(domReport.diffDels.some((l) => l.includes('- beta')), `missing - beta in diffDels: ${JSON.stringify(domReport.diffDels)}`);
  assert.ok(domReport.diffAdds.some((l) => l.includes('+ beta-updated')), `missing + beta-updated in diffAdds: ${JSON.stringify(domReport.diffAdds)}`);
  assert.ok(domReport.readSummaries.includes('查看读取内容'), 'read step must render 查看读取内容');
  assert.ok(domReport.readPres.some((p) => p.includes('beta-updated')), 'read preview must contain beta-updated');

  const chatHistory = await fetch(`${baseUrl}/api/chat/history`).then((r) => r.json());
  const steps = chatHistory.tasks?.[0]?.steps ?? [];
  assert.ok(steps.some((s) => s.category === 'write' && s.targetPath === 'demo.txt' && typeof s.diff === 'string'), `missing write step in ${JSON.stringify(steps)}`);
  assert.ok(steps.some((s) => s.category === 'read' && s.targetPath === 'demo.txt' && typeof s.preview === 'string'), `missing read step in ${JSON.stringify(steps)}`);

  // Reload page to verify persisted trace/steps re-render identically
  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForFunction(() => document.querySelectorAll('.task-step.write-ok').length >= 2 && document.querySelectorAll('.task-step.failed').length >= 1, { timeout: 10000 });

  console.log(JSON.stringify({ ok: true, baseUrl, domReport }, null, 2));
} finally {
  await browser.close();
  await new Promise((resolve) => server.close(resolve));
  rmSync(dataRoot, { recursive: true, force: true });
  rmSync(workspaceRoot, { recursive: true, force: true });
}
