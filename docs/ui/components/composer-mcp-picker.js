/**
 * Components layer: Doubao/CLI-style opt-in MCP picker & default-folder 1-click importer.
 *
 * Strict default-OFF semantics:
 * - Configured or scanned MCP servers are NEVER loaded into commands automatically.
 * - Users explicitly toggle which MCP plugins to attach to the next command (or 1-click
 *   import from default drop-in folders / host CLI configs into `~/.humanagent/mcp.json`).
 * - Reuses the `.ha-select-sheet-*` dialog/bottom-sheet shell for desktop & mobile parity.
 */

import { apiClient } from '../api/client.js';
import { esc } from '../operators/task-tree.js';

let activeMcpPickerEl = null;

export function normalizeSelectedMcpNames(raw) {
  if (!Array.isArray(raw)) return [];
  const seen = new Set();
  const out = [];
  for (const item of raw) {
    const clean = String(item || '').trim();
    if (!clean || seen.has(clean)) continue;
    seen.add(clean);
    out.push(clean);
  }
  out.sort((a, b) => a.localeCompare(b));
  return out;
}

export function buildComposerMcpChipsHtml(selectedNames = []) {
  const list = normalizeSelectedMcpNames(selectedNames);
  if (list.length === 0) return '';
  return list
    .map(
      (name) =>
        `<span class="composer-mcp-chip" data-mcp-chip="${esc(name)}">`
        + `<span class="composer-mcp-chip-label">MCP · ${esc(name)}</span>`
        + `<button type="button" class="composer-mcp-chip-remove" data-remove-mcp="${esc(name)}" aria-label="移除 MCP ${esc(name)}" title="从本次命令移除 ${esc(name)}">×</button>`
        + `</span>`,
    )
    .join('');
}

export function formatMcpSourceBadge(sourceKind) {
  const k = String(sourceKind || '').toLowerCase();
  if (k === 'humanagent_dir') return '默认目录';
  if (k === 'agents_dir') return '全局目录';
  if (k === 'project') return '当前项目';
  if (k === 'antigravity') return 'Antigravity';
  if (k === 'codex') return 'Codex CLI';
  if (k === 'claude') return 'Claude';
  if (k === 'cursor') return 'Cursor';
  return k || '外部';
}

function summarizeMcpEndpoint(srv) {
  if (srv?.url) return String(srv.url);
  if (srv?.command) return String(srv.command);
  return srv?.transport === 'streamable_http' ? 'HTTP / SSE' : 'stdio';
}

export function buildConfiguredMcpRowsHtml({
  servers = [],
  selectedNames = [],
  probeStateByName = {},
  loading = false,
  error = '',
} = {}) {
  if (loading) {
    return '<div class="ha-mcp-empty">正在读取已配置 MCP 插件…</div>';
  }
  if (error) {
    return `<div class="ha-mcp-empty is-error">加载失败：${esc(error)}</div>`;
  }
  const list = Array.isArray(servers) ? servers : [];
  if (list.length === 0) {
    return '<div class="ha-mcp-empty">尚未导入任何 MCP 插件。<br/>请切换到「扫描导入」一键选择性导入，或点击下方「手动添加」。</div>';
  }
  const selectedSet = new Set(normalizeSelectedMcpNames(selectedNames));
  return list
    .map((srv) => {
      const name = String(srv?.name || '').trim();
      if (!name) return '';
      const enabled = srv?.enabled !== false;
      const checked = selectedSet.has(name);
      const transportLabel = srv?.transport === 'streamable_http' ? 'HTTP' : 'stdio';
      const probe = probeStateByName[name];
      const probeText = probe?.loading
        ? '探测中…'
        : probe?.ok
          ? `✓ ${probe.count ?? 0} 工具`
          : probe?.error
            ? '探测失败'
            : (srv?.connected ? `已连接${srv.cachedToolCount != null ? ` · ${srv.cachedToolCount} 工具` : ''}` : '待按需连接');
      const probeTitle = probe?.error || srv?.lastError || '探测该 MCP 服务并拉取工具数';
      const endpoint = summarizeMcpEndpoint(srv);
      return `<div class="ha-mcp-row${checked ? ' is-selected' : ''}${!enabled ? ' is-disabled' : ''}" data-mcp-row="${esc(name)}">
        <button type="button" class="ha-mcp-toggle-main" data-mcp-toggle="${esc(name)}" aria-pressed="${checked ? 'true' : 'false'}" ${!enabled ? 'disabled' : ''}>
          <span class="ha-mcp-check" aria-hidden="true">${checked ? '✓' : ''}</span>
          <span class="ha-mcp-main">
            <span class="ha-mcp-title-line">
              <span class="ha-mcp-name">${esc(name)}</span>
              <span class="ha-mcp-badge">${esc(transportLabel)}</span>
              ${!enabled ? '<span class="ha-mcp-badge is-warn">已禁用</span>' : ''}
            </span>
            <span class="ha-mcp-sub">${esc(srv?.description || endpoint)}</span>
            <span class="ha-mcp-meta${probe?.error ? ' is-error' : ''}" title="${esc(probeTitle)}">${esc(probeText)}</span>
          </span>
        </button>
        <div class="ha-mcp-row-actions">
          <button type="button" class="subtle-btn ha-mcp-mini-btn" data-mcp-probe="${esc(name)}" title="${esc(probeTitle)}" ${!enabled ? 'disabled' : ''}>探测</button>
          ${srv?.scope === 'humanagent' ? `<button type="button" class="subtle-btn ha-mcp-mini-btn is-danger" data-mcp-delete="${esc(name)}" title="从 ~/.humanagent/mcp.json 移除">删除</button>` : ''}
        </div>
      </div>`;
    })
    .join('');
}

