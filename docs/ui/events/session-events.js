/**
 * Events layer: sole owner of session action handler composition and runtime controls.
 * Exports registerSessionEvents and composes composer, task, and debug sub-handlers.
 */

import { createComposerEvents, registerTurboControl, registerRerunControl } from './session/composer-events.js';
import { createTaskActionEvents, registerPanelControls, registerRuntimeControls } from './session/task-action-events.js';
import { createDebugPaneEvents, registerDebugControls } from './session/debug-pane-events.js';

export function registerSessionEvents(ctx) {
  // Keep the original control-listener installation order.
  // Panel controls precede the composer and debug controls.
  registerPanelControls(ctx);
  registerTurboControl(ctx);
  registerDebugControls(ctx);
  registerRerunControl();
  registerRuntimeControls(ctx);
  const composer = createComposerEvents(ctx);
  const debug = createDebugPaneEvents(ctx);
  const task = createTaskActionEvents(ctx, composer);

  return {
    sessionStart: (e, next) => debug.sessionStart(e, (event) => task.sessionStart(event, next)),
    checkpoints: task.checkpoints,
    artifacts: task.artifacts,
    sessionEnd: task.sessionEnd,
  };
}
