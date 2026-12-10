/**
 * Single-owner table-driven Remote Authorization / Permission Guard & Alert Modal.
 *
 * When the Web UI is accessed from or targeting a remote machine and API/SSE updates fail due to
 * authorization or browser/proxy permission blocks (HTTP 401/403, SSO/gateway HTML redirect, or
 * remote cross-origin / local-network / TLS permission refusal), opens an explicit modal alert
 * so the user immediately knows the page is NOT frozen — it is waiting on authorization.
 */

export const REMOTE_AUTH_ISSUE_TABLE = Object.freeze({
  http_401: Object.freeze({
    kind: 'http_401',
    title: '远端访问需要重新授权（页面未卡死）',
    summary: '远端服务或网关返回 HTTP 401（未授权），导致当前页面暂时无法拉取最新状态，后台任务仍在正常运行。',
    actionHint: '请填写有效的访问令牌（Bearer Token）后重试，或在新窗口打开远端地址完成登录授权。',
    canSetToken: true,
  }),
  http_403: Object.freeze({
    kind: 'http_403',
    title: '远端访问权限不足（页面未卡死）',
    summary: '远端服务或反向代理返回 HTTP 403（拒绝访问），导致当前页面暂时无法更新，并非系统卡死。',
    actionHint: '请确认当前账号/令牌具备该远端节点的访问权限，或在新窗口重新完成网关授权后再刷新。',
    canSetToken: true,
  }),
  auth_redirect: Object.freeze({
    kind: 'auth_redirect',
    title: '远端登录态已失效（页面未卡死）',
    summary: '远端认证网关已将接口请求重定向到登录页（返回了 HTML 页面而非 JSON 数据），导致页面无法自动更新。',
    actionHint: '请点击下方按钮在新窗口打开远端地址完成登录/验证，完成后返回点击「立即重试刷新」。',
    canSetToken: false,
  }),
  remote_permission_blocked: Object.freeze({
    kind: 'remote_permission_blocked',
    title: '远端浏览器权限或连接授权受阻（页面未卡死）',
    summary: '当前页面在访问远端主机时被浏览器权限、证书信任、跨域或代理鉴权拦截，导致页面无法更新（服务本身可能仍在正常运行）。',
    actionHint: '请检查浏览器地址栏的「本地网络/站点权限」或自签名证书信任提示，或在新窗口打开远端地址确认授权后点击重试。',
    canSetToken: true,
  }),
});

function isLoopbackHost(hostname) {
  const h = String(hostname || '').trim().toLowerCase();
  return !h || h === 'localhost' || h === '127.0.0.1' || h === '::1' || h === '[::1]';
}

export function isRemoteTargetUrl(url, pageOrigin = '') {
  const rawUrl = String(url || '').trim();
  const baseOrigin = String(
    pageOrigin || (typeof window !== 'undefined' ? window.location?.origin || '' : ''),
  ).trim();
  try {
    const parsedPage = baseOrigin ? new URL(baseOrigin) : null;
    const parsedTarget = new URL(rawUrl, parsedPage || 'http://127.0.0.1');
    const targetIsRemote = !isLoopbackHost(parsedTarget.hostname);
    const pageIsRemote = parsedPage ? !isLoopbackHost(parsedPage.hostname) : false;
    const crossOrigin = parsedPage ? parsedTarget.origin !== parsedPage.origin : false;
    return targetIsRemote || pageIsRemote || crossOrigin;
  } catch {
    return false;
  }
}

/**
 * Pure declarative classifier: returns a structured issue descriptor from `REMOTE_AUTH_ISSUE_TABLE`
 * or `null` when the failure is not an authorization/permission issue.
 */
export function classifyRemoteAuthFailure({
  status = 0,
  contentType = '',
  redirected = false,
  responseType = '',
  error = null,
  url = '',
  pageOrigin = '',
} = {}) {
  const targetUrl = String(url || '').trim();
  const ct = String(contentType || '').toLowerCase();
  const numStatus = Number(status || 0);

  if (numStatus === 401) {
    return {
      ...REMOTE_AUTH_ISSUE_TABLE.http_401,
      status: 401,
      detail: String(error?.message || 'HTTP 401 Unauthorized'),
      targetUrl,
    };
  }
  if (numStatus === 403) {
    return {
      ...REMOTE_AUTH_ISSUE_TABLE.http_403,
      status: 403,
      detail: String(error?.message || 'HTTP 403 Forbidden'),
      targetUrl,
    };
  }
  if (
    responseType === 'opaqueredirect'
    || (ct.includes('text/html') && targetUrl.includes('/api/'))
    || (redirected && ct.includes('text/html'))
  ) {
    return {
      ...REMOTE_AUTH_ISSUE_TABLE.auth_redirect,
      status: numStatus || 302,
      detail: String(error?.message || `接口返回了非 JSON 响应 (${ct || responseType || 'redirect'})`),
      targetUrl,
    };
  }
  const errName = String(error?.name || '');
  const errMsg = String(error?.message || '');
  const isFetchNetworkBlock =
    error
    && numStatus === 0
    && (errName === 'TypeError' || /failed to fetch|networkerror|load failed|cors|permission/i.test(errMsg));
  if (isFetchNetworkBlock && isRemoteTargetUrl(targetUrl, pageOrigin)) {
    return {
      ...REMOTE_AUTH_ISSUE_TABLE.remote_permission_blocked,
      status: 0,
      detail: errMsg || 'Failed to fetch remote endpoint',
      targetUrl,
    };
  }
  return null;
}