export function buildExternalMcpCandidatesHtml({
  candidates = [],
  sources = [],
  query = '',
  importingKey = '',
  loading = false,
  error = '',
} = {}) {
  const srcList = Array.isArray(sources) ? sources : [];
  const pillsHtml = srcList.length > 0
    ? `<div class="ha-mcp-sources-bar">${srcList
      .map(
        (s) =>
          `<span class="ha-mcp-source-pill${s.count > 0 ? ' has-items' : ''}" title="${esc(s.path || '')}">`
          + `${esc(formatMcpSourceBadge(s.kind))}${s.count > 0 ? ` · ${s.count}` : ''}`
          + `</span>`,
      )
      .join('')}</div>`
    : '';
  if (loading) {
    return `${pillsHtml}<div class="ha-mcp-empty">正在扫描默认 MCP 文件夹与本机 CLI 配置…</div>`;
  }
  if (error) {
    return `${pillsHtml}<div class="ha-mcp-empty is-error">扫描失败：${esc(error)}</div>`;
  }
  const q = String(query || '').trim().toLowerCase();
  const filtered = (Array.isArray(candidates) ? candidates : []).filter((c) => {
    if (!c || !c.name) return false;
    if (!q) return true;
    const hay = `${c.name} ${c.sourceKind || ''} ${c.description || ''} ${c.command || ''} ${c.url || ''}`.toLowerCase();
    return hay.includes(q);
  });
  if (filtered.length === 0) {
    return `${pillsHtml}<div class="ha-mcp-empty">${q ? '没有匹配的候选 MCP 插件。' : '未在默认目录或本机 CLI 中发现 MCP 配置。可将 JSON 放入 ~/.humanagent/mcp.d/ 或 ~/.agents/mcp/。'}</div>`;
  }
  const rowsHtml = filtered
    .map((c) => {
      const key = `${c.sourceKind}::${c.name}`;
      const busy = importingKey === key;
      const endpoint = summarizeMcpEndpoint(c);
      return `<div class="ha-mcp-row" data-mcp-candidate-key="${esc(key)}">
        <div class="ha-mcp-main">
          <span class="ha-mcp-title-line">
            <span class="ha-mcp-name">${esc(c.name)}</span>
            <span class="ha-mcp-badge">${esc(formatMcpSourceBadge(c.sourceKind))}</span>
            ${c.alreadyConfigured ? '<span class="ha-mcp-badge is-ok">已导入</span>' : ''}
          </span>
          <span class="ha-mcp-sub">${esc(c.description || endpoint)}</span>
          <span class="ha-mcp-meta" title="${esc(c.sourcePath || '')}">${esc(c.sourcePath || endpoint)}</span>
        </div>
        <div class="ha-mcp-row-actions">
          <button type="button" class="subtle-btn ha-mcp-mini-btn" data-mcp-import-only="1" data-source-kind="${esc(c.sourceKind)}" data-name="${esc(c.name)}" ${busy ? 'disabled' : ''}>${busy ? '导入中…' : (c.alreadyConfigured ? '重新导入' : '仅导入')}</button>
          <button type="button" class="send-btn ha-mcp-mini-btn" data-mcp-import-add="1" data-source-kind="${esc(c.sourceKind)}" data-name="${esc(c.name)}" ${busy ? 'disabled' : ''}>导入并加入</button>
        </div>
      </div>`;
    })
    .join('');
  return `${pillsHtml}<div class="ha-mcp-list">${rowsHtml}</div>`;
}

