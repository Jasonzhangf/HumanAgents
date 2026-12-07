/**
 * Components layer: sole owner of the providers modal and provider capability presentation.
 * Exports openProvidersModal and closeProvidersModal for provider status access.
 */

import { apiClient } from '../api/client.js';
import { esc } from '../operators/task-tree.js';

export function closeProvidersModal() {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;
  modal.classList.add('hidden');
  modal.innerHTML = '';
}

function kindLabel(kind) {
  if (kind === 'codex') return 'Codex 订阅';
  if (kind === 'agy') return 'AGY 订阅';
  return 'HTTP / RCC';
}

export async function openProvidersModal({ onChanged = null } = {}) {
  const modal = document.getElementById('ws-modal');
  if (!modal) return;

  let editingEntry = null;
  let formKind = 'codex';
  let feedbackText = '';

  const renderModal = async (cachedData = null) => {
    const data = cachedData || await apiClient.getProviders().catch(() => null);
    const pool = Array.isArray(data?.pool) ? data.pool : [];
    const defaultProvider = data?.defaultProvider || '';
    const subDefaults = data?.subagentDefaults || {};
    const configPath = data?.configPath || '~/.humanagent/config.toml';
    const enabledPool = pool.filter((p) => p.enabled !== false);

    const poolRowsHtml = pool.length > 0
      ? pool.map((p) => {
          const isDef = defaultProvider === p.id;
          const details = p.kind === 'codex'
            ? [p.profile ? `profile=${p.profile}` : '默认订阅', p.model ? `模型 ${p.model}` : '默认模型'].join(' · ')
            : (p.kind === 'agy'
              ? [p.model || '实时目录选型', p.effort ? `档位 ${p.effort}` : '默认档位'].join(' · ')
              : [p.protocol || 'responses', p.model || '默认模型', p.baseUrl || ''].filter(Boolean).join(' · '));
          return `<div class="acct-machine-row" style="align-items:center;gap:8px;padding:8px 10px;">
            <div style="flex:1;min-width:0;">
              <div class="acct-machine-main" style="gap:6px;flex-wrap:wrap;">
                <span class="acct-dot ${p.enabled !== false ? 'ok' : 'off'}"></span>
                <strong>${esc(p.label || p.id)}</strong>
                <span class="subtle-btn" style="font-size:10px;padding:0 5px;">${esc(kindLabel(p.kind))}</span>
                <span class="muted" style="font-size:11px;">${esc(p.id)}</span>
                ${isDef ? '<span class="subtle-btn" style="font-size:10px;padding:0 5px;color:#4ade80;">默认</span>' : ''}
              </div>
              <div class="muted" style="font-size:11px;margin-top:3px;word-break:break-all;">${esc(details)}</div>
            </div>
            <span style="display:inline-flex;gap:4px;flex-shrink:0;">
              <button type="button" class="subtle-btn" data-prov-toggle="${esc(p.id)}" style="font-size:11px;padding:2px 7px;">${p.enabled !== false ? '停用' : '启用'}</button>
              <button type="button" class="subtle-btn" data-prov-edit="${esc(p.id)}" style="font-size:11px;padding:2px 7px;">编辑</button>
              <button type="button" class="subtle-btn danger-btn" data-prov-delete="${esc(p.id)}" style="font-size:11px;padding:2px 7px;">移除</button>
            </span>
          </div>`;
        }).join('')
      : '<div class="muted" style="font-size:12px;">配置池为空，请在下方添加 Provider。</div>';

    const cur = editingEntry || {
      id: '',
      kind: formKind,
      label: '',
      enabled: true,
      protocol: 'anthropic',
      baseUrl: 'http://127.0.0.1:4444',
      profile: formKind === 'codex' ? 'gcm' : '',
      model: '',
      effort: formKind === 'agy' ? 'medium' : '',
    };
    const activeKind = editingEntry ? editingEntry.kind : formKind;

    const providerSelectOptions = (selectedVal) => [
      `<option value="">（跟随默认）</option>`,
      ...enabledPool.map((p) => `<option value="${esc(p.id)}" ${selectedVal === p.id ? 'selected' : ''}>${esc(p.label || p.id)} (${esc(kindLabel(p.kind))})</option>`),
    ].join('');

    modal.innerHTML = `
      <div class="changes-modal-backdrop" data-close-prov-modal="1"></div>
      <div class="ws-modal-dialog" style="max-width:680px;">
        <div class="changes-modal-header">
          <strong>Provider 配置池（config.toml）</strong>
          <button type="button" class="subtle-btn" data-close-prov-modal="1">关闭</button>
        </div>
        <div class="ws-modal-form" style="gap:10px;max-height:78vh;overflow-y:auto;">
          <div class="muted" style="font-size:11.5px;">配置文件真源：${esc(configPath)} · 保存后立即热更新生效，无需重启。</div>
          ${feedbackText ? `<div class="msg system" style="margin:0;padding:7px 10px;font-size:12px;">${esc(feedbackText)}</div>` : ''}

          <div class="acct-section-head">
            <span>一、Provider 配置池（${pool.length}）</span>
          </div>
          <div class="acct-machines-list" style="max-height:200px;overflow-y:auto;">${poolRowsHtml}</div>

          <form id="prov-upsert-form" class="ws-modal-form" style="padding:10px;border:1px solid rgba(255,255,255,0.1);border-radius:8px;gap:8px;">
            <div style="display:flex;justify-content:space-between;align-items:center;">
              <strong style="font-size:12.5px;">${editingEntry ? `编辑 Provider：${esc(editingEntry.id)}` : '添加新 Provider 到配置池'}</strong>
              ${editingEntry ? '<button type="button" class="subtle-btn" id="prov-cancel-edit" style="font-size:11px;">取消编辑</button>' : ''}
            </div>
            <div style="display:grid;grid-template-columns:1fr 1fr 1fr;gap:8px;">
              <label class="ws-modal-field">
                <span>接入类型</span>
                <select id="prov-kind" class="ws-modal-input" ${editingEntry ? 'disabled' : ''}>
                  <option value="codex" ${activeKind === 'codex' ? 'selected' : ''}>Codex 订阅</option>
                  <option value="agy" ${activeKind === 'agy' ? 'selected' : ''}>AGY 订阅</option>
                  <option value="http" ${activeKind === 'http' ? 'selected' : ''}>HTTP / RCC 接口</option>
                </select>
              </label>
              <label class="ws-modal-field">
                <span>配置 ID（唯一）</span>
                <input type="text" id="prov-id" class="ws-modal-input" placeholder="${activeKind === 'codex' ? '例如：codex-gcm' : (activeKind === 'agy' ? '例如：agy-flash' : '例如：rcc-claude')}" value="${esc(cur.id || '')}" ${editingEntry ? 'readonly' : ''} required />
              </label>
              <label class="ws-modal-field">
                <span>显示名称</span>
                <input type="text" id="prov-label" class="ws-modal-input" placeholder="例如：Codex 订阅 (GCM)" value="${esc(cur.label || '')}" />
              </label>
            </div>
            ${activeKind === 'codex' ? `
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
              <label class="ws-modal-field">
                <span>Codex Profile（留空用默认订阅）</span>
                <input type="text" id="prov-profile" class="ws-modal-input" placeholder="例如：gcm 或留空" value="${esc(cur.profile || '')}" />
              </label>
              <label class="ws-modal-field">
                <span>指定模型（可选）</span>
                <input type="text" id="prov-model" class="ws-modal-input" placeholder="留空使用 Codex 默认模型" value="${esc(cur.model || '')}" />
              </label>
            </div>` : ''}
            ${activeKind === 'agy' ? `
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
              <label class="ws-modal-field">
                <span>AGY 模型（须在 agy models 目录内）</span>
                <input type="text" id="prov-model" class="ws-modal-input" placeholder="例如：gemini-3.8-flash" value="${esc(cur.model || '')}" />
              </label>
              <label class="ws-modal-field">
                <span>推理档位（effort）</span>
                <select id="prov-effort" class="ws-modal-input">
                  <option value="low" ${cur.effort === 'low' ? 'selected' : ''}>low</option>
                  <option value="medium" ${!cur.effort || cur.effort === 'medium' ? 'selected' : ''}>medium</option>
                  <option value="high" ${cur.effort === 'high' ? 'selected' : ''}>high</option>
                </select>
              </label>
            </div>` : ''}
            ${activeKind === 'http' ? `
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
              <label class="ws-modal-field">
                <span>协议</span>
                <select id="prov-protocol" class="ws-modal-input">
                  <option value="anthropic" ${cur.protocol === 'anthropic' ? 'selected' : ''}>anthropic</option>
                  <option value="responses" ${cur.protocol !== 'anthropic' ? 'selected' : ''}>responses</option>
                </select>
              </label>
              <label class="ws-modal-field">
                <span>模型</span>
                <input type="text" id="prov-model" class="ws-modal-input" placeholder="例如：gpt-5.4 / claude-sonnet-4-6" value="${esc(cur.model || '')}" />
              </label>
            </div>
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
              <label class="ws-modal-field">
                <span>Base URL</span>
                <input type="text" id="prov-baseurl" class="ws-modal-input" placeholder="http://127.0.0.1:4444" value="${esc(cur.baseUrl || '')}" />
              </label>
              <label class="ws-modal-field">
                <span>API Key（留空保持原值或免鉴权）</span>
                <input type="password" id="prov-apikey" class="ws-modal-input" placeholder="${cur.hasApiKey ? '已配置（留空不改）' : '可选'}" />
              </label>
            </div>` : ''}
            <div class="ws-modal-footer" style="margin-top:2px;">
              <button type="submit" class="send-btn">${editingEntry ? '保存修改并写入 config.toml' : '添加到配置池并写入 config.toml'}</button>
            </div>
          </form>

          <form id="prov-defaults-form" class="ws-modal-form" style="padding:10px;border:1px solid rgba(255,255,255,0.1);border-radius:8px;gap:8px;">
            <strong style="font-size:12.5px;">二、默认选择与子 Agent 角色路由</strong>
            <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px;">
              <label class="ws-modal-field">
                <span>全局默认 Provider</span>
                <select id="prov-def-global" class="ws-modal-input">${providerSelectOptions(defaultProvider)}</select>
              </label>
              <label class="ws-modal-field">
                <span>Worker 子 Agent 默认 Provider</span>
                <select id="prov-def-worker" class="ws-modal-input">${providerSelectOptions(subDefaults.worker?.provider || '')}</select>
              </label>
              <label class="ws-modal-field">
                <span>Planner 子 Agent 默认 Provider</span>
                <select id="prov-def-planner" class="ws-modal-input">${providerSelectOptions(subDefaults.planner?.provider || '')}</select>
              </label>
              <label class="ws-modal-field">
                <span>Task Review（任务审查）Provider</span>
                <select id="prov-def-task-review" class="ws-modal-input">${providerSelectOptions(subDefaults.task_review?.provider || subDefaults.reviewer?.provider || '')}</select>
              </label>
              <label class="ws-modal-field">
                <span>Memory Review（记忆审查）Provider</span>
                <select id="prov-def-memory-review" class="ws-modal-input">${providerSelectOptions(subDefaults.memory_review?.provider || '')}</select>
              </label>
            </div>
            <div class="ws-modal-footer" style="margin-top:2px;">
              <button type="submit" class="send-btn">保存默认路由到 config.toml</button>
            </div>
          </form>
        </div>
      </div>
    `;
    modal.classList.remove('hidden');

    modal.querySelectorAll('[data-close-prov-modal]').forEach((b) => b.addEventListener('click', closeProvidersModal));
    document.getElementById('prov-kind')?.addEventListener('change', (ev) => {
      formKind = ev.target.value;
      void renderModal(data);
    });
    document.getElementById('prov-cancel-edit')?.addEventListener('click', () => {
      editingEntry = null;
      void renderModal(data);
    });
    modal.querySelectorAll('[data-prov-edit]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const id = btn.getAttribute('data-prov-edit');
        editingEntry = pool.find((x) => x.id === id) || null;
        void renderModal(data);
      });
    });
    modal.querySelectorAll('[data-prov-toggle]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.getAttribute('data-prov-toggle');
        const target = pool.find((x) => x.id === id);
        if (!target) return;
        try {
          const next = await apiClient.upsertProvider({ ...target, enabled: target.enabled === false });
          feedbackText = `已${target.enabled === false ? '启用' : '停用'} ${id} 并写入 config.toml。`;
          await renderModal(next);
          if (onChanged) await onChanged();
        } catch (err) {
          feedbackText = `更新失败：${err?.message || err}`;
          await renderModal(null);
        }
      });
    });
    modal.querySelectorAll('[data-prov-delete]').forEach((btn) => {
      btn.addEventListener('click', async () => {
        const id = btn.getAttribute('data-prov-delete');
        if (!id || !window.confirm(`确认从配置池与 config.toml 中移除「${id}」？`)) return;
        try {
          const next = await apiClient.deleteProvider(id);
          if (editingEntry?.id === id) editingEntry = null;
          feedbackText = `已移除 ${id}。`;
          await renderModal(next);
          if (onChanged) await onChanged();
        } catch (err) {
          feedbackText = `移除失败：${err?.message || err}`;
          await renderModal(null);
        }
      });
    });
    document.getElementById('prov-upsert-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const kind = editingEntry ? editingEntry.kind : (document.getElementById('prov-kind')?.value || 'codex');
      const id = (document.getElementById('prov-id')?.value || '').trim();
      if (!id) return;
      const payload = {
        id,
        kind,
        label: (document.getElementById('prov-label')?.value || '').trim() || undefined,
        enabled: editingEntry ? editingEntry.enabled !== false : true,
        profile: (document.getElementById('prov-profile')?.value || '').trim() || undefined,
        model: (document.getElementById('prov-model')?.value || '').trim() || undefined,
        effort: (document.getElementById('prov-effort')?.value || '').trim() || undefined,
        protocol: (document.getElementById('prov-protocol')?.value || '').trim() || undefined,
        baseUrl: (document.getElementById('prov-baseurl')?.value || '').trim() || undefined,
        apiKey: (document.getElementById('prov-apikey')?.value || '').trim() || undefined,
      };
      try {
        const next = await apiClient.upsertProvider(payload);
        editingEntry = null;
        feedbackText = `已将「${id}」保存到配置池并写入 config.toml。`;
        await renderModal(next);
        if (onChanged) await onChanged();
      } catch (err) {
        feedbackText = `保存失败：${err?.message || err}`;
        await renderModal(null);
      }
    });
    document.getElementById('prov-defaults-form')?.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      const defGlobal = (document.getElementById('prov-def-global')?.value || '').trim();
      const mkSub = (elId) => {
        const p = (document.getElementById(elId)?.value || '').trim();
        return p ? { provider: p } : {};
      };
      try {
        const next = await apiClient.updateProviderDefaults({
          defaultProvider: defGlobal,
          subagentDefaults: {
            worker: mkSub('prov-def-worker'),
            planner: mkSub('prov-def-planner'),
            task_review: mkSub('prov-def-task-review'),
            memory_review: mkSub('prov-def-memory-review'),
          },
        });
        feedbackText = '已更新默认 Provider 与子 Agent 角色路由并写入 config.toml。';
        await renderModal(next);
        if (onChanged) await onChanged();
      } catch (err) {
        feedbackText = `保存路由失败：${err?.message || err}`;
        await renderModal(null);
      }
    });
  };

  await renderModal(null);
}