function esc(v) {
  return String(v ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

const modalRuntime = {
  onRetry: null,
  onSaveToken: null,
  getToken: () => '',
  activeIssueKey: null,
  dismissedUntilByKey: new Map(),
};

export function configureRemoteAuthModal({ onRetry, onSaveToken, getToken } = {}) {
  if (typeof onRetry === 'function') modalRuntime.onRetry = onRetry;
  if (typeof onSaveToken === 'function') modalRuntime.onSaveToken = onSaveToken;
  if (typeof getToken === 'function') modalRuntime.getToken = getToken;
}

function issueKeyOf(issue) {
  return `${issue?.kind || 'unknown'}|${issue?.targetUrl || ''}`;
}

export function closeRemoteAuthModal({ suppressMs = 0 } = {}) {
  if (suppressMs > 0 && modalRuntime.activeIssueKey) {
    modalRuntime.dismissedUntilByKey.set(modalRuntime.activeIssueKey, Date.now() + suppressMs);
  }
  modalRuntime.activeIssueKey = null;
  if (typeof document !== 'undefined') {
    document.getElementById('ha-remote-auth-modal')?.remove();
  }
}

export function clearRemoteAuthNotice() {
  modalRuntime.dismissedUntilByKey.clear();
  if (modalRuntime.activeIssueKey) {
    closeRemoteAuthModal();
  }
}

function resolveReauthOpenUrl(targetUrl) {
  try {
    const base = typeof window !== 'undefined' ? window.location.origin : 'http://127.0.0.1';
    const u = new URL(targetUrl || '/', base);
    return u.origin;
  } catch {
    return typeof window !== 'undefined' ? window.location.href : '/';
  }
}

export function reportRemoteAuthFailure(params) {
  const issue = classifyRemoteAuthFailure(params);
  if (!issue) return null;
  if (typeof document === 'undefined' || !document.body) return issue;

  const key = issueKeyOf(issue);
  const suppressedUntil = modalRuntime.dismissedUntilByKey.get(key) || 0;
  if (suppressedUntil > Date.now()) return issue;

  const existing = document.getElementById('ha-remote-auth-modal');
  if (existing && modalRuntime.activeIssueKey === key) return issue;

  modalRuntime.activeIssueKey = key;
  existing?.remove();

  const modal = document.createElement('div');
  modal.id = 'ha-remote-auth-modal';
  modal.className = 'changes-modal';
  modal.setAttribute('role', 'dialog');
  modal.setAttribute('aria-modal', 'true');
  modal.setAttribute('aria-label', issue.title);

  const openUrl = resolveReauthOpenUrl(issue.targetUrl);
  const currentToken = modalRuntime.getToken ? String(modalRuntime.getToken() || '') : '';

  modal.innerHTML = `
    <div class="changes-modal-backdrop" data-close-remote-auth="1"></div>
    <div class="ws-modal-dialog" style="max-width:520px;">
      <div class="changes-modal-header">
        <strong>⚠ ${esc(issue.title)}</strong>
        <button type="button" class="subtle-btn" data-close-remote-auth="1">暂忽略</button>
      </div>
      <div class="ws-modal-form" style="gap:10px;">
        <div class="msg system" style="margin:0;padding:9px 11px;font-size:12.5px;line-height:1.55;">
          ${esc(issue.summary)}
        </div>
        <div class="muted" style="font-size:12px;line-height:1.5;">
          ${esc(issue.actionHint)}
        </div>
        <div class="acct-signed-card" style="padding:8px 10px;flex-direction:column;align-items:flex-start;gap:4px;">
          <div style="font-size:11.5px;font-weight:600;">失败详情</div>
          <div class="muted" style="font-size:11px;word-break:break-all;">目标地址：${esc(issue.targetUrl || openUrl)}</div>
          <div class="muted" style="font-size:11px;word-break:break-all;">诊断信息：${esc(issue.detail)}</div>
        </div>
        ${issue.canSetToken ? `
        <div style="display:flex;flex-direction:column;gap:5px;">
          <label for="ha-remote-auth-token-input" style="font-size:11.5px;font-weight:600;">远端访问令牌（Bearer Token，可选）</label>
          <input id="ha-remote-auth-token-input" type="password" class="ws-input" value="${esc(currentToken)}" placeholder="若远端开启了 Token 鉴权，请粘贴令牌后点击保存并重试" autocomplete="off" />
        </div>` : ''}
        <div style="display:flex;flex-wrap:wrap;gap:8px;justify-content:flex-end;margin-top:4px;">
          <a href="${esc(openUrl)}" target="_blank" rel="noopener noreferrer" class="subtle-btn" style="text-decoration:none;display:inline-flex;align-items:center;">打开远端地址重新授权 ↗</a>
          ${issue.canSetToken ? '<button type="button" class="subtle-btn" id="ha-remote-auth-save-btn">保存令牌并重试</button>' : ''}
          <button type="button" class="send-btn" id="ha-remote-auth-retry-btn">立即重试刷新</button>
        </div>
      </div>
    </div>
  `;

  modal.addEventListener('click', (e) => {
    if (e.target.closest('[data-close-remote-auth]')) {
      closeRemoteAuthModal({ suppressMs: 60_000 });
    }
  });
  modal.querySelector('#ha-remote-auth-retry-btn')?.addEventListener('click', () => {
    closeRemoteAuthModal();
    if (modalRuntime.onRetry) void modalRuntime.onRetry();
  });
  modal.querySelector('#ha-remote-auth-save-btn')?.addEventListener('click', () => {
    const val = String(modal.querySelector('#ha-remote-auth-token-input')?.value || '').trim();
    closeRemoteAuthModal();
    if (modalRuntime.onSaveToken) void modalRuntime.onSaveToken(val);
    else if (modalRuntime.onRetry) void modalRuntime.onRetry();
  });

  document.body.appendChild(modal);
  return issue;
}