export function closeComposerMcpPicker() {
  if (activeMcpPickerEl) {
    activeMcpPickerEl.remove();
    activeMcpPickerEl = null;
  }
}

export function openComposerMcpPicker({
  workspaceCwd = '',
  selectedNames = [],
  onSelectionChange = () => {},
  onCatalogUpdated = () => {},
} = {}) {
  closeComposerMcpPicker();

  let activeTab = 'configured';
  let currentSelected = normalizeSelectedMcpNames(selectedNames);
  let servers = [];
  let candidates = [];
  let sources = [];
  let searchQuery = '';
  let probeStateByName = {};
  let configuredLoading = true;
  let configuredError = '';
  let scanLoading = true;
  let scanError = '';
  let importingKey = '';
  let showAddForm = false;
  let addStatusText = '';
  let addStatusError = false;

  const backdrop = document.createElement('div');
  backdrop.className = 'ha-select-sheet-overlay ha-mcp-picker-overlay';
  backdrop.id = 'composer-mcp-picker-sheet';
  backdrop.setAttribute('role', 'dialog');
  backdrop.setAttribute('aria-modal', 'true');
  backdrop.setAttribute('aria-label', '选择本次命令启用的 MCP 插件');
  backdrop.innerHTML = `
    <div class="ha-select-sheet-backdrop" data-mcp-close="1"></div>
    <div class="ha-select-sheet-dialog ha-mcp-picker-dialog">
      <div class="ha-select-sheet-handle" aria-hidden="true"></div>
      <div class="ha-select-sheet-head">
        <div class="ha-picker-head-title">
          <strong>MCP 插件（默认不加载）</strong>
          <span class="ha-mcp-head-sub">仅勾选后的插件会加入本次命令，不污染系统提示与前缀缓存</span>
        </div>
        <button type="button" class="subtle-btn" data-mcp-close="1">关闭</button>
      </div>
      <div class="ha-mcp-tabs" role="tablist">
        <button type="button" class="ha-mcp-tab is-active" data-mcp-tab="configured" role="tab">已配置 <span id="ha-mcp-tab-count-cfg"></span></button>
        <button type="button" class="ha-mcp-tab" data-mcp-tab="scan" role="tab">扫描导入 <span id="ha-mcp-tab-count-scan"></span></button>
      </div>
      <div class="ha-mcp-search-wrap hidden" id="ha-mcp-search-wrap">
        <input type="text" class="mem-comment-input" id="ha-mcp-search-input" placeholder="筛选名称、来源或路径…" autocomplete="off" />
        <button type="button" class="subtle-btn" id="ha-mcp-rescan-btn">重新扫描</button>
      </div>
      <div class="ha-select-sheet-body ha-mcp-sheet-body" id="ha-mcp-sheet-body"></div>
      <div class="ha-mcp-add-wrap hidden" id="ha-mcp-add-wrap">
        <form id="ha-mcp-add-form" class="ha-mcp-add-form">
          <div class="ha-mcp-add-grid">
            <input type="text" name="name" class="mem-comment-input" placeholder="名称（如 github-tools）" required />
            <select name="transport" class="composer-select">
              <option value="stdio">stdio 命令</option>
              <option value="streamable_http">HTTP / SSE URL</option>
            </select>
          </div>
          <input type="text" name="endpoint" class="mem-comment-input" placeholder="命令或 URL（如 npx -y @modelcontextprotocol/server-filesystem /path）" required />
          <input type="text" name="description" class="mem-comment-input" placeholder="简短用途说明（可选）" />
          <div class="ha-mcp-add-footer">
            <span class="ha-mcp-add-status" id="ha-mcp-add-status"></span>
            <button type="submit" class="send-btn">保存并加入命令</button>
          </div>
        </form>
      </div>
      <div class="ha-mcp-sheet-foot">
        <button type="button" class="subtle-btn" id="ha-mcp-clear-btn">清空已选</button>
        <div class="ha-mcp-foot-right">
          <button type="button" class="subtle-btn" id="ha-mcp-toggle-add-btn">+ 手动添加</button>
          <button type="button" class="send-btn" data-mcp-close="1">完成</button>
        </div>
      </div>
    </div>
  `;

  document.body.appendChild(backdrop);
  activeMcpPickerEl = backdrop;

  const bodyEl = backdrop.querySelector('#ha-mcp-sheet-body');
  const searchWrapEl = backdrop.querySelector('#ha-mcp-search-wrap');
  const searchInputEl = backdrop.querySelector('#ha-mcp-search-input');
  const addWrapEl = backdrop.querySelector('#ha-mcp-add-wrap');
  const addStatusEl = backdrop.querySelector('#ha-mcp-add-status');
  const cfgCountEl = backdrop.querySelector('#ha-mcp-tab-count-cfg');
  const scanCountEl = backdrop.querySelector('#ha-mcp-tab-count-scan');
  const clearBtn = backdrop.querySelector('#ha-mcp-clear-btn');
  const toggleAddBtn = backdrop.querySelector('#ha-mcp-toggle-add-btn');

  const syncSelection = (next) => {
    currentSelected = normalizeSelectedMcpNames(next);
    onSelectionChange(currentSelected);
    render();
  };

  const render = () => {
    for (const tabBtn of backdrop.querySelectorAll('[data-mcp-tab]')) {
      tabBtn.classList.toggle('is-active', tabBtn.getAttribute('data-mcp-tab') === activeTab);
    }
    if (cfgCountEl) cfgCountEl.textContent = servers.length > 0 ? `(${servers.length})` : '';
    if (scanCountEl) scanCountEl.textContent = candidates.length > 0 ? `(${candidates.length})` : '';
    searchWrapEl?.classList.toggle('hidden', activeTab !== 'scan');
    addWrapEl?.classList.toggle('hidden', !showAddForm || activeTab !== 'configured');
    if (toggleAddBtn) {
      toggleAddBtn.classList.toggle('hidden', activeTab !== 'configured');
      toggleAddBtn.textContent = showAddForm ? '收起表单' : '+ 手动添加';
    }
    if (clearBtn) {
      clearBtn.disabled = currentSelected.length === 0;
      clearBtn.textContent = currentSelected.length > 0 ? `清空已选 (${currentSelected.length})` : '清空已选';
    }
    if (addStatusEl) {
      addStatusEl.textContent = addStatusText;
      addStatusEl.classList.toggle('is-error', addStatusError);
    }
    if (!bodyEl) return;
    if (activeTab === 'configured') {
      bodyEl.innerHTML = buildConfiguredMcpRowsHtml({
        servers,
        selectedNames: currentSelected,
        probeStateByName,
        loading: configuredLoading,
        error: configuredError,
      });
    } else {
      bodyEl.innerHTML = buildExternalMcpCandidatesHtml({
        candidates,
        sources,
        query: searchQuery,
        importingKey,
        loading: scanLoading,
        error: scanError,
      });
    }
  };

  const loadConfigured = async () => {
    configuredLoading = true;
    configuredError = '';
    render();
    try {
      const res = await apiClient.listMcpServers(workspaceCwd);
      servers = Array.isArray(res?.servers) ? res.servers : [];
      onCatalogUpdated(servers);
    } catch (err) {
      configuredError = err?.message || String(err);
    } finally {
      configuredLoading = false;
      render();
    }
  };

  const loadCandidates = async () => {
    scanLoading = true;
    scanError = '';
    render();
    try {
      const res = await apiClient.listMcpExternalCandidates(workspaceCwd);
      candidates = Array.isArray(res?.candidates) ? res.candidates : [];
      sources = Array.isArray(res?.sources) ? res.sources : [];
    } catch (err) {
      scanError = err?.message || String(err);
    } finally {
      scanLoading = false;
      render();
    }
  };

  const onKeyDown = (ev) => {
    if (ev.key === 'Escape') {
      ev.preventDefault();
      cleanup();
    }
  };
  const cleanup = () => {
    document.removeEventListener('keydown', onKeyDown);
    closeComposerMcpPicker();
  };
  document.addEventListener('keydown', onKeyDown);

  backdrop.addEventListener('click', async (ev) => {
    if (ev.target === backdrop || ev.target.closest('[data-mcp-close]')) {
      cleanup();
      return;
    }
    const tabBtn = ev.target.closest('[data-mcp-tab]');
    if (tabBtn) {
      activeTab = tabBtn.getAttribute('data-mcp-tab') || 'configured';
      render();
      return;
    }
    const toggleBtn = ev.target.closest('[data-mcp-toggle]');
    if (toggleBtn && !toggleBtn.disabled) {
      const name = toggleBtn.getAttribute('data-mcp-toggle');
      if (currentSelected.includes(name)) {
        syncSelection(currentSelected.filter((n) => n !== name));
      } else {
        syncSelection([...currentSelected, name]);
      }
      return;
    }
    const probeBtn = ev.target.closest('[data-mcp-probe]');
    if (probeBtn && !probeBtn.disabled) {
      const name = probeBtn.getAttribute('data-mcp-probe');
      probeStateByName[name] = { loading: true };
      render();
      try {
        const res = await apiClient.probeMcpServer(name, workspaceCwd);
        probeStateByName[name] = {
          loading: false,
          ok: Boolean(res?.ok),
          count: Array.isArray(res?.tools) ? res.tools.length : 0,
          error: res?.ok ? '' : (res?.error || '探测失败'),
        };
        if (res?.status) {
          servers = servers.map((s) => (s.name === name ? res.status : s));
          onCatalogUpdated(servers);
        }
      } catch (err) {
        probeStateByName[name] = { loading: false, ok: false, error: err?.message || '探测失败' };
      }
      render();
      return;
    }
    const delBtn = ev.target.closest('[data-mcp-delete]');
    if (delBtn) {
      const name = delBtn.getAttribute('data-mcp-delete');
      try {
        await apiClient.deleteMcpServer(name);
        syncSelection(currentSelected.filter((n) => n !== name));
        await Promise.all([loadConfigured(), loadCandidates()]);
      } catch (err) {
        configuredError = err?.message || String(err);
        render();
      }
      return;
    }
    const importBtn = ev.target.closest('[data-mcp-import-only], [data-mcp-import-add]');
    if (importBtn && !importBtn.disabled) {
      const sourceKind = importBtn.getAttribute('data-source-kind') || '';
      const name = importBtn.getAttribute('data-name') || '';
      const alsoAdd = importBtn.hasAttribute('data-mcp-import-add');
      importingKey = `${sourceKind}::${name}`;
      render();
      try {
        const res = await apiClient.importMcpServer({
          sourceKind,
          name,
          ...(workspaceCwd ? { workspaceCwd } : {}),
        });
        if (!res?.ok) throw new Error(res?.error || '导入失败');
        if (alsoAdd) {
          currentSelected = normalizeSelectedMcpNames([...currentSelected, name]);
          onSelectionChange(currentSelected);
        }
        await Promise.all([loadConfigured(), loadCandidates()]);
        if (alsoAdd) activeTab = 'configured';
      } catch (err) {
        scanError = err?.message || String(err);
      } finally {
        importingKey = '';
        render();
      }
    }
  });

  searchInputEl?.addEventListener('input', () => {
    searchQuery = searchInputEl.value || '';
    render();
  });
  backdrop.querySelector('#ha-mcp-rescan-btn')?.addEventListener('click', () => {
    loadCandidates();
  });
  clearBtn?.addEventListener('click', () => syncSelection([]));
  toggleAddBtn?.addEventListener('click', () => {
    showAddForm = !showAddForm;
    addStatusText = '';
    addStatusError = false;
    render();
  });
  backdrop.querySelector('#ha-mcp-add-form')?.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const form = ev.currentTarget;
    const fd = new FormData(form);
    const name = String(fd.get('name') || '').trim();
    const transport = String(fd.get('transport') || 'stdio');
    const endpoint = String(fd.get('endpoint') || '').trim();
    const description = String(fd.get('description') || '').trim();
    if (!name || !endpoint) return;
    let payload;
    if (transport === 'streamable_http') {
      payload = { transport, url: endpoint, enabled: true, ...(description ? { description } : {}) };
    } else {
      const parts = endpoint.split(/\s+/).filter(Boolean);
      payload = {
        transport: 'stdio',
        command: parts[0],
        args: parts.slice(1),
        enabled: true,
        ...(description ? { description } : {}),
      };
    }
    addStatusText = '正在保存…';
    addStatusError = false;
    render();
    try {
      const res = await apiClient.upsertMcpServer(name, payload);
      if (!res?.ok) throw new Error(res?.error || '保存失败');
      form.reset();
      showAddForm = false;
      addStatusText = '';
      currentSelected = normalizeSelectedMcpNames([...currentSelected, name]);
      onSelectionChange(currentSelected);
      await Promise.all([loadConfigured(), loadCandidates()]);
    } catch (err) {
      addStatusText = err?.message || String(err);
      addStatusError = true;
      render();
    }
  });

  render();
  void loadConfigured();
  void loadCandidates();
}
