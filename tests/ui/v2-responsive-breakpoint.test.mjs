import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { checkStyles } from '../../scripts/generate-ui-semantic-css.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const CSS_BASE = fs.readFileSync(path.join(ROOT, 'crates/ha-ui/tokens/ui-v2.styles.base.css'), 'utf8');
const SHIPPED_CSS = fs.readFileSync(path.join(ROOT, 'docs/ui/v2/styles.css'), 'utf8');
const DRAWER_OP = fs.readFileSync(path.join(ROOT, 'crates/ha-ui/src/ops/drawer_sheet_op.rs'), 'utf8');

test('WASM shell and CSS share one mobile/desktop breakpoint so foldables never reserve a hidden sidebar column', () => {
  const m = DRAWER_OP.match(/DESKTOP_DOCK_BREAKPOINT_PX:\s*u32\s*=\s*(\d+)/);
  assert.ok(m, 'drawer_sheet_op must declare DESKTOP_DOCK_BREAKPOINT_PX');
  const desktopMin = Number(m[1]);
  const mobileMax = desktopMin - 1;
  assert.equal(desktopMin, 720);
  assert.match(CSS_BASE, new RegExp(`@media \\(max-width:${mobileMax}px\\)\\{[^\\n]*\\.sidebar\\{position:fixed`));
  assert.match(CSS_BASE, new RegExp(`@media \\(min-width:${desktopMin}px\\) and \\(max-width:1024px\\)\\{\\.sidebar\\{`));
  assert.doesNotMatch(CSS_BASE, /max-width:759px|max-width:720px|min-width:760px\) and \(max-width:1024px\)/);
  assert.doesNotMatch(SHIPPED_CSS, /max-width:759px|max-width:720px|min-width:760px\) and \(max-width:1024px\)/);
  assert.ok(checkStyles(), 'shipped styles.css must be regenerated from the token and base CSS sources');
});
