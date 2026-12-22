import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';

import {
  MESSAGE_ACTION_ICON_TABLE,
  MESSAGE_INTERACTION_STATE_TABLE,
  MESSAGE_INTERACTION_TRANSITION_TABLE,
  applyMessageInteractionTransition,
  renderInlineEditCardHtml,
  renderMessageActionBarHtml,
  resolveMessageInteractionState,
} from '../../docs/ui/operators/message-interaction-table.js';
import { PROVIDER_ROLE_SLOT_TABLE } from '../../docs/ui/operators/provider-kind-table.js';
import { ROLE_SUFFIX_LABELS } from '../../docs/ui/operators/task-tree.js';

const ROOT = path.resolve(import.meta.dirname, '../..');
const esc = (s) => String(s ?? '')
  .replace(/&/g, '&amp;')
  .replace(/</g, '&lt;')
  .replace(/>/g, '&gt;')
  .replace(/"/g, '&quot;');

test('V1 message interaction state and transition tables are MECE disjoint partitions', () => {
  const matchBool = (ruleVal, actual) => ruleVal === null || ruleVal === undefined || ruleVal === actual;

  // 2^5 = 32 states for MESSAGE_INTERACTION_STATE_TABLE
  for (const isEditing of [false, true]) {
    for (const isSelected of [false, true]) {
      for (const isUserMessage of [false, true]) {
        for (const canAct of [false, true]) {
          for (const moreMenuOpen of [false, true]) {
            const hits = MESSAGE_INTERACTION_STATE_TABLE.filter((r) => (
              matchBool(r.isEditing, isEditing)
              && matchBool(r.isSelected, isSelected)
              && matchBool(r.isUserMessage, isUserMessage)
              && matchBool(r.canAct, canAct)
              && matchBool(r.moreMenuOpen, moreMenuOpen)
            ));
            assert.equal(
              hits.length,
              1,
              `MESSAGE_INTERACTION_STATE_TABLE matched ${hits.length} for edit=${isEditing} sel=${isSelected} user=${isUserMessage} act=${canAct} more=${moreMenuOpen}`,
            );
          }
        }
      }
    }
  }

  // 3 * 6 * 2 = 36 states for MESSAGE_INTERACTION_TRANSITION_TABLE
  for (const currentState of ['idle', 'selected', 'editing']) {
    for (const event of ['select_toggle', 'enter_edit', 'cancel_edit', 'submit_edit', 'toggle_more', 'clear']) {
      for (const sameSeq of [false, true]) {
        const hits = MESSAGE_INTERACTION_TRANSITION_TABLE.filter((r) => (
          matchBool(r.currentState, currentState)
          && r.event === event
          && matchBool(r.sameSeq, sameSeq)
        ));
        assert.equal(
          hits.length,
          1,
          `MESSAGE_INTERACTION_TRANSITION_TABLE matched ${hits.length} for st=${currentState} ev=${event} same=${sameSeq}`,
        );
      }
    }
  }

  for (const key of ['copy', 'check', 'fork', 'edit', 'more', 'rerun', 'remove']) {
    assert.ok(MESSAGE_ACTION_ICON_TABLE[key]?.svg, `missing icon ${key}`);
  }
});

test('V1 message action bar and inline edit card render Idle / Selected / Edit accurately', () => {
  const idleUi = resolveMessageInteractionState({
    isEditing: false,
    isSelected: false,
    isUserMessage: true,
    canAct: true,
    moreMenuOpen: false,
  });
  assert.equal(idleUi.state, 'idle');
  assert.equal(idleUi.showActionBar, false);
  assert.equal(idleUi.showEditCard, false);

  const selUi = resolveMessageInteractionState({
    isEditing: false,
    isSelected: true,
    isUserMessage: true,
    canAct: true,
    moreMenuOpen: true,
  });
  assert.equal(selUi.state, 'selected');
  assert.equal(selUi.showActionBar, true);
  assert.equal(selUi.showMoreMenu, true);

  const now = new Date();
  const pad = (n) => String(n).padStart(2, '0');
  const todayIso = new Date(now.getFullYear(), now.getMonth(), now.getDate(), 3, 22, 0).toISOString();
  const barHtml = renderMessageActionBarHtml({
    seq: 12,
    role: 'user',
    formattedTime: '03:22',
    rawTs: todayIso,
    canAct: true,
    canEdit: true,
    isVisible: selUi.showActionBar,
    showMoreMenu: selUi.showMoreMenu,
    esc,
  });
  assert.match(barHtml, /msg-action-bar is-user is-visible/);
  assert.match(barHtml, new RegExp(`今天 ${pad(3)}:${pad(22)}`));
  assert.match(barHtml, /data-tooltip="复制"/);
  assert.match(barHtml, /data-tooltip="分叉"/);
  assert.match(barHtml, /data-tooltip="修改"/);
  assert.match(barHtml, /data-tooltip="更多"/);
  assert.match(barHtml, /data-rerun-seq="12"/);
  assert.match(barHtml, /data-remove-seq="12"/);

  const editCard = renderInlineEditCardHtml({
    seq: 12,
    draftText: '不要并发，按标准方式推进',
    esc,
  });
  assert.match(editCard, /msg-inline-edit-card/);
  assert.match(editCard, /msg-inline-edit-input/);
  assert.match(editCard, /不要并发，按标准方式推进/);
  assert.match(editCard, /data-edit-cancel-seq="12"/);
  assert.match(editCard, /data-edit-send-seq="12"/);

  const entered = applyMessageInteractionTransition(
    { selectedMsgSeq: null, editingMsgSeq: null, moreMenuMsgSeq: null },
    { event: 'enter_edit', seq: 12 },
  );
  assert.equal(entered.editingMsgSeq, 12);
  const cancelled = applyMessageInteractionTransition(entered, { event: 'cancel_edit', seq: 12 });
  assert.equal(cancelled.editingMsgSeq, null);
});

test('V1 and V2 enforce ultra-narrow dark borderless scrollbars and zero blue tokens in V2', () => {
  const v2Css = fs.readFileSync(path.join(ROOT, 'docs/ui/v2/styles.css'), 'utf8');
  const v1Css = fs.readFileSync(path.join(ROOT, 'docs/ui/styles.css'), 'utf8');
  assert.match(v2Css, /color-scheme:\s*dark/, 'V2 CSS must set color-scheme: dark');
  assert.match(v2Css, /::-webkit-scrollbar\s*\{[^}]*width:\s*4px/, 'V2 CSS must define 4px ultra-narrow scrollbar');
  assert.match(v2Css, /scrollbar-width:\s*thin/, 'V2 CSS must set scrollbar-width: thin');
  assert.match(v1Css, /::-webkit-scrollbar\s*\{[^}]*width:\s*4px/, 'V1 CSS must define 4px ultra-narrow scrollbar');
  assert.match(v1Css, /scrollbar-width:\s*thin/, 'V1 CSS must set scrollbar-width: thin');
  assert.ok(!v2Css.includes('#3b82f6'), 'V2 CSS must contain zero blue hex tokens');
});

test('V1 operator tables rename implicit agent display label to 后台编排', () => {
  assert.equal(ROLE_SUFFIX_LABELS.implicit, '后台编排');
  const impSlot = PROVIDER_ROLE_SLOT_TABLE.find((r) => r.key === 'implicit');
  assert.equal(impSlot?.title, '后台编排');
});
