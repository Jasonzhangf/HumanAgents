import { randomUUID } from 'node:crypto';
import { join } from 'node:path';
import type { JsonlStore } from '../jsonl-store.js';
import type {
  MemoryCandidate,
  MemoryCandidateStatus,
  MemoryCategory,
  ProjectMemoryRecord,
} from '../types.js';

const VALID_CATEGORIES = new Set<MemoryCategory>([
  'architecture',
  'decision',
  'convention',
  'risk',
  'progress',
  'general',
]);

export const MEMORY_CATEGORY_LABELS: Readonly<Record<MemoryCategory, string>> = {
  architecture: '架构演进',
  decision: '关键决策',
  convention: '工程规范',
  risk: '风险与阻塞',
  progress: '阶段总结',
  general: '项目记忆',
};

export function normalizeMemoryCategory(raw?: string): MemoryCategory {
  if (raw && VALID_CATEGORIES.has(raw as MemoryCategory)) {
    return raw as MemoryCategory;
  }
  return 'general';
}

export function approvalLedgerPath(store: JsonlStore): string {
  return join(store.dataRoot, 'memory-approvals.jsonl');
}

export function commitProjectDefaultMemoryOp(
  store: JsonlStore,
  projectMemoryFile: string,
  input: {
    readonly projectId: string;
    readonly category?: string;
    readonly title: string;
    readonly content: string;
    readonly sourceTaskId?: string;
  },
): ProjectMemoryRecord {
  const category = normalizeMemoryCategory(input.category);
  const existing = store.replay<ProjectMemoryRecord>(projectMemoryFile);
  if (input.sourceTaskId) {
    const dup = existing.find(
      (e) =>
        e.kind === 'memory.project_committed' &&
        e.data.sourceTaskId === input.sourceTaskId &&
        e.data.title === input.title,
    );
    if (dup) return dup.data;
  }
  const record: ProjectMemoryRecord = {
    memoryId: `mem-${randomUUID().slice(0, 8)}`,
    projectId: input.projectId,
    category,
    title: input.title.trim() || '执行阶段默认总结',
    content: input.content.trim(),
    source: 'project_default',
    ...(input.sourceTaskId ? { sourceTaskId: input.sourceTaskId } : {}),
    createdAt: new Date().toISOString(),
  };
  store.append(projectMemoryFile, 'memory.project_committed', record as unknown as Record<string, unknown>);
  return record;
}

export function listProjectMemoriesOp(store: JsonlStore, projectMemoryFile: string, limit = 100): ProjectMemoryRecord[] {
  return store
    .tail<ProjectMemoryRecord>(projectMemoryFile, limit)
    .filter((e) => e.kind === 'memory.project_committed')
    .map((e) => e.data);
}

export function replayMemoryCandidates(store: JsonlStore): Map<string, MemoryCandidate> {
  const entries = store.replay<Record<string, unknown>>(approvalLedgerPath(store));
  const map = new Map<string, MemoryCandidate>();
  for (const entry of entries) {
    const d = entry.data;
    if (entry.kind === 'memory.candidate_proposed' && typeof d.candidateId === 'string') {
      map.set(d.candidateId, {
        candidateId: d.candidateId,
        projectId: String(d.projectId ?? 'gp-mvp'),
        projectName: String(d.projectName ?? d.projectId ?? '默认项目'),
        category: normalizeMemoryCategory(typeof d.category === 'string' ? d.category : undefined),
        title: String(d.title ?? '待审记忆'),
        content: String(d.content ?? ''),
        ...(typeof d.sourceTaskId === 'string' ? { sourceTaskId: d.sourceTaskId } : {}),
        createdBy: String(d.createdBy ?? 'memory'),
        status: 'pending',
        createdAt: typeof d.createdAt === 'string' ? d.createdAt : entry.ts,
        updatedAt: entry.ts,
      });
    } else if (
      (entry.kind === 'memory.candidate_approved' || entry.kind === 'memory.candidate_removed') &&
      typeof d.candidateId === 'string'
    ) {
      const prev = map.get(d.candidateId);
      if (prev) {
        map.set(d.candidateId, {
          ...prev,
          status: entry.kind === 'memory.candidate_approved' ? 'approved' : 'removed',
          updatedAt: entry.ts,
        });
      }
    }
  }
  return map;
}

