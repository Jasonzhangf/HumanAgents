/**
 * Shared panel lifecycle controller: one owner for interval loop creation/teardown and
 * stale-async guards used by inspector panels.
 */

export function createIntervalLoopController() {
  let timer = null;
  return {
    start(fn, ms) {
      this.stop();
      timer = setInterval(fn, ms);
      return timer;
    },
    stop() {
      if (timer !== null) {
        clearInterval(timer);
        timer = null;
      }
    },
    isRunning() {
      return timer !== null;
    },
  };
}

export function createPanelCurrentGuard(activePanel, expectedPanel) {
  return () => activePanel() === expectedPanel;
}
