/**
 * Events layer: sole owner of session debug controls and tool detail interactions.
 * Exports registerDebugControls and createDebugPaneEvents for session event composition.
 */

import { state, findCurrentSelection, enforceExclusiveSpacePanel } from '../../state/store.js';

let _debugPanePromise = null;
async function renderDebugPane(...args) {
  if (!_debugPanePromise) _debugPanePromise = import('../../views/debug-pane.js');
  const mod = await _debugPanePromise;
  return mod.renderDebugPane(...args);
}

export function registerDebugControls(ctx) {
  const { els: { debugToggleBtn }, renderView } = ctx;
  debugToggleBtn?.addEventListener('click', () => {
    const nextDebug = !state.debug;
    if (nextDebug) {
      enforceExclusiveSpacePanel('debugPane');
      state.debugCollapsed = false;
    }
    state.debug = nextDebug;
    debugToggleBtn.textContent = state.debug ? 'Debug：开' : '打开 Debug';
    renderView();
  });

}

export function createDebugPaneEvents(ctx) {
  const { els: { debugToggleBtn, debugPaneEl }, renderView, renderChat } = ctx;
  async function sessionStart(e, next) {
    if (e.target.closest('button[data-debug-collapse]')) {
      state.debugCollapsed = !state.debugCollapsed;
      debugPaneEl?.classList.toggle('collapsed', state.debugCollapsed);
      const sel = findCurrentSelection();
      if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      return;
    }
    if (e.target.closest('button[data-debug-close]')) {
      state.debug = false;
      state.debugCollapsed = false;
      if (debugToggleBtn) debugToggleBtn.textContent = '打开 Debug';
      renderView();
      return;
    }
    const debugScopeBtn = e.target.closest('button[data-debug-scope]');
    if (debugScopeBtn) {
      state.debugScopeOverride = debugScopeBtn.getAttribute('data-debug-scope');
      state.debugAgentKey = null;
      state.debugSessionFilter = 'all';
      state.debugReqIndex = null;
      const sel = findCurrentSelection();
      if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      return;
    }
    const debugModeBtn = e.target.closest('button[data-debug-mode]');
    if (debugModeBtn) {
      e.preventDefault();
      e.stopPropagation();
      const mode = debugModeBtn.getAttribute('data-debug-mode');
      state.debugPaneMode = (mode === 'context' || mode === 'audit') ? mode : 'callchain';
      state.debugPaneModeForAgentKey = state.agentKey || '';
      const sel = findCurrentSelection();
      void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      return;
    }
    const debugPickReqBtn = e.target.closest('button[data-debug-pick-req]');
    if (debugPickReqBtn) {
      const idx = Number(debugPickReqBtn.getAttribute('data-debug-pick-req'));
      const isNewest = debugPickReqBtn.getAttribute('data-debug-is-newest') === '1';
      if (!Number.isNaN(idx) && idx >= 0) {
        state.debugPaneMode = 'context';
        state.debugFollowLatest = isNewest;
        state.debugReqIndex = isNewest ? null : idx;
        const sel = findCurrentSelection();
        void renderDebugPane(debugPaneEl, sel.agent, null);
      }
      return;
    }
    const debugPickTaskBtn = e.target.closest('button[data-debug-pick-task]');
    if (debugPickTaskBtn) {
      e.preventDefault();
      e.stopPropagation();
      const tid = debugPickTaskBtn.getAttribute('data-debug-pick-task');
      const akey = debugPickTaskBtn.getAttribute('data-debug-pick-agent');
      if (tid && akey) {
        state.debugSelectedAgentKey = akey;
        state.debugSelectedTaskId = tid;
        state.debugAgentKey = akey;
        state.debugFollowLatest = true;
        state.debugReqIndex = null;
        state.debugLocked = true;
        const sel = findCurrentSelection();
        void renderDebugPane(debugPaneEl, sel.agent, null);
      }
      return;
    }
    const debugPickAgentBtn = e.target.closest('button[data-debug-pick-agent]');
    if (debugPickAgentBtn) {
      e.preventDefault();
      e.stopPropagation();
      const akey = debugPickAgentBtn.getAttribute('data-debug-pick-agent');
      if (akey) {
        state.debugSelectedAgentKey = akey;
        state.debugSelectedTaskId = null;
        state.debugAgentKey = akey;
        state.debugFollowLatest = true;
        state.debugSessionFilter = 'all';
        state.debugLocked = true;
        state.debugReqIndex = null;
        const sel = findCurrentSelection();
        void renderDebugPane(debugPaneEl, sel.agent, null);
      }
      return;
    }
    if (e.target.closest('button[data-debug-clear-selection]')) {
      state.debugSelectedAgentKey = null;
      state.debugSelectedTaskId = null;
      state.debugAgentKey = null;
      state.debugReqIndex = null;
      const sel = findCurrentSelection();
      void renderDebugPane(debugPaneEl, sel.agent, null);
      return;
    }
    const debugNavBtn = e.target.closest('button[data-debug-nav]');
    if (debugNavBtn) {
      const dir = debugNavBtn.getAttribute('data-debug-nav');
      const total = Number(debugPaneEl?.dataset.reqTotal || '0');
      if (total > 0) {
        const curRaw = Number(debugPaneEl?.dataset.reqIdx ?? '-1');
        const cur = curRaw >= 0 ? curRaw : (state.debugReqIndex === null ? total - 1 : Math.min(state.debugReqIndex, total - 1));
        state.debugLocked = true;
        state.debugReqIndex = dir === 'prev' ? Math.max(0, cur - 1) : Math.min(total - 1, cur + 1);
        const sel = findCurrentSelection();
        if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      }
      return;
    }
    const debugTurnBtn = e.target.closest('button[data-debug-turn-idx]');
    if (debugTurnBtn) {
      const idx = Number(debugTurnBtn.getAttribute('data-debug-turn-idx'));
      if (!Number.isNaN(idx) && idx >= 0) {
        state.debugLocked = true;
        state.debugReqIndex = idx;
        const sel = findCurrentSelection();
        if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      }
      return;
    }
    if (e.target.closest('button[data-debug-follow-latest]')) {
      state.debugLocked = false;
      state.debugAgentKey = null;
      state.debugScopeOverride = null;
      state.debugSessionFilter = 'all';
      state.selectedUserSeq = null;
      state.selectedRequestId = null;
      state.selectedTaskId = null;
      state.debugReqIndex = null;
      const sel = findCurrentSelection();
      renderChat(sel.agent);
      if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, null);
      return;
    }
    if (e.target.closest('button[data-debug-diff-toggle]')) {
      state.debugShowDiff = !state.debugShowDiff;
      const sel = findCurrentSelection();
      if (sel.agent) void renderDebugPane(debugPaneEl, sel.agent, state.selectedTaskId);
      return;
    }
    return next?.(e);
  }
  return { sessionStart };
}
