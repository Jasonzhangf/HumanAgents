import { randomUUID } from 'node:crypto';
import type { JsonlStore } from '../jsonl-store.js';
import type { CheckpointData } from '../types.js';

export function commitCheckpoint(
  store: JsonlStore,
  taskId: string,
  input: Omit<CheckpointData, 'checkpointId'>,
): CheckpointData {
  const checkpoint: CheckpointData = {
    checkpointId: `ckpt-${randomUUID()}`,
    ...input,
  };
  store.append(store.journalPath(taskId), 'checkpoint', checkpoint as unknown as Record<string, unknown>);
  return checkpoint;
}
