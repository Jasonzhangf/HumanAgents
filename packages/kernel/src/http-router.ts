import { existsSync, readFileSync } from 'node:fs';
import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import { extname, join, resolve } from 'node:path';
import { sendAgentMessage } from './operators/comm-ops.js';
import { resolveToolSemantic } from './operators/tool-semantics.js';
import { buildDebugRequestDiff, type TaskRunner } from './runner.js';
import type { TaskStage } from './types.js';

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
        return json(res, 200, {
          ok: true,
          activeCount: st.activeCount,
          queuedCount: st.queuedCount,
          maxConcurrent: st.maxConcurrent,
          sandboxMode: st.sandboxMode,
          totalTasks: st.tasks.length,
          uptimeMs: st.uptimeMs,
        });
      }
      if (path === '/api/runtime/mode' && method === 'POST') {
        const body = await readBody(req);
        const mode = String(body.mode ?? '').trim();
        if (mode !== 'turbo' && mode !== 'workspace-write' && mode !== 'read-only' && mode !== 'unrestricted') {
          return json(res, 400, { error: 'invalid sandbox mode' });
        }
        const updated = runner.setSandboxMode(mode);
        return json(res, 200, { ok: true, mode: updated });
      }
      if (path === '/api/workspaces' && method === 'GET') {
        const reg = runner.workspaces.list();
        const enrichProj = <T extends { readonly agents: readonly { readonly key: string }[] }>(p: T) => ({
          ...p,
          agents: p.agents.map((a) => ({
            ...a,
            runtimeStatus: runner.getAgentRuntimeStatus(a.key),
          })),
        });
        return json(res, 200, {
          ...reg,
          globalProjects: reg.globalProjects.map(enrichProj),
          workspaces: reg.workspaces.map((ws) => ({
            ...ws,
            projects: ws.projects.map(enrichProj),
          })),
        });
      }
      if (path === '/api/workspaces' && method === 'POST') {
        const body = await readBody(req);
        const name = String(body.name ?? '').trim();
        const cwd = String(body.cwd ?? '').trim();
        if (!cwd) return json(res, 400, { error: 'cwd is required' });
        const workspace = runner.workspaces.createWorkspace({ name: name || cwd, cwd });
        return json(res, 201, { workspace });
      }
      const wsPathMatch = /^\/api\/workspaces\/([^/]+)\/paths$/.exec(path);
      if (wsPathMatch && method === 'POST') {
        const body = await readBody(req);
        const pathValue = String(body.path ?? '').trim();
        if (!pathValue) return json(res, 400, { error: 'path is required' });
        const allowedPaths = runner.workspaces.grantAllowedPath({ workspaceId: decodeURIComponent(wsPathMatch[1]!), path: pathValue });
        return json(res, 200, { allowedPaths });
      }
      const wsProjMatch = /^\/api\/workspaces\/([^/]+)\/projects$/.exec(path);
      if (wsProjMatch && method === 'POST') {
        const body = await readBody(req);
        const project = runner.workspaces.createProject(decodeURIComponent(wsProjMatch[1]!), String(body.name ?? ''));
        return json(res, 201, { project });
      }
      const projOverviewMatch = /^\/api\/projects\/([^/]+)\/overview$/.exec(path);
      if (projOverviewMatch && method === 'GET') {
        const overview = runner.workspaces.getProjectOverview(decodeURIComponent(projOverviewMatch[1]!), runner.listTasks());
        return json(res, 200, overview);
      }
      if (path === '/api/memory/pending' && method === 'GET') {
        const projectId = url.searchParams.get('projectId') || undefined;
        return json(res, 200, runner.getPendingMemoryView(projectId));
      }
      const memApproveMatch = /^\/api\/memory\/([^/]+)\/approve$/.exec(path);
      if (memApproveMatch && method === 'POST') {
        const approved = runner.approveMemory(decodeURIComponent(memApproveMatch[1]!));
        return json(res, 200, { ok: true, ...approved, pendingMemories: runner.getPendingMemoryView().grouped });
      }
      const memRemoveMatch = /^\/api\/memory\/([^/]+)\/remove$/.exec(path);
      if (memRemoveMatch && method === 'POST') {
        const removed = runner.removeMemory(decodeURIComponent(memRemoveMatch[1]!));
        return json(res, 200, { ok: true, candidate: removed, pendingMemories: runner.getPendingMemoryView().grouped });
      }
      const agentRuntimeMatch = /^\/api\/agents\/([^/]+)\/runtime$/.exec(path);
      if (agentRuntimeMatch && method === 'POST') {
        const body = await readBody(req);
        const action = body.action === 'sleep' ? 'sleep' : 'activate';
        const agent = runner.workspaces.setAgentRuntime(decodeURIComponent(agentRuntimeMatch[1]!), action);
        return json(res, 200, { agent });
      }
      const agentStateMatch = /^\/api\/agents\/([^/]+)\/state$/.exec(path);
      if (agentStateMatch && method === 'GET') {
        const key = decodeURIComponent(agentStateMatch[1]!);
        const found = runner.workspaces.findAgent(key);
        if (!found) return json(res, 404, { error: 'agent not found' });
        const scopeProjId = found.agent.role === 'ceo' ? undefined : found.project.id;
        const tasks = scopeProjId ? runner.listTasks(scopeProjId) : runner.listTasks();
        const pendingMemoryView = runner.getPendingMemoryView(scopeProjId);
        return json(res, 200, {
          sessionId: key,
          sessionPath: runner.workspaces.sessionPath(key),
          allowedPaths: runner.workspaces.getAllowedPathsForAgent(key),
          agent: found.agent,
          project: found.project,
          board: { todos: found.project.todos, tasks, pendingMemories: pendingMemoryView.grouped },
          tickets: found.project.tickets,
          inbox: runner.workspaces.readInbox(key),
          pendingMemories: pendingMemoryView.grouped,
          projectMemories: runner.workspaces.listProjectMemories(found.project.id, 30),
          messages: runner.readChatHistory(200, key),
        });
      }
      const agentPathsMatch = /^\/api\/agents\/([^/]+)\/paths$/.exec(path);
      if (agentPathsMatch && method === 'POST') {
        const body = await readBody(req);
        const pathValue = String(body.path ?? '').trim();
        if (!pathValue) return json(res, 400, { error: 'path is required' });
        const allowedPaths = runner.workspaces.grantAllowedPath({ agentKey: decodeURIComponent(agentPathsMatch[1]!), path: pathValue });
        return json(res, 200, { allowedPaths });
      }
      const agentBoardMatch = /^\/api\/agents\/([^/]+)\/board$/.exec(path);
      if (agentBoardMatch && method === 'POST') {
        const body = await readBody(req);
        const project = runner.workspaces.addBoardItem(decodeURIComponent(agentBoardMatch[1]!), String(body.item ?? body.todo ?? ''));
        return json(res, 200, { todos: project.todos });
      }
      const agentTicketMatch = /^\/api\/agents\/([^/]+)\/tickets$/.exec(path);
      if (agentTicketMatch && method === 'POST') {
        const body = await readBody(req);
        const project = runner.workspaces.addTicket(decodeURIComponent(agentTicketMatch[1]!), String(body.ticket ?? ''));
        return json(res, 200, { tickets: project.tickets });
      }
      const agentPatrolMatch = /^\/api\/agents\/([^/]+)\/patrol$/.exec(path);
      if (agentPatrolMatch && method === 'POST') {
        const body = await readBody(req);
        const agent = runner.workspaces.updatePatrol(decodeURIComponent(agentPatrolMatch[1]!), {
          enabled: typeof body.enabled === 'boolean' ? body.enabled : undefined,
          intervalMinutes: typeof body.intervalMinutes === 'number' ? body.intervalMinutes : undefined,
          prompt: typeof body.prompt === 'string' ? body.prompt : undefined,
        });
        return json(res, 200, { agent });
      }
      const agentCommMatch = /^\/api\/agents\/([^/]+)\/comm$/.exec(path);
      if (agentCommMatch && method === 'POST') {
        const body = await readBody(req);
        const result = sendAgentMessage({
          store: runner.store,
          workspaces: runner.workspaces,
          fromAgentKey: decodeURIComponent(agentCommMatch[1]!),
          toAgentKey: String(body.toAgentKey ?? ''),
          taskId: typeof body.taskId === 'string' ? body.taskId : undefined,
          messageId: typeof body.messageId === 'string' ? body.messageId : undefined,
          subject: String(body.subject ?? '内部协作消息'),
          body: String(body.body ?? ''),
        });
        return json(res, 200, result);
      }
      const agentSessionRemoveMatch = /^\/api\/agents\/([^/]+)\/session\/remove$/.exec(path);
      if (agentSessionRemoveMatch && method === 'POST') {
        const body = await readBody(req);
        const key = decodeURIComponent(agentSessionRemoveMatch[1]!);
        const messages = runner.removeSessionMessage(key, Number(body.seq));
        return json(res, 200, { messages });
      }
      const agentSessionForkMatch = /^\/api\/agents\/([^/]+)\/session\/fork$/.exec(path);
      if (agentSessionForkMatch && method === 'POST') {
        const body = await readBody(req);
        const key = decodeURIComponent(agentSessionForkMatch[1]!);
        const forked = runner.forkSessionAt(key, Number(body.seq));
        return json(res, 201, forked);
      }
      const agentSessionRerunMatch = /^\/api\/agents\/([^/]+)\/session\/rerun$/.exec(path);
      if (agentSessionRerunMatch && method === 'POST') {
        const body = await readBody(req);
        const key = decodeURIComponent(agentSessionRerunMatch[1]!);
        const overrideText = typeof body.input === 'string' ? body.input : undefined;
        const result = await runner.rerunSessionFrom(key, Number(body.seq), overrideText);
        return json(res, 200, result);
      }
      const agentDebugCtxMatch = /^\/api\/agents\/([^/]+)\/debug-context$/.exec(path);
      if (agentDebugCtxMatch && method === 'GET') {
        const key = decodeURIComponent(agentDebugCtxMatch[1]!);
        const taskId = url.searchParams.get('taskId') || undefined;
        const userSeqRaw = url.searchParams.get('userSeq');
        const userSeq =
          userSeqRaw !== null && userSeqRaw !== '' && !Number.isNaN(Number(userSeqRaw))
            ? Number(userSeqRaw)
            : undefined;
        const requestId = url.searchParams.get('requestId') || undefined;
        const allRequests = runner
          .getAgentDebugRequests(key, 60)
          .sort((a, b) => a.ts.localeCompare(b.ts) || a.seq - b.seq);
        const requests = allRequests.map((r, i) => ({
          ...r,
          diffWithPrev: i > 0 ? buildDebugRequestDiff(allRequests[i - 1]!, r) : null,
        }));
        let selectedIndex = requests.length - 1;
        if (requestId) {
          const idx = requests.findIndex((r) => (r.data as { requestId?: string } | undefined)?.requestId === requestId);
          if (idx >= 0) selectedIndex = idx;
        } else if (typeof userSeq === 'number') {
          let matched = -1;
          for (let i = 0; i < requests.length; i += 1) {
            if ((requests[i]!.data as { userMsgSeq?: number } | undefined)?.userMsgSeq === userSeq) matched = i;
          }
          if (matched >= 0) selectedIndex = matched;
        } else if (taskId) {
          let matched = -1;
          for (let i = 0; i < requests.length; i += 1) {
            if ((requests[i]!.data as { taskId?: string } | undefined)?.taskId === taskId) matched = i;
          }
          if (matched >= 0) selectedIndex = matched;
        }
        const selectedReq = selectedIndex >= 0 ? requests[selectedIndex]! : null;
        const selData = (selectedReq?.data ?? {}) as {
          requestId?: string;
          taskId?: string;
          userMsgSeq?: number;
          userPreview?: string;
          phase?: string;
        };
        const effTaskId = taskId ?? (typeof selData.taskId === 'string' && selData.taskId ? selData.taskId : undefined);
        const effUserSeq = typeof userSeq === 'number' ? userSeq : (typeof selData.userMsgSeq === 'number' ? selData.userMsgSeq : null);
        const effRequestId = typeof selData.requestId === 'string' ? selData.requestId : (requestId ?? null);
        const boundType: 'qa_request' | 'task' | 'session' = effTaskId
          ? 'task'
          : (typeof userSeq === 'number' || Boolean(requestId) || selData.phase === 'intake' ? 'qa_request' : 'session');
        const taskLayers = effTaskId ? runner.getStructuredContext(effTaskId) : [];
        const view = runner.getDebugContextView(key, {
          taskId: effTaskId,
          isolateQa: boundType === 'qa_request',
        });
        const binding = {
          boundType,
          agentKey: key,
          taskId: effTaskId ?? null,
          userSeq: effUserSeq,
          userPreview: typeof selData.userPreview === 'string' ? selData.userPreview : null,
          selectedRequestId: effRequestId,
          selectedIndex,
          totalRequests: requests.length,
        };
        return json(res, 200, {
          agentKey: key,
          taskId: effTaskId ?? null,
          userSeq: effUserSeq,
          requestId: effRequestId,
          selectedIndex,
          binding,
          requests,
          taskLayers,
          view,
        });
      }
      if (path === '/api/auth/session' && method === 'GET') {
        return json(res, 200, { authenticated: true, local: true });
      }
      const projConcMatch = /^\/api\/projects\/([^/]+)\/concurrency$/.exec(path);
      if (projConcMatch && method === 'POST') {
        const projId = decodeURIComponent(projConcMatch[1]!);
        const body = await readBody(req);
        const updated = runner.workspaces.setProjectConcurrency(
          projId,
          {
            ...(typeof body.highConcurrency === 'boolean' ? { highConcurrency: body.highConcurrency } : {}),
            ...(typeof body.maxConcurrency === 'number' ? { maxConcurrency: body.maxConcurrency } : {}),
          },
          runner.getMaxConcurrent(),
        );
        return json(res, 200, {
          projectId: updated.id,
          concurrency: runner.getProjectConcurrency(updated.id),
          globalMaxConcurrency: runner.getMaxConcurrent(),
        });
      }
      if (path === '/api/scope/status' && method === 'GET') {
        const agentKey = url.searchParams.get('agentKey') || 'gp-mvp:ceo';
        const projectId = url.searchParams.get('projectId') || undefined;
        const includeHistorical = url.searchParams.get('includeHistorical') !== 'false';
        return json(res, 200, runner.getScopeStatus(agentKey, projectId, includeHistorical));
      }
      if ((path === '/api/runtime/status' || path === '/api/dashboard') && method === 'GET') {
        return json(res, 200, {
          ...runner.status(),
          maxConcurrentTasks: runner.getMaxConcurrent(),
          contextWindowTokens: runner.getContextWindowTokens(),
        });
      }
      if (path === '/api/chat/history' && method === 'GET') {
        const agentKey = url.searchParams.get('agentKey') || undefined;
        const allTasks = runner.listTasks();
        const tasks = (agentKey
          ? allTasks.filter((t) => {
              if (t.agentKey === agentKey) return true;
              if (agentKey.endsWith(':explicit') && t.agentKey === agentKey.replace(/:explicit$/, ':implicit')) return true;
              if (!t.agentKey && agentKey.endsWith(':ceo')) return true;
              return false;
            })
          : allTasks).map((t) => ({ ...t, steps: runner.getTaskSteps(t.taskId) }));
        return json(res, 200, { messages: runner.readChatHistory(200, agentKey), tasks });
      }
      if (path === '/api/chat' && method === 'POST') {
        const body = await readBody(req);
        const rawText = String(body.input ?? body.text ?? body.rawInput ?? '').trim();
        const rawImages = Array.isArray(body.images) ? body.images : [];
        const images = rawImages
          .filter((img): img is Record<string, unknown> => typeof img === 'object' && img !== null && typeof (img as { dataUrl?: unknown }).dataUrl === 'string' && String((img as { dataUrl: string }).dataUrl).startsWith('data:image/'))
          .slice(0, 8)
          .map((img, idx) => ({
            id: typeof img.id === 'string' && img.id ? img.id : `img-${idx + 1}`,
            name: typeof img.name === 'string' ? img.name : `image-${idx + 1}.png`,
            mimeType: typeof img.mimeType === 'string' && img.mimeType.startsWith('image/') ? img.mimeType : 'image/png',
            dataUrl: String(img.dataUrl),
            ...(typeof img.sizeBytes === 'number' ? { sizeBytes: img.sizeBytes } : {}),
          }));
        const text = rawText || (images.length > 0 ? '请分析我附上的图片' : '');
        if (!text) return json(res, 400, { error: 'input or images is required' });
        const taskId = typeof body.taskId === 'string' && body.taskId.trim() ? body.taskId.trim() : undefined;
        const agentKey = typeof body.agentKey === 'string' && body.agentKey.trim() ? body.agentKey.trim() : undefined;
        const mode = body.mode === 'steer' || body.mode === 'queue' ? body.mode : 'auto';
        const result = await runner.receiveExplicitInput(text, { taskId, agentKey, mode, ...(images.length > 0 ? { images } : {}) });
        return json(res, 200, result);
      }
      if (path === '/api/events' && method === 'GET') {
        res.writeHead(200, {
          'content-type': 'text/event-stream',
          'cache-control': 'no-cache',
          connection: 'keep-alive',
        });
        const safeWrite = (chunk: string): boolean => {
          try {
            res.write(chunk);
            return true;
          } catch {
            return false;
          }
        };
        safeWrite(`event: snapshot\ndata: ${JSON.stringify(runner.status())}\n\n`);
        let cleaned = false;
        const unsubscribe = runner.subscribeAll((evt) => {
          if (!safeWrite(`event: update\ndata: ${JSON.stringify(evt)}\n\n`)) cleanup();
        });
        const heartbeat = setInterval(() => {
          if (!safeWrite(': ping\n\n')) cleanup();
        }, 15_000);
        const cleanup = () => {
          if (cleaned) return;
          cleaned = true;
          clearInterval(heartbeat);
          unsubscribe();
        };
        req.on('close', cleanup);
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
        const projectId = url.searchParams.get('projectId') || undefined;
        return json(res, 200, { tasks: runner.listTasks(projectId) });
      }
      if (path === '/api/tasks' && method === 'POST') {
        const body = await readBody(req);
        const directive = String(body.directive ?? body.input ?? '').trim();
        if (!directive) return json(res, 400, { error: 'directive is required' });
        const title = String(body.title ?? directive.slice(0, 60));
        const task = runner.createTask({
          title,
          directive,
          projectId: typeof body.projectId === 'string' ? body.projectId : undefined,
          parentTaskId: typeof body.parentTaskId === 'string' ? body.parentTaskId : undefined,
          creatorId: typeof body.creatorId === 'string' ? body.creatorId : undefined,
          initialOwner: typeof body.initialOwner === 'string' ? body.initialOwner : undefined,
          agentKey: typeof body.agentKey === 'string' ? body.agentKey : undefined,
          requiresCreatorClose: typeof body.requiresCreatorClose === 'boolean' ? body.requiresCreatorClose : undefined,
          autoDispatch: body.autoDispatch !== false,
        });
        return json(res, 201, { task });
      }
      const taskMatch = /^\/api\/tasks\/([^/]+)$/.exec(path);
      if (taskMatch && method === 'GET') {
        const task = runner.getTask(decodeURIComponent(taskMatch[1]!));
        return task ? json(res, 200, { task }) : json(res, 404, { error: 'task not found' });
      }
      const handoffMatch = /^\/api\/tasks\/([^/]+)\/handoff$/.exec(path);
      if (handoffMatch && method === 'POST') {
        const body = await readBody(req);
        const taskId = decodeURIComponent(handoffMatch[1]!);
        const toOwner = String(body.toOwner ?? '').trim();
        if (!toOwner) return json(res, 400, { error: 'toOwner is required' });
        const stage = (typeof body.stage === 'string' ? body.stage : 'executing') as Exclude<TaskStage, 'closed'>;
        try {
          const task = runner.handoffTask({
            taskId,
            fromActorId: String(body.fromActorId ?? 'user'),
            toOwner,
            expectedEpoch: typeof body.expectedEpoch === 'number' ? body.expectedEpoch : undefined,
            stage,
            reason: typeof body.reason === 'string' ? body.reason : undefined,
            progressNote: typeof body.progressNote === 'string' ? body.progressNote : undefined,
          });
          return json(res, 200, { task: runner.getTask(task.taskId) });
        } catch (err) {
          const code = (err as { code?: string })?.code;
          if (code === 'TASK_CAS_CONFLICT') {
            return json(res, 409, { error: err instanceof Error ? err.message : String(err), code });
          }
          throw err;
        }
      }
      const closeMatch = /^\/api\/tasks\/([^/]+)\/close$/.exec(path);
      if (closeMatch && method === 'POST') {
        const body = await readBody(req);
        const taskId = decodeURIComponent(closeMatch[1]!);
        const callerId = String(body.callerId ?? 'user');
        try {
          const task = runner.closeTask({
            taskId,
            callerId,
            expectedEpoch: typeof body.expectedEpoch === 'number' ? body.expectedEpoch : undefined,
            outcome: body.outcome === 'stopped' || body.outcome === 'failed' ? body.outcome : 'succeeded',
            summary: typeof body.summary === 'string' ? body.summary : undefined,
          });
          return json(res, 200, { task: runner.getTask(task.taskId) });
        } catch (err) {
          const code = (err as { code?: string })?.code;
          if (code === 'TASK_CLOSE_FORBIDDEN') {
            return json(res, 403, { error: err instanceof Error ? err.message : String(err), code });
          }
          if (code === 'TASK_CAS_CONFLICT') {
            return json(res, 409, { error: err instanceof Error ? err.message : String(err), code });
          }
          throw err;
        }
      }
      const inputMatch = /^\/api\/tasks\/([^/]+)\/input$/.exec(path);
      if (inputMatch && method === 'POST') {
        const body = await readBody(req);
        const taskId = decodeURIComponent(inputMatch[1]!);
        const text = String(body.text ?? body.input ?? '');
        const outcome = await runner.receiveExplicitInput(text, {
          taskId,
          agentKey: typeof body.agentKey === 'string' ? body.agentKey : undefined,
        });
        return json(res, 200, { task: outcome.task ?? runner.getTask(taskId) });
      }
      const stopMatch = /^\/api\/tasks\/([^/]+)\/stop$/.exec(path);
      if (stopMatch && method === 'POST') {
        const task = await runner.stop(decodeURIComponent(stopMatch[1]!));
        return json(res, 200, { task });
      }
      const resumeMatch = /^\/api\/tasks\/([^/]+)\/resume$/.exec(path);
      if (resumeMatch && method === 'POST') {
        const body = await readBody(req);
        const task = runner.resumeTask(decodeURIComponent(resumeMatch[1]!), typeof body.input === 'string' ? body.input : undefined);
        return json(res, 200, { task });
      }
      const startMatch = /^\/api\/tasks\/([^/]+)\/start$/.exec(path);
      if (startMatch && method === 'POST') {
        const task = runner.restartTask(decodeURIComponent(startMatch[1]!));
        return json(res, 201, { task });
      }
      const releaseMatch = /^\/api\/tasks\/([^/]+)\/release$/.exec(path);
      if (releaseMatch && method === 'POST') {
        await runner.releaseTaskResources(decodeURIComponent(releaseMatch[1]!));
        return json(res, 200, { ok: true });
      }
      const ckptRemoveMatch = /^\/api\/tasks\/([^/]+)\/checkpoints\/([^/]+)\/remove$/.exec(path);
      if (ckptRemoveMatch && method === 'POST') {
        const taskId = decodeURIComponent(ckptRemoveMatch[1]!);
        const checkpointId = decodeURIComponent(ckptRemoveMatch[2]!);
        const task = runner.removeTaskCheckpoint(taskId, checkpointId);
        if (!task) return json(res, 404, { error: 'task not found' });
        return json(res, 200, { ok: true, task });
      }
      const entryRemoveMatch = /^\/api\/tasks\/([^/]+)\/entries\/([^/]+)\/remove$/.exec(path);
      if (entryRemoveMatch && method === 'POST') {
        const taskId = decodeURIComponent(entryRemoveMatch[1]!);
        const seq = Number(decodeURIComponent(entryRemoveMatch[2]!));
        const task = runner.removeTaskEntry(taskId, seq);
        if (!task) return json(res, 404, { error: 'task not found' });
        return json(res, 200, { ok: true, task });
      }
      const taskRemoveMatch = /^\/api\/tasks\/([^/]+)\/remove$/.exec(path);
      if (taskRemoveMatch && method === 'POST') {
        const taskId = decodeURIComponent(taskRemoveMatch[1]!);
        const removed = runner.removeTask(taskId);
        return json(res, 200, { ok: true, removed });
      }
      const ckptMatch = /^\/api\/tasks\/([^/]+)\/checkpoint$/.exec(path);
      if (ckptMatch && method === 'GET') {
        const taskId = decodeURIComponent(ckptMatch[1]!);
        const checkpoint = runner.getLatestCheckpoint(taskId);
        return json(res, 200, { taskId, checkpoint: checkpoint ?? null });
      }
      const detailMatch = /^\/api\/tasks\/([^/]+)\/detail\/([^/]+)$/.exec(path);
      if (detailMatch && method === 'GET') {
        const taskId = decodeURIComponent(detailMatch[1]!);
        const detailId = decodeURIComponent(detailMatch[2]!);
        const detail = runner.getTurnDetail(taskId, detailId);
        if (!detail) return json(res, 404, { error: 'turn detail not found' });
        return json(res, 200, { taskId, detailId, detail });
      }
      const ctxMatch = /^\/api\/tasks\/([^/]+)\/context$/.exec(path);
      if (ctxMatch && method === 'GET') {
        const taskId = decodeURIComponent(ctxMatch[1]!);
        return json(res, 200, { taskId, layers: runner.getStructuredContext(taskId) });
      }
      const traceMatch = /^\/api\/tasks\/([^/]+)\/trace$/.exec(path);
      if (traceMatch && method === 'GET') {
        const taskId = decodeURIComponent(traceMatch[1]!);
        const rawTrace = runner.readTrace(taskId);
        const source = rawTrace.length > 0
          ? rawTrace
          : runner.readJournal(taskId).filter((e) => e.kind === 'task.created' || e.kind === 'model.text' || e.kind === 'checkpoint');
        const entries = source.map((e) => {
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
            res.writeHead(200, {
              'content-type': mime,
              'cache-control': 'no-store, no-cache, must-revalidate',
            });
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
