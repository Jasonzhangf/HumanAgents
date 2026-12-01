import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import type { TaskRunner } from './runner.js';

function json(res: ServerResponse, status: number, body: unknown): void {
  res.writeHead(status, { 'content-type': 'application/json; charset=utf-8' });
  res.end(JSON.stringify(body));
}

async function readBody(req: IncomingMessage): Promise<Record<string, unknown>> {
  const chunks: Uint8Array[] = [];
  for await (const chunk of req) chunks.push(Buffer.from(chunk));
  const raw = Buffer.concat(chunks).toString('utf8').trim();
  if (!raw) return {};
  return JSON.parse(raw) as Record<string, unknown>;
}

export function createKernelHttpServer(runner: TaskRunner): Server {
  return createServer(async (req, res) => {
    const method = req.method ?? 'GET';
    const url = new URL(req.url ?? '/', 'http://127.0.0.1');
    const path = url.pathname;

    try {
      if (path === '/api/health' && method === 'GET') {
        return json(res, 200, { ok: true, tasks: runner.listTasks().length });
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
      const traceMatch = /^\/api\/tasks\/([^/]+)\/trace$/.exec(path);
      if (traceMatch && method === 'GET') {
        const entries = runner.readTrace(decodeURIComponent(traceMatch[1]!));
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
      return json(res, 404, { error: 'not found' });
    } catch (error) {
      return json(res, 500, { error: error instanceof Error ? error.message : String(error) });
    }
  });
}