export function proposeMemoryCandidateOp(
  store: JsonlStore,
  input: {
    readonly projectId: string;
    readonly projectName: string;
    readonly category?: string;
    readonly title: string;
    readonly content: string;
    readonly sourceTaskId?: string;
    readonly createdBy: string;
  },
): MemoryCandidate {
  const category = normalizeMemoryCategory(input.category);
  const title = input.title.trim() || '待用户审批记忆';
  const content = input.content.trim();
  const current = replayMemoryCandidates(store);
  for (const existing of current.values()) {
    if (
      existing.status === 'pending' &&
      existing.projectId === input.projectId &&
      existing.category === category &&
      existing.title === title
    ) {
      return existing;
    }
  }
  const now = new Date().toISOString();
  const candidate: MemoryCandidate = {
    candidateId: `mcand-${randomUUID().slice(0, 8)}`,
    projectId: input.projectId,
    projectName: input.projectName,
    category,
    title,
    content,
    ...(input.sourceTaskId ? { sourceTaskId: input.sourceTaskId } : {}),
    createdBy: input.createdBy,
    status: 'pending',
    createdAt: now,
    updatedAt: now,
  };
  store.append(approvalLedgerPath(store), 'memory.candidate_proposed', candidate as unknown as Record<string, unknown>);
  return candidate;
}

export function listMemoryCandidatesOp(
  store: JsonlStore,
  filter?: { readonly projectId?: string; readonly status?: MemoryCandidateStatus },
): MemoryCandidate[] {
  const all = [...replayMemoryCandidates(store).values()];
  return all
    .filter((c) => {
      if (filter?.projectId && c.projectId !== filter.projectId) return false;
      if (filter?.status && c.status !== filter.status) return false;
      return true;
    })
    .sort((a, b) => b.createdAt.localeCompare(a.createdAt));
}

export function approveMemoryCandidateOp(
  store: JsonlStore,
  resolveProjectMemoryFile: (projectId: string) => string,
  candidateId: string,
): { readonly candidate: MemoryCandidate; readonly record: ProjectMemoryRecord } {
  const all = replayMemoryCandidates(store);
  const existing = all.get(candidateId);
  if (!existing) throw new Error(`unknown memory candidate: ${candidateId}`);
  if (existing.status === 'removed') {
    throw new Error(`memory candidate ${candidateId} was already removed`);
  }
  store.append(approvalLedgerPath(store), 'memory.candidate_approved', {
    candidateId,
    approvedBy: 'user',
  });
  const record: ProjectMemoryRecord = {
    memoryId: `mem-${randomUUID().slice(0, 8)}`,
    projectId: existing.projectId,
    category: existing.category,
    title: existing.title,
    content: existing.content,
    source: 'user_approved',
    ...(existing.sourceTaskId ? { sourceTaskId: existing.sourceTaskId } : {}),
    candidateId: existing.candidateId,
    createdAt: new Date().toISOString(),
  };
  const memFile = resolveProjectMemoryFile(existing.projectId);
  store.append(memFile, 'memory.project_committed', record as unknown as Record<string, unknown>);
  const updated: MemoryCandidate = { ...existing, status: 'approved', updatedAt: record.createdAt };
  return { candidate: updated, record };
}

export function removeMemoryCandidateOp(store: JsonlStore, candidateId: string): MemoryCandidate {
  const all = replayMemoryCandidates(store);
  const existing = all.get(candidateId);
  if (!existing) throw new Error(`unknown memory candidate: ${candidateId}`);
  store.append(approvalLedgerPath(store), 'memory.candidate_removed', {
    candidateId,
    removedBy: 'user',
  });
  return { ...existing, status: 'removed', updatedAt: new Date().toISOString() };
}

export interface GroupedPendingMemoryView {
  readonly projectId: string;
  readonly projectName: string;
  readonly totalPending: number;
  readonly categories: readonly {
    readonly category: MemoryCategory;
    readonly categoryLabel: string;
    readonly items: readonly MemoryCandidate[];
  }[];
}

export function groupPendingMemoriesByProjectAndCategory(
  candidates: readonly MemoryCandidate[],
): GroupedPendingMemoryView[] {
  const pending = candidates.filter((c) => c.status === 'pending');
  const byProject = new Map<string, { projectName: string; byCat: Map<MemoryCategory, MemoryCandidate[]> }>();
  for (const item of pending) {
    let projBucket = byProject.get(item.projectId);
    if (!projBucket) {
      projBucket = { projectName: item.projectName, byCat: new Map() };
      byProject.set(item.projectId, projBucket);
    }
    const catList = projBucket.byCat.get(item.category) ?? [];
    catList.push(item);
    projBucket.byCat.set(item.category, catList);
  }
  const result: GroupedPendingMemoryView[] = [];
  for (const [projectId, bucket] of byProject.entries()) {
    const categories = [...bucket.byCat.entries()].map(([category, items]) => ({
      category,
      categoryLabel: MEMORY_CATEGORY_LABELS[category],
      items,
    }));
    const totalPending = categories.reduce((acc, c) => acc + c.items.length, 0);
    result.push({
      projectId,
      projectName: bucket.projectName,
      totalPending,
      categories,
    });
  }
  return result;
}
