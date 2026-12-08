/**
 * Views layer: Multi-Model Collaborative Design Mode (`Design` tab).
 * Supports >= 3 independently configured model agents taking turns authoring designs
 * and reviewing in parallel (pros, cons, alternative proposal, verdict) until unanimous approval.
 */

import { apiClient } from '../api/client.js';
import { state } from '../state/store.js';
import { esc, formatTimelineTime } from '../operators/task-tree.js';
import { renderMarkdown } from '../operators/checkpoint-view.js';

const EFFORT_OPTIONS = [
  { value: '', label: '默认思考' },
  { value: 'low', label: 'low' },
  { value: 'medium', label: 'medium' },
  { value: 'high', label: 'high' },
  { value: 'xhigh', label: 'xhigh' },
  { value: 'max', label: 'max' },
];

const STATUS_META = {
  running: { label: '讨论进行中', cls: 'is-running' },
  paused_for_human: { label: '等待人类介入', cls: 'is-paused' },
  approved: { label: '全票通过 · 已定稿', cls: 'is-approved' },
  stopped: { label: '已停止', cls: 'is-stopped' },
  failed: { label: '异常中止', cls: 'is-failed' },
};

let boundListener = null;

function extractEnabledProviders(providerCfg) {
  const pool = Array.isArray(providerCfg?.pool) ? providerCfg.pool : [];
  return pool.filter((p) => p && p.enabled !== false);
}

function getProviderModels(provider) {
  if (!provider) return [];
  const list = [];
  if (Array.isArray(provider.models)) {
    for (const m of provider.models) {
      const s = String(m || '').trim();
      if (s && !list.includes(s)) list.push(s);
    }
  }
  const primary = String(provider.model || '').trim();
  if (primary && !list.includes(primary)) list.unshift(primary);
  return list;
}

function buildDefaultParticipants(providers) {
  const presets = [];
  for (const p of providers) {
    const models = getProviderModels(p);
    for (const m of models) {
      presets.push({ providerId: p.id, model: m });
    }
  }
  const fallbackProvider = providers[0]?.id || 'rcc-responses';
  const fallbackModel = getProviderModels(providers[0])[0] || 'deepseek-v4.1-flash';
  const labels = ['架构师 A', '评审官 B', '方案官 C'];
  return labels.map((name, idx) => {
    const pick = presets[idx] || presets[idx % Math.max(1, presets.length)] || {
      providerId: fallbackProvider,
      model: fallbackModel,
    };
    return {
      id: `agent-${idx + 1}`,
      name,
      providerId: pick.providerId,
      model: pick.model,
      effort: '',
    };
  });
}

function renderStatusBadge(status) {
  const meta = STATUS_META[status] || { label: status || '未知', cls: '' };
  return `<span class="design-status-pill ${meta.cls}">${esc(meta.label)}</span>`;
}

function renderReviewCard(rev) {
  const isApprove = rev.verdict === 'approve' && !rev.error;
  const verdictCls = isApprove ? 'design-verdict-approve' : 'design-verdict-revise';
  const verdictLabel = rev.error
    ? '⚠ 评审出错'
    : (isApprove ? '✓ 审批通过' : '✗ 需修订');

  const hasStructured = Boolean(
    (rev.pros && rev.pros.trim())
    || (rev.cons && rev.cons.trim())
    || (rev.alternativeProposal && rev.alternativeProposal.trim()),
  );

  let bodyHtml = '';
  if (rev.error) {
    bodyHtml = `<div class="design-review-error">${esc(rev.error)}</div>`;
  } else if (hasStructured) {
    bodyHtml = `
      <div class="design-review-section">
        <div class="design-review-sec-title is-pros">正面意见</div>
        <div class="md-body">${renderMarkdown(rev.pros || '（未填写）')}</div>
      </div>
      <div class="design-review-section">
        <div class="design-review-sec-title is-cons">反面意见与风险</div>
        <div class="md-body">${renderMarkdown(rev.cons || '（无阻塞性风险）')}</div>
      </div>
      <div class="design-review-section">
        <div class="design-review-sec-title is-proposal">我的设计建议</div>
        <div class="md-body">${renderMarkdown(rev.alternativeProposal || '（无额外改动）')}</div>
      </div>
    `;
  } else {
    bodyHtml = `<div class="md-body">${renderMarkdown(rev.rawMarkdown || '（空评审）')}</div>`;
  }

  return `
    <div class="design-review-card ${verdictCls}">
      <div class="design-review-head">
        <div>
          <span class="design-member-name">${esc(rev.reviewerName)}</span>
          <span class="design-model-tag">${esc(rev.providerId)} / ${esc(rev.model)}</span>
        </div>
        <span class="design-verdict-pill ${verdictCls}">${verdictLabel}</span>
      </div>
      <div class="design-review-body">${bodyHtml}</div>
    </div>
  `;
}

