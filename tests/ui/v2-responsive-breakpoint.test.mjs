import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { checkStyles } from '../../scripts/generate-ui-semantic-css.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const CSS_BASE = fs.readFileSync(path.join(ROOT, 'crates/ha-ui/tokens/ui-v2.styles.base.css'), 'utf8');
const SHIPPED_CSS = fs.readFileSync(path.join(ROOT, 'docs/ui/v2/styles.css'), 'utf8');
const DRAWER_OP = fs.readFileSync(path.join(ROOT, 'crates/ha-ui/src/ops/drawer_sheet_op.rs'), 'utf8');

test('WASM shell and CSS share the V3 4-tier responsive breakpoints (compact/foldable/desktop/wide)', () => {
  const foldableM = DRAWER_OP.match(/FOLDABLE_SPLIT_BREAKPOINT_PX:\s*u32\s*=\s*(\d+)/);
  const desktopM = DRAWER_OP.match(/DESKTOP_DOCK_BREAKPOINT_PX:\s*u32\s*=\s*(\d+)/);
  const wideM = DRAWER_OP.match(/DESKTOP_THREE_COL_BREAKPOINT_PX:\s*u32\s*=\s*(\d+)/);
  assert.ok(foldableM, 'drawer_sheet_op must declare FOLDABLE_SPLIT_BREAKPOINT_PX');
  assert.ok(desktopM, 'drawer_sheet_op must declare DESKTOP_DOCK_BREAKPOINT_PX');
  assert.ok(wideM, 'drawer_sheet_op must declare DESKTOP_THREE_COL_BREAKPOINT_PX');
  assert.equal(Number(foldableM[1]), 600);
  assert.equal(Number(desktopM[1]), 1024);
  assert.equal(Number(wideM[1]), 1440);
  for (const tier of ['compact', 'foldable', 'desktop', 'wide']) {
    assert.match(CSS_BASE, new RegExp(`data-shell-tier="${tier}"`));
    assert.match(SHIPPED_CSS, new RegExp(`data-shell-tier="${tier}"`));
  }
  assert.ok(checkStyles(), 'shipped styles.css must be regenerated from the token and base CSS sources');
});
