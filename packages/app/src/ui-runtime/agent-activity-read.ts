import {
  validateTaskAgentActivitySelectionQuery,
  type AgentRoleId,
  type TaskAgentActivitySelectionFailure,
  type TaskAgentActivitySelectionQuery,
  type TaskId,
} from '../../../contracts/src/index.js';
import { resolveTaskFlowGuidanceFromBinding } from '../../../core/src/task-flow-definition.js';
import type { JsonlOrganJournal } from '../../../adapters/jsonl/src/index.js';
import { decodeTaskIdentityRecords } from '../../../adapters/jsonl/src/task-identities.js';
import type { RuntimeAgentActivityProjection, RuntimeReadResult } from '../../../ui/contracts/runtime.js';
import { projectRuntimeAgentActivity } from '../../../ui/projection/agent-activity.js';
import { projectTaskActualExecutionGraph } from '../../../ui/projection/actual-execution-graph.js';
import type { AgentRuntimePoolManager } from '../../../runtime/src/orchestration/runtime-pool.js';
import {
  selectTaskActualExecutionGraph,
  selectTaskAgentActivity,
  type AgentActivityCurrentAuthority,
  type AgentActivityCurrentLocation,
} from '../../../runtime/src/observation/agent-activity.js';
import type { RuntimeTaskSnapshot } from '../../../runtime/src/ui-runtime/coordinator.js';
import type { DurableJournalReadResult } from './journal.js';

const OWNER_ID = 'humanagent.app.ui-runtime.agent-activity';

export interface AgentActivitySelectionQueryParams {
  getAll(key: string): readonly string[];
  keys(): Iterable<string>;
}

export type DecodedTaskAgentActivitySelectionQuery =
  | { readonly ok: true; readonly value: TaskAgentActivitySelectionQuery }
  | { readonly ok: false; readonly failure: TaskAgentActivitySelectionFailure };

export interface AssembleTaskAgentActivityRemainingSourcesOptions {
  readonly taskId: TaskId;
  readonly taskJournal: DurableJournalReadResult;
  readonly controlJournal: Pick<JsonlOrganJournal, 'replay'>;
  readonly i2Journal: unknown;
  readonly live?: {
    readonly snapshot?: RuntimeTaskSnapshot;
    readonly inspectPool?: () => ReturnType<AgentRuntimePoolManager['inspect']> | undefined;
    readonly currentLocations?: readonly AgentActivityCurrentLocation[];
  };
}

export function decodeTaskAgentActivitySelectionQuery(
  params: AgentActivitySelectionQueryParams,
  taskId: TaskId,
): DecodedTaskAgentActivitySelectionQuery {
  const raw = (key: string) => params.getAll(key)[0];
  const epochRaw = raw('agentExecutionEpoch');
  const attemptRaw = raw('agentAttempt');
  try {
    return {
      ok: true,
      value: validateTaskAgentActivitySelectionQuery({
        taskId,
        ...(raw('agentAssignmentId') ? { assignmentId: raw('agentAssignmentId') } : {}),
        ...(raw('agentBusinessTurnId') ? { businessTurnId: raw('agentBusinessTurnId') } : {}),
        ...(epochRaw !== undefined && /^(0|[1-9]\d*)$/.test(epochRaw) ? { executionEpoch: Number(epochRaw) } : {}),
        ...(attemptRaw !== undefined && /^(0|[1-9]\d*)$/.test(attemptRaw) ? { attempt: Number(attemptRaw) } : {}),
      }, taskId),
    };
  } catch (error) {
    return {
      ok: false,
      failure: {
        code: 'agent-activity.invalid-selection',
        ownerId: OWNER_ID,
        message: error instanceof Error ? error.message : String(error),
        nextAction: '重新选择完整的运行实例，或返回任务实例列表。',
      },
    };
  }
}

export async function readTaskAgentActivity(
  options: AssembleTaskAgentActivityRemainingSourcesOptions & {
    readonly query: TaskAgentActivitySelectionQuery;
    readonly currentAuthority?: AgentActivityCurrentAuthority;
  },
): Promise<RuntimeReadResult<RuntimeAgentActivityProjection & { readonly selectedRole?: AgentRoleId }>> {
  if (options.taskJournal.failure !== undefined) {
    return { ok: false, failure: { code: 'agent-activity.task-journal-unavailable', ownerId: OWNER_ID, message: options.taskJournal.failure.message, nextAction: options.taskJournal.failure.nextAction } };
  }
  const controlRecords = await options.controlJournal.replay().catch(() => []);
  const prepared = options.taskJournal.records.find((r) => r.kind === 'operation.prepared' && r.allocation.taskId.value === options.taskId.value);
  const organId = (prepared && prepared.kind === 'operation.prepared' ? prepared.allocation.scope.organId : undefined)
    ?? controlRecords.find((r) => r.scope.taskId?.value === options.taskId.value)?.scope.organId;
  if (!organId) {
    return { ok: false, failure: { code: 'agent-activity.organ-scope-missing', ownerId: OWNER_ID, message: `no durable scope names organ for task ${options.taskId.value}`, nextAction: 'read the task execution allocation before assembling activity' } };
  }
  const projected = projectRuntimeAgentActivity(selectTaskAgentActivity({
    taskId: options.taskId,
    query: options.query,
    ...(options.currentAuthority === undefined ? {} : { currentAuthority: options.currentAuthority }),
    nativeAllocations: [],
    activeTurns: [],
    childInvocations: [],
    runtimePoolLeases: [],
    milestoneReviews: [],
    unavailableSources: [],
  }));
  if (!projected.ok) return projected;
  const identity = decodeTaskIdentityRecords(controlRecords)
    .find((candidate) => candidate.scope.organId.value === organId.value && candidate.scope.taskId.value === options.taskId.value);
  const guidance = resolveTaskFlowGuidanceFromBinding(identity?.taskFlow);
  const actualExecutionGraph = projectTaskActualExecutionGraph(selectTaskActualExecutionGraph({
    taskScope: { organId, taskId: options.taskId },
    ...(guidance === undefined ? {} : { guidance }),
    nativeAllocations: [],
    activeTurns: [],
    rawChildInvocations: [],
    childDeliveries: [],
    businessClosures: [],
    milestoneReviews: [],
    plannerCalls: [],
    ...(options.currentAuthority === undefined ? {} : { currentAuthority: options.currentAuthority }),
    unavailableSources: [],
  }));
  return { ok: true, value: { ...projected.value, actualExecutionGraph } };
}