function renderRoundCard(round, totalParticipants) {
  const roundStatusLabel = round.status === 'authoring'
    ? '正在生成设计方案…'
    : round.status === 'reviewing'
      ? `并行评审中（${Math.max(0, totalParticipants - 1)} 位成员）…`
      : round.status === 'failed'
        ? '本轮执行失败'
        : round.unanimousApproved
          ? '全票通过'
          : '未全票，主笔权移交下一位';

  const roundStatusCls = round.unanimousApproved
    ? 'is-approved'
    : round.status === 'failed'
      ? 'is-failed'
      : (round.status === 'authoring' || round.status === 'reviewing')
        ? 'is-running'
        : 'is-revise';

  const reviewsHtml = Array.isArray(round.reviews) && round.reviews.length > 0
    ? `<div class="design-reviews-grid">${round.reviews.map(renderReviewCard).join('')}</div>`
    : (round.status === 'reviewing'
      ? '<div class="design-loading-hint">其他成员正在并行阅读代码并撰写正反面评审意见…</div>'
      : '');

  return `
    <article class="design-round-card">
      <div class="design-round-head">
        <div class="design-round-title">
          <span class="design-round-num">第 ${round.round} 轮</span>
          <span class="design-author-badge">主笔：${esc(round.authorName)}</span>
          <span class="design-model-tag">${esc(round.authorProviderId)} / ${esc(round.authorModel)}</span>
        </div>
        <span class="design-status-pill ${roundStatusCls}">${esc(roundStatusLabel)}</span>
      </div>
      ${round.error ? `<div class="design-review-error">${esc(round.error)}</div>` : ''}
      ${round.draftMarkdown
        ? `<div class="design-draft-box">
             <div class="design-draft-label">设计方案 v${round.round}</div>
             <div class="md-body">${renderMarkdown(round.draftMarkdown)}</div>
           </div>`
        : (round.status === 'authoring'
          ? '<div class="design-loading-hint">主笔正在只读分析项目代码并起草本轮设计方案…</div>'
          : '')}
      ${reviewsHtml}
    </article>
  `;
}

