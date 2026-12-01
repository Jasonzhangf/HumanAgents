import { existsSync, readFileSync } from 'node:fs';
import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import { extname, join, resolve } from 'node:path';
import { resolveToolSemantic } from './operators/tool-semantics.js';
import type { TaskRunner } from './runner.js';

const MIME: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.svg': 'image/svg+xml',
};

function json(res: ServerResponse, status: number, body: unknown): void {
  res.writeHead(status, { 'content-type': 'application/json; charset=utf-8' });
  res.end(JSON.stringify(body));
}

async function readBody(req: IncomingMessage): Promise<Record<string, unknown>> {
  const chunks: Uint8Array[] = [];
  for await (const chunk of req) chunks.push(chunk);
  const raw = Buffer.concat(chunks).toString('utf8').trim();
  if (!raw) return {};
  return JSON.parse(raw) as Record<string, unknown>;
}

export function createKernelHttpServer(runner: TaskRunner, options?: { readonly uiRoot?: string }): Server {
  const uiRoot = options?.uiRoot ? resolve(options.uiRoot) : undefined;

  return createServer(async (req, res) => {
    const method = req.method ?? 'GET';
    const url = new URL(req.url ?? '/', 'http://127.0.0.1');
    const path = url.pathname;

    try {
      if (path === '/api/health' && method === 'GET') {
        return json(res, 200, { ok: true, tasks: runner.listTasks().length });
      }
      if (path === '/api/liveness' && method === 'GET') {
        const st = runner.status();
        return json(res, 200, { ok: true, activeCount: st.activeCount, queuedCount: st.queuedCount, totalTasks: st.tasks.length, uptimeMs: st.uptimeMs });
      }
      if (path === '/api/auth/session' && method === 'GET') {
        return json(res, 200, { authenticated: true, local: true });
      }
      if ((path === '/api/runtime/status' || path === '/api/dashboard') && method === 'GET') {
        return json(res, 200, runner.status());
      }
      if (path === '/api/chat/history' && method === 'GET') {
        return json(res, 200, { messages: runner.readChatHistory(), tasks: runner.listTasks() });
      }
      if (path === '/api/chat' && method === 'POST') {
        const body = await readBody(req);
        const text = String(body.input ?? body.text ?? body.rawInput ?? '').trim();
        if (!text) return json(res, 400, { error: 'input is required' });
        const taskId = typeof body.taskId === 'string' && body.taskId.trim() ? body.taskId.trim() : undefined;
        const result = await runner.receiveExplicitInput(text, { taskId });
        return json(res, 200, result);
      }
      if (path === '/api/events' && method === 'GET') {
        res.writeHead(200, {
          'content-type': 'text/event-stream',
          'cache-control': 'no-cache',
          connection: 'keep-alive',
        });
        res.write(`event: snapshot\ndata: ${JSON.stringify(runner.status())}\n\n`);
        const unsubscribe = runner.subscribeAll((evt) => {
          res.write(`event: update\ndata: ${JSON.stringify(evt)}\n\n`);
        });
        req.on('close', unsubscribe);
        return;
      }
      if (path === '/api/product/board' && method === 'GET') {
        return json(res, 200, { tasks: runner.listTasks(), activeCount: runner.status().activeCount });
      }
      if (path === '/api/product/session' && method === 'GET') {
        const taskId = url.searchParams.get('taskId');
        const task = taskId ? runner.getTask(taskId) : runner.listTasks()[0];
        return json(res, 200, { task: task ?? null, messages: task ? runner.readJournal(task.taskId) : [] });
      }
      if (path === '/api/explicit/inputs' && method === 'POST') {
        const body = await readBody(req);
        const text = String(body.input ?? body.text ?? body.rawInput ?? '').trim();
        if (!text) return json(res, 400, { error: 'input is required' });
        const result = await runner.receiveExplicitInput(text);
        return json(res, 200, result);
      }
      if (path === '/api/tasks' && method === 'GET') {
        return json(res, 200, { tasks: runner.listTasks() });
      }
      if (path === '/api/tasks' && method === 'POST') {
        const body = await readBody(req);
        const directive = String(body.directive ?? body.input ?? '').trim();
        if (!directive) return json(res, 400, { error: 'directive is required' });
        const title = String(body.title ?? directive.slice(0, 60));
        const task = runner.createTask({ title, directive, autoDispatch: body.autoDispatch !== false });
        return json(res, 201, { task });
      }
      const taskMatch = /^\/api\/tasks\/([^/]+)$/.exec(path);
      if (taskMatch && method === 'GET') {
        const task = runner.getTask(decodeURIComponent(taskMatch[1]!));
        return task ? json(res, 200, { task }) : json(res, 404, { error: 'task not found' });
      }
      const inputMatch = /^\/api\/tasks\/([^/]+)\/input$/.exec(path);
      if (inputMatch && method === 'POST') {
        const body = await readBody(req);
        const task = runner.appendInput(decodeURIComponent(inputMatch[1]!), String(body.text ?? body.input ?? ''));
        return json(res, 200, { task });
      }
      const stopMatch = /^\/api\/tasks\/([^/]+)\/stop$/.exec(path);
      if (stopMatch && method === 'POST') {
        const task = await runner.stop(decodeURIComponent(stopMatch[1]!));
        return json(res, 200, { task });
      }
      const releaseMatch = /^\/api\/tasks\/([^/]+)\/release$/.exec(path);
      if (releaseMatch && method === 'POST') {
        await runner.releaseTaskResources(decodeURIComponent(releaseMatch[1]!));
        return json(res, 200, { ok: true });
      }
      const ckptMatch = /^\/api\/tasks\/([^/]+)\/checkpoint$/.exec(path);
      if (ckptMatch && method === 'GET') {
        const taskId = decodeURIComponent(ckptMatch[1]!);
        const checkpoint = runner.getLatestCheckpoint(taskId);
        return json(res, 200, { taskId, checkpoint: checkpoint ?? null });
      }
      const traceMatch = /^\/api\/tasks\/([^/]+)\/trace$/.exec(path);
      if (traceMatch && method === 'GET') {
        const entries = runner.readTrace(decodeURIComponent(traceMatch[1]!)).map((e) => {
          const d = e.data as Record<string, unknown>;
          if (e.kind.startsWith('tool.') && !d.semantic && typeof d.name === 'string') {
            return {
              ...e,
              data: {
                ...d,
                semantic: resolveToolSemantic({
                  name: d.name,
                  output: typeof d.output === 'string' ? d.output : undefined,
                  ok: typeof d.ok === 'boolean' ? d.ok : undefined,
                }),
              },
            };
          }
          return e;
        });
        return json(res, 200, { entries });
      }
      const eventsMatch = /^\/api\/tasks\/([^/]+)\/events$/.exec(path);
      if (eventsMatch && method === 'GET') {
        const taskId = decodeURIComponent(eventsMatch[1]!);
        res.writeHead(200, {
          'content-type': 'text/event-stream',
          'cache-control': 'no-cache',
          connection: 'keep-alive',
        });
        for (const existing of runner.readJournal(taskId)) {
          res.write(`id: ${existing.seq}\nevent: ${existing.kind}\ndata: ${JSON.stringify(existing)}\n\n`);
        }
        const unsubscribe = runner.subscribe(taskId, (entry) => {
          res.write(`id: ${entry.seq}\nevent: ${entry.kind}\ndata: ${JSON.stringify(entry)}\n\n`);
        });
        req.on('close', unsubscribe);
        return;
      }

      if (uiRoot && method === 'GET' && !path.startsWith('/api/')) {
        const rel = path === '/' ? 'index.html' : path.replace(/^\/+/, '');
        const candidate = resolve(uiRoot, rel);
        if (candidate.startsWith(uiRoot) && existsSync(candidate)) {
          try {
            const content = readFileSync(candidate, 'utf8');
            const mime = MIME[extname(candidate)] ?? 'application/octet-stream';
            res.writeHead(200, { 'content-type': mime });
            res.end(content);
            return;
          } catch {
            // Fall through to 404 if directory or unreadable.
          }
        }
      }
      return json(res, 404, { error: 'not found' });
    } catch (error) {
      return json(res, 500, { error: error instanceof Error ? error.message : String(error) });
    }
  });
}
