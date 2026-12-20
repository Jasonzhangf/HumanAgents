/**
 * Shared protocol v1 bridge entry.
 *
 * Canonical implementation lives in `docs/ui/api/bridge.js` (shipped inside the UI bundle);
 * this module re-exports it so Node contract tests and native packaging share one module identity
 * and cannot drift into a second handwritten bridge implementation.
 */
export * from '../../docs/ui/api/bridge.js';