function renderSessionDetail(session) {
  const membersHtml = (session.participants || []).map((p, idx) => `
    <span class="design-member-chip" title="${esc(`${p.providerId}/${p.model}${p.effort ? ` (${p.effort})` : ''}`)}">
      <span class="design-member-idx">${idx + 1}</span>
      <span>${esc(p.name)}</span>
      <span class="design-model-tag">${esc(p.model)}</span>
    </span>
  `).join('');

  const humanByRound = new Map();
  for (const hm of (session.humanMessages || [])) {
    const r = Number(hm.round || 1);
    if (!humanByRound.has(r)) humanByRound.set(r, []);
    humanByRound.get(r).push(hm);
  }

  const roundsHtml = (session.rounds || []).map((r) => {
    const hms = humanByRound.get(r.round) || [];
    const hmHtml = hms.map((m) => `
      <div class="design-human-bubble">
        <div class="design-human-meta">人类插话 · ${esc(formatTimelineTime(m.createdAt))}</div>
        <div class="md-body">${renderMarkdown(m.content)}</div>
      </div>
    `).join('');
    return renderRoundCard(r, (session.participants || []).length) + hmHtml;
  }).join('');

  // Render any human messages attached to future/unstarted round numbers
  const maxRoundRendered = (session.rounds || []).reduce((acc, r) => Math.max(acc, r.round), 0);
  const trailingHms = (session.humanMessages || [])
    .filter((m) => Number(m.round || 1) > maxRoundRendered)
    .map((m) => `
      <div class="design-human-bubble">
        <div class="design-human-meta">人类插话（将在下一轮生效）· ${esc(formatTimelineTime(m.createdAt))}</div>
        <div class="md-body">${renderMarkdown(m.content)}</div>
      </div>
    `).join('');

  const finalCardHtml = session.status === 'approved' && session.finalDesignMarkdown
    ? `
      <section class="design-final-card">
        <div class="design-final-head">
          <div>
            <div class="design-final-title">最终设计交付案</div>
            ${session.finalDesignPath ? `<div class="design-final-path">已保存：${esc(session.finalDesignPath)}</div>` : ''}
          </div>
          <div class="design-final-actions">
            ${session.deliveredTicketId
              ? `<span class="design-status-pill is-approved">已转 Ticket：${esc(session.deliveredTicketId)}</span>`
              : `<button type="button" class="send-btn" id="design-deliver-ticket-btn">一键转为开发 Ticket</button>`}
          </div>
        </div>
        <div class="md-body design-final-body">${renderMarkdown(session.finalDesignMarkdown)}</div>
      </section>
    `
    : '';

  const pauseBarHtml = (session.status === 'paused_for_human' || session.status === 'stopped' || session.status === 'failed')
    ? `
      <div class="design-pause-bar">
        <div class="design-pause-info">当前已暂停（已完成 ${(session.rounds || []).length} 轮）。可补充意见后继续讨论，或直接定稿交付当前最新方案。</div>
        <div class="design-pause-controls">
          <label class="design-inline-field">
            <span>续跑轮数</span>
            <input type="number" id="design-continue-rounds" min="1" max="50" value="3" />
          </label>
          <button type="button" class="send-btn" id="design-continue-btn">继续讨论</button>
          <button type="button" class="subtle-btn" id="design-finalize-btn">直接定稿交付</button>
        </div>
      </div>
    `
    : '';

  return `
    <div class="design-detail-wrap">
      <div class="design-detail-head">
        <div class="design-detail-title-row">
          <h3 class="design-detail-title">${esc(session.title)}</h3>
          ${renderStatusBadge(session.status)}
          <span class="design-round-counter">第 ${session.currentRound || 1} / ${session.roundBudget || 6} 轮</span>
        </div>
        <div class="design-detail-actions">
          ${session.status === 'running'
            ? '<button type="button" class="subtle-btn" id="design-stop-btn">停止讨论</button>'
            : ''}
          ${session.status !== 'approved' && (session.rounds || []).some((r) => r.draftMarkdown)
            ? '<button type="button" class="subtle-btn" id="design-finalize-top-btn">提前定稿</button>'
            : ''}
        </div>
      </div>
      <div class="design-members-bar">${membersHtml}</div>
      ${session.statusMessage ? `<div class="design-status-banner">${esc(session.statusMessage)}</div>` : ''}
      <details class="design-goal-box" open>
        <summary>原始设计目标</summary>
        <div class="md-body">${renderMarkdown(session.goal)}</div>
      </details>

      <div class="design-timeline">
        ${roundsHtml || '<div class="design-loading-hint">正在等待第 1 轮主笔输出…</div>'}
        ${trailingHms}
      </div>

      ${finalCardHtml}
      ${pauseBarHtml}

      ${session.status !== 'approved' ? `
        <form class="design-interject-form" id="design-interject-form">
          <textarea id="design-interject-input" rows="2" placeholder="随时插话指导：补充约束、否定方向或拍板细节（将在下一轮立即生效）…"></textarea>
          <button type="submit" class="send-btn">发送指导</button>
        </form>
      ` : ''}
    </div>
  `;
}

