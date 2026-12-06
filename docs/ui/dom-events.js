/**
 * Events layer: sole owner of the delegated DOM event registration entry point.
 * Exports registerDomEvents; composes session, sidebar, settings, and permission handlers.
 */

import { registerSessionEvents } from './events/session-events.js';
import { registerSidebarEvents } from './events/sidebar-events.js';
import { registerSettingsEvents } from './events/settings-events.js';
import { registerPermissionsEvents } from './events/permissions-events.js';

export function registerDomEvents(ctx) {
  const sidebar = registerSidebarEvents(ctx);
  const session = registerSessionEvents(ctx);
  const settings = registerSettingsEvents(ctx);
  const permissions = registerPermissionsEvents(ctx);

  // Preserve the original delegated click branch order and early returns.
  // Unmatched branches call the next handler synchronously, before any await.
  const handlers = [
    session.sessionStart,
    settings.memory,
    permissions.inbox,
    sidebar.navigation,
    settings.settings,
    permissions.permissions,
    settings.account,
    permissions.safety,
    sidebar.project,
    session.checkpoints,
    sidebar.back,
    permissions.approval,
    session.artifacts,
    sidebar.agents,
    session.sessionEnd,
  ];
  const onClick = handlers.reduceRight(
    (next, handler) => (e) => handler(e, next),
    undefined,
  );
  document.addEventListener('click', async (e) => {
    return onClick(e);
  });
}
