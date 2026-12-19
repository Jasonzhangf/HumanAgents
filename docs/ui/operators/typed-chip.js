/**
 * Minimal zero-cost typed-chip combinator used by UI operator modules.
 * Runtime behavior is the existing pure handler object; the declared step list
 * is consumed by `chip-netlist` to build the frontline circuit topology.
 */
export const chip = (id, inPort, outPort, effect, stepFn) =>
  Object.freeze({ id, inPort, outPort, effect, stepFn });

export const bindTypedChips = (id, entryPort, exitPort, steps, base = {}) =>
  Object.freeze({
    ...base,
    id: base.id || id,
    entryPort,
    exitPort,
    effect: base.effect || 'Pure',
    steps: Object.freeze(steps),
  });