function renderCreatorForm(providers, draftParticipants) {
  const providerOpts = providers.map((p) => (
    `<option value="${esc(p.id)}">${esc(p.label || p.id)} (${esc(p.id)})</option>`
  )).join('');

  const rowsHtml = draftParticipants.map((m, idx) => {
    const prov = providers.find((p) => p.id === m.providerId) || providers[0];
    const models = getProviderModels(prov);
    const modelInList = models.includes(m.model);
    const modelOpts = [
      ...(modelInList ? [] : (m.model ? [`<option value="${esc(m.model)}" selected>${esc(m.model)}</option>`] : [])),
      ...models.map((mod) => `<option value="${esc(mod)}"${mod === m.model ? ' selected' : ''}>${esc(mod)}</option>`),
    ].join('');
    const effortOpts = EFFORT_OPTIONS.map((e) => (
      `<option value="${e.value}"${(m.effort || '') === e.value ? ' selected' : ''}>${e.label}</option>`
    )).join('');

    return `
      <div class="design-member-row" data-member-idx="${idx}">
        <span class="design-member-idx">${idx + 1}</span>
        <input type="text" class="design-member-name-input" value="${esc(m.name)}" placeholder="成员名称" />
        <select class="design-member-provider-select" aria-label="选择 Provider">
          ${providers.map((p) => `<option value="${esc(p.id)}"${p.id === m.providerId ? ' selected' : ''}>${esc(p.label || p.id)}</option>`).join('') || providerOpts}
        </select>
        <select class="design-member-model-select" aria-label="选择模型">
          ${modelOpts}
        </select>
        <select class="design-member-effort-select" aria-label="思考档位">
          ${effortOpts}
        </select>
        <button type="button" class="subtle-btn design-remove-member-btn" ${draftParticipants.length <= 3 ? 'disabled title="至少需要 3 位设计成员"' : ''}>移除</button>
      </div>
    `;
  }).join('');

  return `
    <form class="design-creator-form" id="design-creator-form">
      <div class="design-creator-head">
        <h3>新建多模型协同设计群聊</h3>
        <div class="muted">至少选择 3 个独立模型成员：每轮由 1 位主笔产出方案，其余成员并行从正反面评审并给出设计建议，轮流接力直至全票通过。</div>
      </div>

      <div class="design-form-row">
        <label>设计主题（可选）</label>
        <input type="text" id="design-create-title" placeholder="例如：分布式任务调度器重构方案" />
      </div>

      <div class="design-form-row">
        <label>设计目标与约束（必填）</label>
        <textarea id="design-create-goal" rows="4" required placeholder="描述你想设计的系统、功能、核心约束与验收标准（所有成员均可只读查阅当前项目源码）…"></textarea>
      </div>

      <div class="design-form-row design-form-inline-row">
        <label for="design-create-budget">每批自动讨论轮数（达到后暂停交由人类决定继续或定稿）</label>
        <input type="number" id="design-create-budget" min="1" max="50" value="6" />
      </div>

      <div class="design-form-row">
        <div class="design-members-head">
          <label>参与设计成员（当前 ${draftParticipants.length} 位，最少 3 位）</label>
          <button type="button" class="subtle-btn" id="design-add-member-btn">+ 添加成员</button>
        </div>
        <div class="design-members-editor" id="design-members-editor">
          ${rowsHtml}
        </div>
      </div>

      <div class="design-creator-error hidden" id="design-creator-error"></div>

      <div class="design-creator-footer">
        <button type="submit" class="send-btn" id="design-create-submit-btn">启动多模型协同设计</button>
      </div>
    </form>
  `;
}

