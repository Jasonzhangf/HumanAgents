/**
 * Views layer: sole owner of the session view public re-export surface.
 * Exports composer, navigation, message list, and task pill view entry points.
 */

export {
  refreshComposerQuotaPill,
  syncProviderSelector,
  mergePoolModelsIntoProviders,
  getModelsForProvider,
  resolveProjectProviderOverride,
  rebuildComposerModelOptions,
  setComposerOverrideSaveInFlight,
  setComposerOverrideSavePromise,
  waitForComposerOverrideSave,
  setLastComposerOverrideSaveFailed,
  didLastComposerOverrideSaveFail,
  renderComposerQueueBar,
  renderComposerContextIndicator,
  captureWaitingInputFocus,
  restoreWaitingInputFocus,
} from './session/composer-bar.js';
export {
  currentNavLabel,
  restoreNavSnapshot,
  renderNavBreadcrumbBar,
  renderSessionFilterStrip,
  renderTaskPills,
  isMobileSplitViewport,
  syncProjectCenterTabBar,
  syncSplitShellVisibility,
} from './session/task-header.js';
export {
  renderChat,
  renderMessageHtml,
  refreshFocusedTaskJournalStream,
} from './session/message-list.js';
