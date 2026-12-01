import { execFileSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import type { JsonlStore } from './jsonl-store.js';

export type ConsoleAgentRole = 'ceo' | 'explicit' | 'implicit' | 'memory';

export interface AgentInstanceState {
  readonly key: string;
  readonly role: ConsoleAgentRole;
  readonly name: string;
  live: boolean;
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
  readonly bugs: string[];
  readonly tickets: string[];
  readonly todos: string[];
  readonly agents: AgentInstanceState[];
}

export interface WorkspaceNode {
  readonly id: string;
  readonly name: string;
  readonly cwd: string;
  readonly projects: ProjectNode[];
}

export interface WorkspaceRegistry {
  readonly globalProjects: ProjectNode[];
  readonly workspaces: WorkspaceNode[];
}

const ROLE_META: Readonly<Record<ConsoleAgentRole, { name: string; channel: string; tools: readonly string[]; patrolInterval: number; patrolPrompt: string }>> = {
  ceo: {
    name: 'CEO',
    channel: '全局控制台 + 跨工作区路由',
    tools: ['comm.send', 'comm.inbox', 'board.read', 'patrol.status'],
    patrolInterval: 30,
    patrolPrompt: '巡检跨工作区阻塞、待验收交付与资源释放。',
  },
  explicit: {
    name: '显式 Agent',
    channel: '工作区 WebUI 主会话',
    tools: ['comm.send', 'comm.inbox', 'board.read', 'patrol.status', 'ask.user'],
    patrolInterval: 20,
    patrolPrompt: '巡检本工作区运行中任务、waiting 询问与合同验收。',
  },
  implicit: {
    name: '隐式 Agent',
    channel: '内部队列（向显式 Agent 汇报）',
    tools: ['file.read', 'file.write', 'file.edit', 'bash.exec', 'code.search', 'web.search', 'turn.end', 'comm.send', 'comm.inbox'],
    patrolInterval: 5,
    patrolPrompt: '巡检卡死执行槽位与 10 次暂态重试队列。',
  },
  memory: {
    name: '记忆 Agent',
    channel: '独立记忆通道（等待用户裁决）',
    tools: ['comm.send', 'comm.inbox', 'board.read'],
    patrolInterval: 60,
    patrolPrompt: '巡检本工作区未审记忆去重与冲突发现。',
  },
};

function makeAgent(projId: string, role: ConsoleAgentRole, live: boolean): AgentInstanceState {
  const m = ROLE_META[role];
  return {
    key: `${projId}:${role}`,
    role,
    name: m.name,
    live,
    reportChannel: m.channel,
    allowedTools: [...m.tools],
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
    if (existsSync(this.registryPath)) {
      try {
        return JSON.parse(readFileSync(this.registryPath, 'utf8')) as WorkspaceRegistry;
      } catch {
        // Re-initialize on corrupt registry file.
      }
    }
    const wsName = basename(defaultCwd) || 'default';
    const initial: WorkspaceRegistry = {
      globalProjects: [
        {
          id: 'gp-mvp',
          name: '全局 MVP 总控',
          cwd: join(this.dataRoot, 'global'),
          bugs: ['暂无阻塞 Bug'],
          tickets: ['T-001 全局工作区协调与验收'],
          todos: ['跟踪各工作区主线推进'],
          agents: [makeAgent('gp-mvp', 'ceo', true)],
        },
      ],
      workspaces: [
        {
          id: 'ws-default',
          name: wsName,
          cwd: defaultCwd,
          projects: [
            {
              id: 'proj-default',
              name: `${wsName} 主项目`,
              cwd: defaultCwd,
              bugs: ['暂无未解决 Bug'],
              tickets: ['TK-001 核心主线交付'],
              todos: ['完成真实入口端到端验证'],
              agents: [
                makeAgent('proj-default', 'explicit', true),
                makeAgent('proj-default', 'implicit', false),
                makeAgent('proj-default', 'memory', false),
              ],
            },
          ],
        },
      ],
    };
    this.save(initial);
    return initial;
  }

  private save(next: WorkspaceRegistry = this.registry): void {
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
          bugs: ['暂无'],
          tickets: ['初始化工单'],
          todos: ['拆解首轮目标'],
          agents: [
            makeAgent(projId, 'explicit', false),
            makeAgent(projId, 'implicit', false),
            makeAgent(projId, 'memory', false),
          ],
        },
      ],
    };
    this.registry.workspaces.push(ws);
    this.save();
    return ws;
  }

  createProject(scopeOrWsId: string, name: string): ProjectNode {
    const projId = `proj-${randomUUID().slice(0, 8)}`;
    if (scopeOrWsId === 'global') {
      const proj: ProjectNode = {
        id: projId,
        name: name.trim() || `全局项目 ${this.registry.globalProjects.length + 1}`,
        cwd: join(this.dataRoot, 'global', projId),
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
      bugs: ['暂无'],
      tickets: ['待建档'],
      todos: ['待拆解'],
      agents: [
        makeAgent(projId, 'explicit', false),
        makeAgent(projId, 'implicit', false),
        makeAgent(projId, 'memory', false),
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

  findAgent(agentKey: string): { project: ProjectNode; agent: AgentInstanceState } | undefined {
    const all = [...this.registry.globalProjects, ...this.registry.workspaces.flatMap((w) => w.projects)];
    for (const project of all) {
      const agent = project.agents.find((a) => a.key === agentKey);
      if (agent) return { project, agent };
    }
    return undefined;
  }

  setAgentRuntime(agentKey: string, action: 'activate' | 'sleep'): AgentInstanceState {
    const found = this.findAgent(agentKey);
    if (!found) throw new Error(`unknown agent: ${agentKey}`);
    found.agent.live = action === 'activate';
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

  getProjectOverview(projId: string, tasks: readonly { status: string }[]): {
    readonly project: ProjectNode;
    readonly worktrees: readonly string[];
    readonly stats: { readonly total: number; readonly succeeded: number; readonly failed: number; readonly activeAgents: number };
  } {
    const project = this.findProject(projId);
    if (!project) throw new Error(`unknown project: ${projId}`);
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
      stats: {
        total: tasks.length,
        succeeded: tasks.filter((t) => t.status === 'succeeded').length,
        failed: tasks.filter((t) => t.status === 'failed' || t.status === 'blocked').length,
        activeAgents: project.agents.filter((a) => a.live).length,
      },
    };
  }

  inboxPath(agentKey: string): string {
    return join(this.dataRoot, 'agents', agentKey.replace(/[^a-zA-Z0-9_-]/g, '_'), 'inbox.jsonl');
  }

  readInbox(agentKey: string, limit = 50): unknown[] {
    return this.store.tail(this.inboxPath(agentKey), limit);
  }
}