export async function renderDesignView(container, proj) {
  const projectId = proj?.id || state.projId || 'gp-mvp';
  let showCreator = false;
  let providers = [];
  let designs = [];
  let draftParticipants = [];

  async function loadData() {
    const [provRes, listRes] = await Promise.all([
      apiClient.getProviders().catch(() => ({ pool: [] })),
      apiClient.listDesigns(projectId).catch(() => ({ designs: [] })),
    ]);
    providers = extractEnabledProviders(provRes);
    designs = Array.isArray(listRes?.designs) ? listRes.designs : [];
    if (draftParticipants.length < 3) {
      draftParticipants = buildDefaultParticipants(providers);
    }
    if (!state.activeDesignId && designs.length > 0) {
      state.activeDesignId = designs[0].designId;
    }
    if (state.activeDesignId && !designs.some((d) => d.designId === state.activeDesignId)) {
      state.activeDesignId = designs[0]?.designId || null;
    }
    if (designs.length === 0) {
      showCreator = true;
    }
  }

  function readDraftParticipantsFromDom() {
    const rows = container.querySelectorAll('.design-member-row');
    if (!rows.length) return draftParticipants;
    return Array.from(rows).map((row, idx) => ({
      id: `agent-${idx + 1}`,
      name: row.querySelector('.design-member-name-input')?.value?.trim() || `成员 ${idx + 1}`,
      providerId: row.querySelector('.design-member-provider-select')?.value || '',
      model: row.querySelector('.design-member-model-select')?.value || '',
      effort: row.querySelector('.design-member-effort-select')?.value || '',
    }));
  }

  function paint() {
    const activeSession = designs.find((d) => d.designId === state.activeDesignId) || null;
    const listHtml = designs.map((d) => {
      const isActive = !showCreator && d.designId === state.activeDesignId;
      return `
        <button type="button" class="design-session-item${isActive ? ' active' : ''}" data-design-id="${esc(d.designId)}">
          <div class="design-session-item-title">${esc(d.title)}</div>
          <div class="design-session-item-meta">
            ${renderStatusBadge(d.status)}
            <span>${(d.participants || []).length} 模型 · ${(d.rounds || []).length}/${d.roundBudget || 6} 轮</span>
          </div>
        </button>
      `;
    }).join('');

    container.innerHTML = `
      <div class="design-shell">
        <aside class="design-sidebar">
          <div class="design-sidebar-head">
            <span>设计群聊 (${designs.length})</span>
            <button type="button" class="send-btn design-new-btn" id="design-new-btn">+ 新建</button>
          </div>
          <div class="design-session-list">
            ${listHtml || '<div class="muted" style="padding:10px;font-size:12px;">暂无设计会话，点击右上角新建</div>'}
          </div>
        </aside>
        <section class="design-main">
          ${showCreator || !activeSession
            ? renderCreatorForm(providers, draftParticipants)
            : renderSessionDetail(activeSession)}
        </section>
      </div>
    `;

    wireEvents(activeSession);
  }

  function wireEvents(activeSession) {
    container.querySelector('#design-new-btn')?.addEventListener('click', () => {
      showCreator = true;
      if (draftParticipants.length < 3) {
        draftParticipants = buildDefaultParticipants(providers);
      }
      paint();
    });

    for (const btn of container.querySelectorAll('.design-session-item')) {
      btn.addEventListener('click', () => {
        state.activeDesignId = btn.dataset.designId;
        showCreator = false;
        paint();
      });
    }

    // Creator form events
    const creatorForm = container.querySelector('#design-creator-form');
    if (creatorForm) {
      for (const row of creatorForm.querySelectorAll('.design-member-row')) {
        const provSel = row.querySelector('.design-member-provider-select');
        const modelSel = row.querySelector('.design-member-model-select');
        provSel?.addEventListener('change', () => {
          const prov = providers.find((p) => p.id === provSel.value);
          const models = getProviderModels(prov);
          modelSel.innerHTML = models.map((m) => `<option value="${esc(m)}">${esc(m)}</option>`).join('');
        });
        row.querySelector('.design-remove-member-btn')?.addEventListener('click', () => {
          draftParticipants = readDraftParticipantsFromDom();
          const idx = Number(row.dataset.memberIdx);
          if (draftParticipants.length > 3) {
            draftParticipants.splice(idx, 1);
            paint();
          }
        });
      }

      creatorForm.querySelector('#design-add-member-btn')?.addEventListener('click', () => {
        draftParticipants = readDraftParticipantsFromDom();
        const nextIdx = draftParticipants.length;
        const prov = providers[nextIdx % Math.max(1, providers.length)] || providers[0];
        const models = getProviderModels(prov);
        const letter = String.fromCharCode(65 + (nextIdx % 26));
        draftParticipants.push({
          id: `agent-${nextIdx + 1}`,
          name: `成员 ${letter}`,
          providerId: prov?.id || 'rcc-responses',
          model: models[0] || '',
          effort: '',
        });
        paint();
      });

      creatorForm.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        const errEl = creatorForm.querySelector('#design-creator-error');
        const submitBtn = creatorForm.querySelector('#design-create-submit-btn');
        const title = creatorForm.querySelector('#design-create-title')?.value?.trim() || '';
        const goal = creatorForm.querySelector('#design-create-goal')?.value?.trim() || '';
        const roundBudget = Number(creatorForm.querySelector('#design-create-budget')?.value || 6);
        const participants = readDraftParticipantsFromDom().map((p) => ({
          id: p.id,
          name: p.name,
          providerId: p.providerId,
          model: p.model,
          effort: p.effort || null,
        }));

        if (participants.length < 3) {
          errEl.textContent = '至少需要选择 3 个独立模型成员。';
          errEl.classList.remove('hidden');
          return;
        }
        errEl.classList.add('hidden');
        submitBtn.disabled = true;
        submitBtn.textContent = '正在启动…';
        try {
          const res = await apiClient.createDesign({
            projectId,
            title: title || null,
            goal,
            participants,
            roundBudget,
          });
          if (res?.design) {
            state.activeDesignId = res.design.designId;
            showCreator = false;
            await loadData();
            paint();
          }
        } catch (err) {
          errEl.textContent = err?.message || '启动失败';
          errEl.classList.remove('hidden');
          submitBtn.disabled = false;
          submitBtn.textContent = '启动多模型协同设计';
        }
      });
    }

    // Active session action events
    if (activeSession) {
      container.querySelector('#design-stop-btn')?.addEventListener('click', async () => {
        await apiClient.stopDesign(activeSession.designId);
        await loadData();
        paint();
      });

      const doFinalize = async () => {
        await apiClient.finalizeDesign(activeSession.designId);
        await loadData();
        paint();
      };
      container.querySelector('#design-finalize-btn')?.addEventListener('click', doFinalize);
      container.querySelector('#design-finalize-top-btn')?.addEventListener('click', doFinalize);

      container.querySelector('#design-continue-btn')?.addEventListener('click', async () => {
        const extra = Number(container.querySelector('#design-continue-rounds')?.value || 3);
        const inputEl = container.querySelector('#design-interject-input');
        const guidance = inputEl?.value?.trim() || '';
        await apiClient.continueDesign(activeSession.designId, extra, guidance);
        if (inputEl) inputEl.value = '';
        await loadData();
        paint();
      });

      container.querySelector('#design-deliver-ticket-btn')?.addEventListener('click', async (ev) => {
        const btn = ev.currentTarget;
        btn.disabled = true;
        btn.textContent = '正在创建 Ticket…';
        try {
          await apiClient.deliverDesignToTicket(activeSession.designId);
          await loadData();
          paint();
        } catch (err) {
          btn.disabled = false;
          btn.textContent = `创建失败：${err?.message || '重试'}`;
        }
      });

      container.querySelector('#design-interject-form')?.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        const inputEl = container.querySelector('#design-interject-input');
        const text = inputEl?.value?.trim() || '';
        if (!text) return;
        await apiClient.interjectDesign(activeSession.designId, text);
        inputEl.value = '';
        await loadData();
        paint();
      });
    }
  }

  // Subscribe to SSE live design updates without clobbering active typing
  if (boundListener) {
    window.removeEventListener('ha:design-updated', boundListener);
  }
  boundListener = async () => {
    if (state.activePanel !== 'design' || !container.isConnected) return;
    if (showCreator) return;
    const activeEl = document.activeElement;
    if (activeEl && container.contains(activeEl) && ['TEXTAREA', 'INPUT', 'SELECT'].includes(activeEl.tagName)) {
      return;
    }
    await loadData();
    paint();
  };
  window.addEventListener('ha:design-updated', boundListener);

  container.innerHTML = '<div class="muted" style="padding:16px;">正在加载 Design 会话…</div>';
  await loadData();
  paint();
}
