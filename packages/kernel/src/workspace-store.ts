import { execFileSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';
import { AGENT_TEMPLATE_TABLE, type ConsoleAgentRole } from './config-table.js';
import type { JsonlStore } from './jsonl-store.js';
import type { AgentRuntimeStatus } from './types.js';
import {
  approveMemoryCandidateOp,
  commitProjectDefaultMemoryOp,
  groupPendingMemoriesByProjectAndCategory,
  listMemoryCandidatesOp,
  listProjectMemoriesOp,
  proposeMemoryCandidateOp,
  removeMemoryCandidateOp,
  type GroupedPendingMemoryView,
} from './operators/memory-ops.js';
import type { MemoryCandidate, ProjectMemoryRecord, TaskAuthorityRole } from './types.js';

export type { ConsoleAgentRole };

const PROJECT_SESSION_SUBDIRS = ['journal', 'checkpoints', 'index', 'artifacts', 'memory', 'locks', 'run-notes', 'explicit-interaction'] as const;

export function toProjectKey(cwd: string): string {
  return cwd.replace(/[^a-zA-Z0-9._-]/g, '-');
}

function ensureProjectSessionLayout(sessionRoot: string, projectKey: string, workspaceCwd: string, workspaceAlias?: string): void {
  const projectRoot = join(sessionRoot, projectKey);
  for (const sub of PROJECT_SESSION_SUBDIRS) {
    mkdirSync(join(projectRoot, sub), { recursive: true });
  }
  const manifestPath = join(projectRoot, 'project.json');
  if (!existsSync(manifestPath)) {
    const manifest = {
      schemaVersion: 1,
      projectKey,
      workspaceCwd,
      ...(workspaceAlias ? { workspaceAlias } : {}),
    };
    writeFileSync(manifestPath, JSON.stringify(manifest, null, 2) + '\n', 'utf8');
  }
}

export interface AgentInstanceState {
  readonly key: string;
  readonly role: ConsoleAgentRole;
  readonly name: string;
  live: boolean;
  runtimeStatus?: AgentRuntimeStatus;
  readonly reportChannel: string;
  readonly allowedTools: readonly string[];
  patrol: {
    enabled: boolean;
    intervalMinutes: number;
    prompt: string;
    lastRunAt?: string;
  };
}

export interface ProjectNode {
  readonly id: string;
  readonly name: string;
  readonly cwd: string;
  readonly creatorId?: string;
  readonly managerId?: string;
  highConcurrency?: boolean;
  maxConcurrency?: number;
  readonly bugs: string[];
  readonly tickets: string[];
  readonly todos: string[];
  readonly agents: AgentInstanceState[];
}

export interface WorkspaceNode {
  readonly id: string;
  readonly name: string;
  readonly cwd: string;
  readonly allowedPaths?: string[];
  readonly projects: ProjectNode[];
}

export interface WorkspaceRegistry {
  readonly globalProjects: ProjectNode[];
  readonly workspaces: WorkspaceNode[];
  ceoAllowedPaths?: string[];
}

function makeAgent(projId: string, role: ConsoleAgentRole, live = true): AgentInstanceState {
  const m = AGENT_TEMPLATE_TABLE[role];
  return {
    key: `${projId}:${role}`,
    role,
    name: m.name,
    live,
    runtimeStatus: live ? 'idle' : 'offline',
    reportChannel: m.reportChannel,
    allowedTools: [...m.allowedTools],
    patrol: {
      enabled: true,
      intervalMinutes: m.patrolInterval,
      prompt: m.patrolPrompt,
    },
  };
}

export class WorkspaceStore {
  private readonly registryPath: string;
  private registry: WorkspaceRegistry;

  constructor(private readonly dataRoot: string, defaultWorkspaceCwd: string, private readonly store: JsonlStore) {
    mkdirSync(dataRoot, { recursive: true });
    this.registryPath = join(dataRoot, 'workspaces.json');
    this.registry = this.loadOrInit(defaultWorkspaceCwd);
  }

  private loadOrInit(defaultCwd: string): WorkspaceRegistry {
    let reg: WorkspaceRegistry | undefined;
    if (existsSync(this.registryPath)) {
      try {
        reg = JSON.parse(readFileSync(this.registryPath, 'utf8')) as WorkspaceRegistry;
      } catch {
        // Re-initialize on corrupt registry file.
      }
    }
    if (!reg) {
      reg = {
        globalProjects: [
          {
            id: 'gp-mvp',
            name: '全局 MVP 总控',
            cwd: defaultCwd,
            creatorId: 'user',
            managerId: 'gp-mvp:ceo',
            bugs: ['暂无阻塞 Bug'],
            tickets: ['T-001 全局工作区协调与验收'],
            todos: ['跟踪各工作区主线推进'],
            agents: [makeAgent('gp-mvp', 'ceo', true)],
          },
        ],
        workspaces: [],
      };
    }
    const syncedTools = this.syncTemplateAllowedTools(reg);
    const pruned = this.pruneCeoFromWorkspaces(reg);
    const repaired = this.dedupeProjectIds(reg);
    const merged = this.mergeSessionWorkspaces(reg, defaultCwd);
    if (syncedTools || pruned || repaired || merged || !existsSync(this.registryPath)) {
      this.save(reg);
    }
    return reg;
  }

  private syncTemplateAllowedTools(reg: WorkspaceRegistry): boolean {
    let changed = false;
    const allProjects = [...reg.globalProjects, ...reg.workspaces.flatMap((w) => w.projects)];
    for (const proj of allProjects) {
      for (let i = 0; i < proj.agents.length; i += 1) {
        const a = proj.agents[i]!;
        const tpl = AGENT_TEMPLATE_TABLE[a.role];
        if (!tpl) continue;
        const missing = tpl.allowedTools.some((t) => !a.allowedTools.includes(t));
        if (missing || a.allowedTools.length !== tpl.allowedTools.length) {
          proj.agents[i] = { ...a, allowedTools: [...tpl.allowedTools] };
          changed = true;
        }
      }
    }
    return changed;
  }

  private isCeoControlPath(cwd: string): boolean {
    const root = resolve(this.dataRoot);
    const target = resolve(cwd);
    return target === root || target === resolve(root, 'workspace') || target.startsWith(`${root}/`);
  }

  private pruneCeoFromWorkspaces(reg: WorkspaceRegistry): boolean {
    const before = reg.workspaces.length;
    const kept = reg.workspaces.filter((w) => !this.isCeoControlPath(w.cwd));
    if (kept.length === before) return false;
    (reg as { workspaces: WorkspaceNode[] }).workspaces = kept;
    return true;
  }

  private dedupeProjectIds(reg: WorkspaceRegistry): boolean {
    const seen = new Set<string>();
    let changed = false;
    for (const ws of reg.workspaces) {
      for (let i = 0; i < ws.projects.length; i += 1) {
        const proj = ws.projects[i]!;
        if (!seen.has(proj.id)) {
          seen.add(proj.id);
          continue;
        }
        const nextId = `proj-${createHash('sha1').update(`${ws.cwd}:${i}:${proj.name}`).digest('hex').slice(0, 8)}`;
        ws.projects[i] = {
          ...proj,
          id: nextId,
          managerId: `${nextId}:explicit`,
          agents: proj.agents.map((a) => ({ ...a, key: `${nextId}:${a.role}` })),
        };
        seen.add(nextId);
        changed = true;
      }
    }
    return changed;
  }

  private mergeSessionWorkspaces(reg: WorkspaceRegistry, defaultCwd: string): boolean {
    const sessionRoot = join(this.dataRoot, 'sessions');
    if (!existsSync(sessionRoot)) return false;
    const knownCwds = new Set([
      ...reg.globalProjects.map((p) => p.cwd),
      ...reg.workspaces.map((w) => w.cwd),
    ]);
    let changed = false;
    for (const entry of readdirSync(sessionRoot, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      const manifestPath = join(sessionRoot, entry.name, 'project.json');
      if (!existsSync(manifestPath)) continue;
      try {
        const parsed = JSON.parse(readFileSync(manifestPath, 'utf8')) as {
          projectKey?: string;
          workspaceCwd?: string;
          workspaceAlias?: string;
        };
        const cwd = typeof parsed.workspaceCwd === 'string' ? parsed.workspaceCwd.trim() : '';
        if (!cwd || cwd === defaultCwd || this.isCeoControlPath(cwd) || knownCwds.has(cwd) || !existsSync(cwd)) continue;
        const projId = `proj-${createHash('sha1').update(cwd).digest('hex').slice(0, 8)}`;
        const name = parsed.workspaceAlias?.trim() || basename(cwd) || entry.name;
        reg.workspaces.push({
          id: `ws-${entry.name}`,
          name,
          cwd,
          projects: [
            {
              id: projId,
              name: `${name} 项目`,
              cwd,
              creatorId: 'user',
              managerId: `${projId}:explicit`,
              bugs: ['暂无'],
              tickets: ['已从历史会话目录恢复'],
              todos: ['继续推进'],
              agents: [
                makeAgent(projId, 'explicit', true),
                makeAgent(projId, 'implicit', true),
                makeAgent(projId, 'memory', true),
              ],
            },
          ],
        });
        knownCwds.add(cwd);
        changed = true;
      } catch {
        // Ignore malformed legacy project.json.
      }
    }
    return changed;
  }

  save(next: WorkspaceRegistry = this.registry): void {
    this.registry = next;
    writeFileSync(this.registryPath, JSON.stringify(next, null, 2) + '\n', 'utf8');
  }

  list(): WorkspaceRegistry {
    return this.registry;
  }

  createWorkspace(input: { readonly name: string; readonly cwd: string }): WorkspaceNode {
    const id = `ws-${randomUUID().slice(0, 8)}`;
    const projId = `proj-${randomUUID().slice(0, 8)}`;
    const ws: WorkspaceNode = {
      id,
      name: input.name.trim() || basename(input.cwd) || id,
      cwd: input.cwd.trim(),
      projects: [
        {
          id: projId,
          name: `${input.name.trim() || '默认'} 项目`,
          cwd: input.cwd.trim(),
          creatorId: 'user',
          managerId: `${projId}:explicit`,
          bugs: ['暂无'],
          tickets: ['初始化工单'],
          todos: ['拆解首轮目标'],
          agents: [
            makeAgent(projId, 'explicit', true),
            makeAgent(projId, 'implicit', true),
            makeAgent(projId, 'memory', true),
          ],
        },
      ],
    };
    this.registry.workspaces.push(ws);
    ensureProjectSessionLayout(join(this.dataRoot, 'sessions'), toProjectKey(ws.cwd), ws.cwd, ws.name);
    this.save();
    return ws;
  }

  createProject(scopeOrWsId: string, name: string): ProjectNode {
    const projId = `proj-${randomUUID().slice(0, 8)}`;
    if (scopeOrWsId === 'global') {
      const ceoCwd = this.registry.globalProjects[0]?.cwd ?? join(this.dataRoot, 'global', projId);
      const proj: ProjectNode = {
        id: projId,
        name: name.trim() || `CEO 项目 ${this.registry.globalProjects.length + 1}`,
        cwd: ceoCwd,
        creatorId: 'user',
        managerId: `${projId}:ceo`,
        highConcurrency: true,
        maxConcurrency: 8,
        bugs: ['暂无'],
        tickets: ['待建档'],
        todos: ['待拆解'],
        agents: [makeAgent(projId, 'ceo', true)],
      };
      this.registry.globalProjects.push(proj);
      this.save();
      return proj;
    }
    const ws = this.registry.workspaces.find((w) => w.id === scopeOrWsId);
    if (!ws) throw new Error(`unknown workspace: ${scopeOrWsId}`);
    const proj: ProjectNode = {
      id: projId,
      name: name.trim() || `项目 ${ws.projects.length + 1}`,
      cwd: ws.cwd,
      creatorId: 'user',
      managerId: `${projId}:explicit`,
      highConcurrency: true,
      maxConcurrency: 8,
      bugs: ['暂无'],
      tickets: ['待建档'],
      todos: ['待拆解'],
      agents: [
        makeAgent(projId, 'explicit', true),
        makeAgent(projId, 'implicit', true),
        makeAgent(projId, 'memory', true),
      ],
    };
    ws.projects.push(proj);
    this.save();
    return proj;
  }

  findProject(projId: string): ProjectNode | undefined {
    for (const p of this.registry.globalProjects) {
      if (p.id === projId) return p;
    }
    for (const ws of this.registry.workspaces) {
      const found = ws.projects.find((p) => p.id === projId);
      if (found) return found;
    }
    return undefined;
  }

  setProjectConcurrency(
    projId: string,
    patch: { readonly highConcurrency?: boolean; readonly maxConcurrency?: number },
    globalMax = 32,
  ): ProjectNode {
    const proj = this.findProject(projId);
    if (!proj) throw new Error(`unknown project: ${projId}`);
    if (typeof patch.highConcurrency === 'boolean') proj.highConcurrency = patch.highConcurrency;
    if (typeof patch.maxConcurrency === 'number' && Number.isFinite(patch.maxConcurrency)) {
      proj.maxConcurrency = Math.max(1, Math.min(globalMax, Math.floor(patch.maxConcurrency)));
    }
    this.save();
    return proj;
  }

  findAgent(agentKey: string): { project: ProjectNode; agent: AgentInstanceState } | undefined {
    const all = [...this.registry.globalProjects, ...this.registry.workspaces.flatMap((w) => w.projects)];
    for (const project of all) {
      const agent = project.agents.find((a) => a.key === agentKey);
      if (agent) return { project, agent };
    }
    return undefined;
  }

  getAuthorityRolesForActor(actorId: string, projectId?: string): TaskAuthorityRole[] {
    if (!actorId) return [];
    if (actorId === 'user' || actorId === 'project_creator') return ['project_creator'];
    if (actorId === 'admin' || actorId.endsWith(':ceo')) return ['admin', 'manager'];
    const found = this.findAgent(actorId);
    if (!found) return [];
    if (found.agent.role === 'ceo') return ['admin', 'manager'];
    if ((!projectId || found.project.id === projectId) && found.agent.role === 'explicit') {
      return ['manager'];
    }
    return ['executor'];
  }

  filterTasksForProject<T extends { readonly projectId?: string; readonly agentKey?: string }>(
    projId: string,
    tasks: readonly T[],
  ): T[] {
    const isDefaultGlobal = this.registry.globalProjects[0]?.id === projId;
    return tasks.filter((t) => {
      if (t.projectId) return t.projectId === projId;
      if (t.agentKey) return t.agentKey.startsWith(`${projId}:`);
      return isDefaultGlobal;
    });
  }

  setAgentRuntime(agentKey: string, action: 'activate' | 'sleep'): AgentInstanceState {
    const found = this.findAgent(agentKey);
    if (!found) throw new Error(`unknown agent: ${agentKey}`);
    found.agent.live = action === 'activate';
    found.agent.runtimeStatus = action === 'activate' ? 'idle' : 'offline';
    this.save();
    return found.agent;
  }

  updatePatrol(agentKey: string, patch: { readonly enabled?: boolean; readonly intervalMinutes?: number; readonly prompt?: string }): AgentInstanceState {
    const found = this.findAgent(agentKey);
    if (!found) throw new Error(`unknown agent: ${agentKey}`);
    if (typeof patch.enabled === 'boolean') found.agent.patrol.enabled = patch.enabled;
    if (typeof patch.intervalMinutes === 'number' && patch.intervalMinutes > 0) found.agent.patrol.intervalMinutes = patch.intervalMinutes;
    if (typeof patch.prompt === 'string') found.agent.patrol.prompt = patch.prompt;
    this.save();
    return found.agent;
  }

  projectMemoryPath(projId: string): string {
    const project = this.findProject(projId);
    const isGlobal = this.registry.globalProjects.some((p) => p.id === projId);
    const projKey = isGlobal || !project ? `global-${projId}` : `${toProjectKey(project.cwd)}-${projId}`;
    return join(this.dataRoot, 'sessions', projKey, 'memory', 'project-memories.jsonl');
  }

  commitProjectDefaultMemory(input: {
    readonly projectId: string;
    readonly category?: string;
    readonly title: string;
    readonly content: string;
    readonly sourceTaskId?: string;
  }): ProjectMemoryRecord {
    return commitProjectDefaultMemoryOp(this.store, this.projectMemoryPath(input.projectId), input);
  }

  listProjectMemories(projId: string, limit = 100): ProjectMemoryRecord[] {
    return listProjectMemoriesOp(this.store, this.projectMemoryPath(projId), limit);
  }

  proposeMemoryApproval(input: {
    readonly projectId: string;
    readonly category?: string;
    readonly title: string;
    readonly content: string;
    readonly sourceTaskId?: string;
    readonly createdBy: string;
  }): MemoryCandidate {
    const proj = this.findProject(input.projectId);
    return proposeMemoryCandidateOp(this.store, {
      ...input,
      projectName: proj?.name ?? input.projectId,
    });
  }

  listPendingMemoryApprovals(projectId?: string): MemoryCandidate[] {
    return listMemoryCandidatesOp(this.store, { projectId, status: 'pending' });
  }

  listGroupedPendingMemories(projectId?: string): GroupedPendingMemoryView[] {
    return groupPendingMemoriesByProjectAndCategory(this.listPendingMemoryApprovals(projectId));
  }

  approveMemoryCandidate(candidateId: string): { readonly candidate: MemoryCandidate; readonly record: ProjectMemoryRecord } {
    return approveMemoryCandidateOp(this.store, (projId) => this.projectMemoryPath(projId), candidateId);
  }

  removeMemoryCandidate(candidateId: string): MemoryCandidate {
    return removeMemoryCandidateOp(this.store, candidateId);
  }

  getProjectOverview(
    projId: string,
    allTasks: readonly {
      readonly taskId: string;
      readonly title: string;
      readonly status: string;
      readonly projectId?: string;
      readonly agentKey?: string;
      readonly currentOwner?: string;
      readonly stage?: string;
      readonly semanticStage?: string;
    }[],
  ): {
    readonly project: ProjectNode;
    readonly worktrees: readonly string[];
    readonly tasks: typeof allTasks;
    readonly memories: readonly ProjectMemoryRecord[];
    readonly pendingMemories: readonly GroupedPendingMemoryView[];
    readonly stats: {
      readonly total: number;
      readonly running: number;
      readonly waitingOrReview: number;
      readonly succeeded: number;
      readonly failed: number;
      readonly activeAgents: number;
      readonly pendingApprovals: number;
    };
  } {
    const project = this.findProject(projId);
    if (!project) throw new Error(`unknown project: ${projId}`);
    const projectTasks = this.filterTasksForProject(projId, allTasks);
    const pendingList = this.listPendingMemoryApprovals(projId);
    const pendingGrouped = groupPendingMemoriesByProjectAndCategory(pendingList);
    let worktrees: string[] = ['main'];
    if (existsSync(join(project.cwd, '.git'))) {
      try {
        const out = execFileSync('git', ['worktree', 'list'], { cwd: project.cwd, encoding: 'utf8' });
        worktrees = out.trim().split('\n').filter(Boolean);
      } catch {
        // Ignore git worktree list failure.
      }
    }
    return {
      project,
      worktrees,
      tasks: projectTasks,
      memories: this.listProjectMemories(projId, 50),
      pendingMemories: pendingGrouped,
      stats: {
        total: projectTasks.length,
        running: projectTasks.filter((t) => t.status === 'running' || t.status === 'queued').length,
        waitingOrReview: projectTasks.filter((t) => t.status === 'waiting' || t.status === 'ready_for_review').length,
        succeeded: projectTasks.filter((t) => t.status === 'succeeded').length,
        failed: projectTasks.filter((t) => t.status === 'failed' || t.status === 'blocked').length,
        activeAgents: project.agents.filter((a) => a.live).length,
        pendingApprovals: pendingList.length,
      },
    };
  }

  private agentDataDir(agentKey: string): string {
    const found = this.findAgent(agentKey);
    if (found) {
      const isGlobal = this.registry.globalProjects.some((p) => p.id === found.project.id);
      const projKey = isGlobal ? `global-${found.project.id}` : toProjectKey(found.project.cwd);
      return join(this.dataRoot, 'sessions', projKey, 'agents', found.agent.role);
    }
    return join(this.dataRoot, 'agents', agentKey.replace(/[^a-zA-Z0-9_-]/g, '_'));
  }

  sessionPath(agentKey: string): string {
    const target = join(this.agentDataDir(agentKey), 'session.jsonl');
    const legacy = join(this.dataRoot, 'agents', agentKey.replace(/[^a-zA-Z0-9_-]/g, '_'), 'session.jsonl');
    if (!existsSync(target) && existsSync(legacy)) return legacy;
    return target;
  }

  inboxPath(agentKey: string): string {
    const target = join(this.agentDataDir(agentKey), 'inbox.jsonl');
    const legacy = join(this.dataRoot, 'agents', agentKey.replace(/[^a-zA-Z0-9_-]/g, '_'), 'inbox.jsonl');
    if (!existsSync(target) && existsSync(legacy)) return legacy;
    return target;
  }

  addBoardItem(agentKey: string, item: string): ProjectNode {
    const found = this.findAgent(agentKey);
    if (!found) throw new Error(`unknown agent: ${agentKey}`);
    const trimmed = item.trim();
    if (!trimmed) throw new Error('board item is required');
    found.project.todos.push(trimmed);
    this.save();
    return found.project;
  }

  addTicket(agentKey: string, ticket: string): ProjectNode {
    const found = this.findAgent(agentKey);
    if (!found) throw new Error(`unknown agent: ${agentKey}`);
    const trimmed = ticket.trim();
    if (!trimmed) throw new Error('ticket is required');
    found.project.tickets.push(trimmed);
    this.save();
    return found.project;
  }

  getAllowedPathsForAgent(agentKey?: string): string[] {
    if (!agentKey) return [];
    const found = this.findAgent(agentKey);
    if (!found) return [];
    if (found.agent.role === 'ceo') {
      return [...new Set([
        join(this.dataRoot, 'workspace'),
        ...(this.registry.ceoAllowedPaths ?? []),
        ...this.registry.workspaces.map((w) => w.cwd),
      ])];
    }
    const ws = this.registry.workspaces.find((w) => w.projects.some((p) => p.id === found.project.id));
    return [...(ws?.allowedPaths ?? [])];
  }

  grantAllowedPath(input: { readonly workspaceId?: string; readonly agentKey?: string; readonly path: string }): string[] {
    const normalized = resolve(input.path.trim());
    if (input.workspaceId) {
      const ws = this.registry.workspaces.find((w) => w.id === input.workspaceId) as (WorkspaceNode & { allowedPaths?: string[] }) | undefined;
      if (!ws) throw new Error(`unknown workspace: ${input.workspaceId}`);
      ws.allowedPaths = [...new Set([...(ws.allowedPaths ?? []), normalized])];
      this.save();
      return ws.allowedPaths;
    }
    if (input.agentKey) {
      const found = this.findAgent(input.agentKey);
      if (!found) throw new Error(`unknown agent: ${input.agentKey}`);
      if (found.agent.role === 'ceo' || this.registry.globalProjects.some((p) => p.id === found.project.id)) {
        this.registry.ceoAllowedPaths = [...new Set([...(this.registry.ceoAllowedPaths ?? []), normalized])];
        this.save();
        return this.registry.ceoAllowedPaths;
      }
      const ws = this.registry.workspaces.find((w) => w.projects.some((p) => p.id === found.project.id)) as (WorkspaceNode & { allowedPaths?: string[] }) | undefined;
      if (!ws) throw new Error(`workspace not found for agent: ${input.agentKey}`);
      ws.allowedPaths = [...new Set([...(ws.allowedPaths ?? []), normalized])];
      this.save();
      return ws.allowedPaths;
    }
    throw new Error('workspaceId or agentKey is required');
  }

  forkProjectFromAgent(agentKey: string): { readonly project: ProjectNode; readonly forkedAgentKey: string } {
    const found = this.findAgent(agentKey);
    if (!found) throw new Error(`unknown agent: ${agentKey}`);
    const isGlobal = this.registry.globalProjects.some((p) => p.id === found.project.id);
    if (isGlobal) {
      const proj = this.createProject('global', `${found.project.name} (分支)`);
      return { project: proj, forkedAgentKey: `${proj.id}:${found.agent.role}` };
    }
    const ws = this.registry.workspaces.find((w) => w.projects.some((p) => p.id === found.project.id));
    if (!ws) throw new Error(`workspace not found for agent: ${agentKey}`);
    const proj = this.createProject(ws.id, `${found.project.name} (分支)`);
    return { project: proj, forkedAgentKey: `${proj.id}:${found.agent.role}` };
  }

  readInbox(agentKey: string, limit = 50): unknown[] {
    const entries = this.store.tail(this.inboxPath(agentKey), limit);
    const found = this.findAgent(agentKey);
    // Surface unapproved pending memories continuously in user-facing CEO / Explicit inboxes.
    if (found && (found.agent.role === 'ceo' || found.agent.role === 'explicit')) {
      const scopeProjId = found.agent.role === 'ceo' ? undefined : found.project.id;
      const pending = this.listPendingMemoryApprovals(scopeProjId);
      const syntheticPending = pending.map((m) => ({
        seq: 0,
        ts: m.createdAt,
        kind: 'memory.pending_approval',
        data: {
          candidateId: m.candidateId,
          projectId: m.projectId,
          projectName: m.projectName,
          category: m.category,
          title: m.title,
          content: m.content,
          sourceTaskId: m.sourceTaskId,
          status: m.status,
        },
      }));
      return [...syntheticPending, ...entries];
    }
    return entries;
  }
}
