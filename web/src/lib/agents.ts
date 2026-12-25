import type { AgentNode, ProjectNode, WorkspaceNode, WorkspaceRegistry } from '../api/types';

export interface AgentRef {
  agent: AgentNode;
  project: ProjectNode;
  workspace: WorkspaceNode;
}

export function normalizeWorkspaces(raw: WorkspaceRegistry | null | undefined): WorkspaceRegistry {
  const workspaces = Array.isArray(raw?.workspaces)
    ? raw.workspaces.map((ws) => ({
        id: ws.id ?? ws.name ?? 'workspace',
        name: ws.name || ws.id || '工作区',
        cwd: ws.cwd,
        machineName: ws.machineName ?? null,
        projects: (ws.projects ?? []).map((project) => ({
          id: project.id,
          name: project.name || project.id,
          cwd: project.cwd,
          liveTaskCount: project.liveTaskCount,
          agents: (project.agents ?? []).map((agent) => ({ ...agent })),
        })),
      }))
    : [];
  const globalProjects = Array.isArray(raw?.globalProjects)
    ? raw.globalProjects.map((project) => ({
        id: project.id,
        name: project.name || project.id,
        cwd: project.cwd,
        liveTaskCount: project.liveTaskCount,
        agents: (project.agents ?? []).map((agent) => ({ ...agent })),
      }))
    : [];
  return { workspaces, globalProjects };
}

export function allAgentRefs(registry: WorkspaceRegistry): AgentRef[] {
  const refs: AgentRef[] = [];
  const pushProject = (project: ProjectNode, workspace: WorkspaceNode) => {
    for (const agent of project.agents ?? []) refs.push({ agent, project, workspace });
  };
  for (const project of registry.globalProjects) {
    pushProject(project, {
      id: 'global',
      name: project.name ?? '全局',
      projects: registry.globalProjects,
    });
  }
  for (const ws of registry.workspaces) {
    for (const project of ws.projects ?? []) pushProject(project, ws);
  }
  return refs;
}

export function findAgentRef(registry: WorkspaceRegistry, agentKey: string): AgentRef | null {
  return allAgentRefs(registry).find((ref) => ref.agent.key === agentKey) ?? null;
}

export function projectDisplayName(registry: WorkspaceRegistry, projectId: string | null | undefined): string {
  if (!projectId) return '全局';
  if (projectId === 'global') return registry.globalProjects[0]?.name ?? '全局总控';
  for (const ws of registry.workspaces) {
    const project = (ws.projects ?? []).find((p) => p.id === projectId);
    if (project) return ws.name || project.name || projectId;
  }
  const global = registry.globalProjects.find((p) => p.id === projectId);
  if (global) return global.name || projectId;
  return projectId;
}
