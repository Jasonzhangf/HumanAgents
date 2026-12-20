/**
 * Components layer: sole owner of the cluster/settings tab rendering and node controls.
 * Exports createClusterTab for the settings modal composition path.
 */

import { apiClient } from '../../api/client.js';
import { esc } from '../../operators/task-tree.js';
import { resolveQrSessionMeta } from '../../operators/op-table.js';

export function createClusterTab(shared, { renderModal, onChanged }) {
  const renderAccountBody = async () => {
    const [statusRes, machinesRes, clusterRes, routeRes] = await Promise.all([
      apiClient.getZTermStatus().catch(() => null),
      apiClient.getZTermMachines().catch(() => null),
      apiClient.getClusterStatus().catch(() => null),
      apiClient.getConnectionRouteStatus().catch(() => null),
    ]);
    const routePolicy = routeRes?.policy || {
      defaultMode: 'auto',
      manualTransport: '',
      allowManualFallback: false,
      udpPunchEnabled: true,
      stunServers: ['stun.cloudflare.com:3478', 'stun.l.google.com:19302'],
      directConnectTimeoutMs: 1500,
      probeIntervalSecs: 30,
      nodes: {},
    };
    const routeLocal = routeRes?.local || {};
    const routeNodePlans = new Map(
      (Array.isArray(routeRes?.nodes) ? routeRes.nodes : []).map((n) => [n.nodeId, n]),
    );
    const formatRouteLabel = (kind) => {
      switch (kind) {
        case 'lan': return 'LAN';
        case 'tailscale': return 'Tailscale';
        case 'udp_punch': return 'UDP 打洞';
        case 'relay': return 'Relay';
        default: return '未探测';
      }
    };
    const daemonOk = Boolean(statusRes?.daemonAvailable || machinesRes?.daemonAvailable);
    const loggedIn = Boolean(machinesRes?.loggedIn || statusRes?.loggedIn);
    const username = machinesRes?.user?.username || statusRes?.auth?.user?.username || '';
    const localDeviceId = machinesRes?.localDeviceId || statusRes?.deviceId || clusterRes?.localNodeId || 'local';
    const appsCount = statusRes?.health?.appsCount ?? 0;
    const cliAuthReady = Boolean(machinesRes?.cliAuthReady ?? statusRes?.cliAuthReady);
    const allMachines = Array.isArray(machinesRes?.machines) ? machinesRes.machines : [];
    const onlineExecMachines = allMachines.filter((m) => m.online && m.ztermExecAvailable !== false);
    const roleLabel = clusterRes?.role === 'local_president' ? '本地节点' : '全局主节点';

    if (!shared.ztermExecDevice && onlineExecMachines.length > 0) {
      shared.ztermExecDevice = onlineExecMachines[0].deviceId;
    }

    const machinesHtml = allMachines.length > 0
      ? allMachines.map((m) => {
          const isHa = Boolean(m.hasHumanAgent);
          const roleTag = isHa ? 'HumanAgent + ZTerm' : 'ZTerm 远程执行';
          const shellTag = m.shellKind === 'powershell' ? 'PowerShell' : 'POSIX';
          const stText = m.online ? `在线 · ${roleTag} · ${shellTag}` : `离线 · ${roleTag}`;
          const dotCls = m.online ? 'ok' : 'off';
          const projCount = Array.isArray(m.projects) ? m.projects.length : 0;
          const ipLabel = m.lanIp || m.tailscaleIp || '';
          const plan = routeNodePlans.get(m.deviceId);
          const sel = plan?.selected || null;
          const ov = routePolicy.nodes?.[m.deviceId] || null;
          const activeLabel = sel
            ? `${formatRouteLabel(sel.kind)}${Number.isFinite(sel.health?.rttMs) ? ` ${sel.health.rttMs}ms` : ''}`
            : (plan?.effectiveMode === 'manual' ? `手动 ${formatRouteLabel(plan.pinnedTransport)}` : '');
          const nodeModeVal = ov?.mode === 'manual' && ov?.pinnedTransport
            ? ov.pinnedTransport
            : (ov?.mode === 'auto' ? 'auto_node' : 'global');
          const routeControls = isHa && !m.isLocal
            ? `<select class="ws-modal-input" data-route-node-select="${esc(m.deviceId)}" style="width:118px;font-size:11px;padding:2px 6px;">
                <option value="global" ${nodeModeVal === 'global' ? 'selected' : ''}>跟随全局</option>
                <option value="auto_node" ${nodeModeVal === 'auto_node' ? 'selected' : ''}>自动选路</option>
                <option value="lan" ${nodeModeVal === 'lan' ? 'selected' : ''}>仅 LAN</option>
                <option value="tailscale" ${nodeModeVal === 'tailscale' ? 'selected' : ''}>仅 Tailscale</option>
                <option value="udp_punch" ${nodeModeVal === 'udp_punch' ? 'selected' : ''}>仅 UDP 打洞</option>
                <option value="relay" ${nodeModeVal === 'relay' ? 'selected' : ''}>仅 Relay</option>
              </select>
              <button type="button" class="subtle-btn" data-route-probe-node="${esc(m.deviceId)}" style="font-size:11px;padding:2px 8px;">探测</button>`
            : '';
          const quickBtn = m.online
            ? `<button type="button" class="subtle-btn" data-zterm-pick-device="${esc(m.deviceId)}" style="font-size:11px;padding:2px 8px;">一键执行</button>`
            : '';
          return `<div class="acct-machine-row" style="gap:8px;flex-wrap:wrap;">
            <div class="acct-machine-main" style="min-width:0;flex:1;">
              <span class="acct-dot ${dotCls}"></span>
              <strong>${esc(m.deviceName || m.deviceId)}</strong>
              ${m.isLocal ? '<span class="subtle-btn" style="font-size:10px;padding:0 5px;">本机</span>' : ''}
              ${activeLabel ? `<span class="subtle-btn" style="font-size:10px;padding:0 6px;color:#38bdf8;">${esc(activeLabel)}</span>` : ''}
              ${ipLabel ? `<span class="muted" style="font-size:10.5px;">${esc(ipLabel)}</span>` : ''}
            </div>
            <span class="muted" style="font-size:11px;white-space:nowrap;">${esc(stText)}${projCount > 0 ? ` · ${projCount} 项目` : ''}</span>
            ${routeControls}
            ${quickBtn}
          </div>`;
        }).join('')
      : '<div class="muted" style="font-size:12px;">暂无已发现机器</div>';

    const cliBadge = cliAuthReady
      ? '<span style="color:#4ade80;font-size:11px;">CLI 登录态已就绪</span>'
      : '<span style="color:#fbbf24;font-size:11px;">CLI 未登录（重新登录后自动同步或运行 zterm login --from-config）</span>';

    const runnerHtml = loggedIn && onlineExecMachines.length > 0
      ? `<div class="acct-section-head" style="margin-top:12px;">
          <span>远端一键执行（ZTerm）</span>
          ${cliBadge}
        </div>
        <form id="acct-zterm-exec-form" class="ws-modal-form" style="padding:10px;border:1px solid rgba(255,255,255,0.1);border-radius:8px;gap:8px;">
          <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;">
            <select id="acct-zterm-device" class="ws-modal-input" style="min-width:170px;flex:1;">
              ${onlineExecMachines.map((m) => `<option value="${esc(m.deviceId)}" ${m.deviceId === shared.ztermExecDevice ? 'selected' : ''}>${esc(m.deviceName || m.deviceId)} (${esc(m.shellKind === 'powershell' ? 'PowerShell' : 'POSIX')}${m.hasHumanAgent ? ' · HA' : ''})</option>`).join('')}
            </select>
            <input type="text" id="acct-zterm-session" class="ws-modal-input" style="width:120px;" placeholder="session (main)" value="${esc(shared.ztermExecSession || '')}" />
            <input type="text" id="acct-zterm-cwd" class="ws-modal-input" style="width:150px;" placeholder="cwd (可选)" value="${esc(shared.ztermExecCwd || '')}" />
          </div>
          <div style="display:flex;gap:8px;align-items:center;">
            <input type="text" id="acct-zterm-cmd" class="ws-modal-input" style="flex:1;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;" placeholder="输入要在远端执行的命令（如 uname -a）" value="${esc(shared.ztermExecCmd || '')}" required />
            <button type="submit" class="send-btn" id="acct-zterm-run-btn" style="white-space:nowrap;">执行</button>
          </div>
          <label style="display:inline-flex;align-items:center;gap:6px;font-size:11.5px;" class="muted">
            <input type="checkbox" id="acct-zterm-sudo" ${shared.ztermExecSudo ? 'checked' : ''} />
            <span>使用本地保险箱 sudo 提权（仅 POSIX 节点）</span>
          </label>
          <div id="acct-zterm-exec-meta" class="muted" style="font-size:11px;">${esc(shared.ztermExecMeta || '')}</div>
          <pre id="acct-zterm-exec-out" class="${shared.ztermExecOutput ? '' : 'hidden'}" style="margin:0;padding:8px 10px;border-radius:6px;background:rgba(0,0,0,0.32);font-size:11.5px;line-height:1.45;max-height:220px;overflow:auto;white-space:pre-wrap;word-break:break-word;">${esc(shared.ztermExecOutput || '')}</pre>
        </form>`
      : '';

    const authSectionHtml = !daemonOk
      ? `<div class="modal-error">未检测到本机运行中的 zterm-daemon（~/.zterm/daemon-runtime.json 缺失）。请先启动 zterm-daemon。</div>`
      : (loggedIn
        ? `<div class="acct-signed-card">
            <div>
              <div style="font-size:13px;font-weight:600;color:#4ade80;">● 已登录账号：${esc(username || '已认证')} · ${esc(roleLabel)}</div>
              <div class="muted" style="font-size:11px;margin-top:2px;">本机节点：${esc(localDeviceId)} · Daemon 注册应用数：${appsCount} · ${cliBadge}</div>
            </div>
            <button type="button" class="subtle-btn" id="acct-logout-btn">退出登录</button>
          </div>`
        : `<form id="acct-login-form" class="ws-modal-form" style="padding:0;">
            <div class="muted" style="font-size:11.5px;">使用统一 ZTerm 账号登录，同账号下所有机器的 HumanAgent 将自动互通。</div>
            <label class="ws-modal-field">
              <span>Relay 地址（可选，留空使用本机默认配置）</span>
              <input type="text" id="acct-relay" class="ws-modal-input" placeholder="例如：https://relay.example.com" />
            </label>
            <label class="ws-modal-field">
              <span>用户名</span>
              <input type="text" id="acct-user" class="ws-modal-input" placeholder="输入 ZTerm 账号用户名" required />
            </label>
            <label class="ws-modal-field">
              <span>密码</span>
              <input type="password" id="acct-pass" class="ws-modal-input" placeholder="输入密码" required />
            </label>
            <div id="acct-error" class="modal-error hidden"></div>
            <div class="ws-modal-footer">
              <button type="submit" class="send-btn" id="acct-login-submit">登录账号</button>
            </div>
          </form>`);

    const routePolicyHtml = `
      <div class="acct-section-head" style="margin-top:12px;">
        <span>连接选路策略（LAN → Tailscale → UDP 打洞 → Relay）</span>
        <button type="button" class="subtle-btn" id="route-probe-all-btn">全部探测</button>
      </div>
      <form id="acct-route-policy-form" class="ws-modal-form" style="padding:10px;border:1px solid rgba(255,255,255,0.1);border-radius:8px;gap:8px;">
        <div class="muted" style="font-size:11px;">
          本机网络：LAN ${esc(routeLocal.lanUrl || '未检测')} · Tailscale ${esc(routeLocal.tailscaleUrl || '未检测')} · UDP 端口 ${esc(routeLocal.udpPort || '待启动')}
        </div>
        <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center;">
          <select id="route-default-mode" class="ws-modal-input" style="min-width:190px;flex:1;">
            <option value="auto" ${routePolicy.defaultMode !== 'manual' ? 'selected' : ''}>自动选路（LAN → Tailscale → UDP → Relay）</option>
            <option value="manual" ${routePolicy.defaultMode === 'manual' ? 'selected' : ''}>手动指定传输方式</option>
          </select>
          <select id="route-manual-transport" class="ws-modal-input" style="width:140px;">
            <option value="lan" ${routePolicy.manualTransport === 'lan' ? 'selected' : ''}>LAN 直连</option>
            <option value="tailscale" ${routePolicy.manualTransport === 'tailscale' ? 'selected' : ''}>Tailscale</option>
            <option value="udp_punch" ${routePolicy.manualTransport === 'udp_punch' ? 'selected' : ''}>UDP 打洞</option>
            <option value="relay" ${routePolicy.manualTransport === 'relay' ? 'selected' : ''}>Relay 中继</option>
          </select>
          <input type="number" id="route-connect-timeout" class="ws-modal-input" style="width:110px;" min="300" max="15000" step="100" value="${esc(routePolicy.directConnectTimeoutMs || 1500)}" title="直连超时 (ms)" />
        </div>
        <div style="display:flex;gap:14px;flex-wrap:wrap;align-items:center;font-size:11.5px;" class="muted">
          <label style="display:inline-flex;align-items:center;gap:6px;">
            <input type="checkbox" id="route-udp-enabled" ${routePolicy.udpPunchEnabled !== false ? 'checked' : ''} />
            <span>启用 UDP 打洞</span>
          </label>
          <label style="display:inline-flex;align-items:center;gap:6px;">
            <input type="checkbox" id="route-allow-fallback" ${routePolicy.allowManualFallback ? 'checked' : ''} />
            <span>手动模式失败时允许自动回退</span>
          </label>
        </div>
        <div style="display:flex;gap:8px;align-items:center;">
          <input type="text" id="route-stun-servers" class="ws-modal-input" style="flex:1;font-size:11.5px;" placeholder="STUN 服务器（逗号分隔）" value="${esc((routePolicy.stunServers || []).join(', '))}" />
          <button type="submit" class="send-btn" id="route-policy-save-btn">保存策略</button>
        </div>
        <div id="route-policy-meta" class="muted" style="font-size:11px;">${esc(shared.routePolicyMeta || '')}</div>
      </form>
    `;

    return {
      bodyHtml: `
        ${authSectionHtml}
        ${routePolicyHtml}
        <div class="acct-section-head">
          <span>同账号机器列表（${allMachines.length}）</span>
          <button type="button" class="subtle-btn" id="acct-refresh-btn">刷新</button>
        </div>
        <div class="acct-machines-list">${machinesHtml}</div>
        ${runnerHtml}
      `,
    };
  };

  const renderQqbotBody = async () => {
    const st = await apiClient.getQqbotStatus().catch((e) => ({ ok: false, error: e?.message || String(e) }));
    const qr = st?.qrSession || null;
    const qrWaiting = resolveQrSessionMeta(qr).waitingScan && qr?.qrDataUrl;
    const bots = Array.isArray(st?.bots) ? st.bots : [];
    const activeBotLabel = st?.botName
      ? `${st.botName} (${st.appIdMasked || ''})`
      : (st?.hasCredentials ? `已配对 (${st.appIdMasked || ''})` : '未配对');
    const avatarHtml = st?.botAvatar
      ? `<img src="${esc(st.botAvatar)}" alt="" style="width:20px;height:20px;border-radius:50%;vertical-align:middle;margin-right:6px;" />`
      : '';
    const botSelectorHtml = bots.length > 0
      ? `
        <div class="acct-machine-row" style="gap:8px;flex-wrap:wrap;">
          <span>选择绑定机器人（共 ${bots.length} 个）</span>
          <span style="display:inline-flex;align-items:center;gap:6px;">
            <select id="qqbot-bot-select" class="ws-input" style="min-width:210px;padding:4px 8px;font-size:12px;">
              ${bots.map((b) => `<option value="${esc(b.appId)}" ${b.isActive ? 'selected' : ''}>${esc(b.botName)} (${esc(b.appIdMasked)})${b.isActive ? ' · 当前' : ''}</option>`).join('')}
            </select>
            <button type="button" class="subtle-btn" id="qqbot-bot-switch-btn">切换绑定</button>
            <button type="button" class="subtle-btn" id="qqbot-bot-remove-btn" style="color:#f87171;">移除</button>
          </span>
        </div>
      `
      : '';
    const bodyHtml = `
      <div class="muted" style="font-size:12px;line-height:1.5;">
        原生集成官方 QQ Bot 双向通道（无需 Collab）：支持手机 QQ 扫码绑定多个机器人并自由切换、配对码绑定、30 秒文字/图片合并收发，消息直达全局 CEO。
      </div>
      ${shared.feedbackText ? `<div class="perm-feedback-box" style="padding:8px 10px;border-radius:8px;background:rgba(56,189,248,0.12);font-size:12px;">${esc(shared.feedbackText)}</div>` : ''}
      <div class="acct-machines-list">
        <div class="acct-machine-row"><span>官方 SDK 状态</span><strong>${st?.sdkInstalled ? '已就绪' : '未安装'}</strong></div>
        <div class="acct-machine-row"><span>当前机器人</span><strong style="display:inline-flex;align-items:center;">${avatarHtml}${esc(activeBotLabel)}</strong></div>
        ${botSelectorHtml}
        <div class="acct-machine-row"><span>绑定 QQ 对象</span><strong>${st?.targetBound ? `已绑定 (${esc(st.targetMasked || '')})` : '未绑定'}</strong></div>
        <div class="acct-machine-row"><span>网关实时状态</span><strong style="color:${st?.gatewayConnected ? '#34d399' : '#fbbf24'};">${st?.gatewayConnected ? `在线 (PID ${esc(st.gatewayPid)})` : esc(st?.gatewayEvent || '未连接')}</strong></div>
      </div>
      <div style="display:flex;gap:8px;flex-wrap:wrap;margin-top:6px;">
        <button type="button" class="send-btn" id="qqbot-qr-start-btn">${qrWaiting ? '刷新扫码二维码' : (bots.length > 0 ? '扫码新增/绑定机器人' : '手机 QQ 扫码配对')}</button>
        ${qrWaiting ? '<button type="button" class="subtle-btn" id="qqbot-qr-cancel-btn">取消扫码</button>' : ''}
        <button type="button" class="subtle-btn" id="qqbot-pair-code-btn">生成配对码</button>
        <button type="button" class="subtle-btn" id="qqbot-gw-start-btn">${st?.gatewayConnected ? '重启网关' : '启动网关'}</button>
        ${st?.gatewayConnected ? '<button type="button" class="subtle-btn" id="qqbot-gw-stop-btn">停止网关</button>' : ''}
      </div>
      ${st?.pairingActive && st?.pairingCode ? `
        <div style="padding:10px 12px;border:1px solid rgba(56,189,248,0.35);border-radius:8px;background:rgba(56,189,248,0.08);font-size:12.5px;">
          当前配对码：<strong>${esc(st.pairingCode)}</strong>（请在手机 QQ 私聊机器人发送此配对码完成绑定）
        </div>
      ` : ''}
      ${qrWaiting ? `
        <div style="display:flex;flex-direction:column;align-items:center;gap:8px;padding:12px;border:1px solid rgba(255,255,255,0.12);border-radius:10px;background:rgba(0,0,0,0.22);">
          <img src="${esc(qr.qrDataUrl)}" alt="QQ Bot QR" style="width:220px;height:220px;border-radius:8px;background:#fff;padding:6px;" />
          <div class="muted" style="font-size:12px;">请使用手机 QQ 扫描上方二维码完成机器人绑定，扫码成功后将自动保存凭据并启动网关。</div>
        </div>
      ` : ''}
      ${st?.hasCredentials && st?.targetBound ? `
        <div style="display:flex;gap:8px;margin-top:6px;">
          <input id="qqbot-test-input" class="ws-input" style="flex:1;" placeholder="输入测试消息发送到已绑定 QQ（自动带 [CEO] 前缀）..." />
          <button type="button" class="subtle-btn" id="qqbot-test-send-btn">发送测试</button>
        </div>
      ` : ''}
    `;
    return { bodyHtml, qqStatus: st };
  };


  const bindAccount = (result) => {
      document.getElementById('acct-refresh-btn')?.addEventListener('click', () => { void renderModal(null); });
      document.getElementById('route-probe-all-btn')?.addEventListener('click', async () => {
        const metaEl = document.getElementById('route-policy-meta');
        if (metaEl) metaEl.textContent = '正在探测全部节点连接路径…';
        try {
          await apiClient.probeConnectionRoute({ includeUdpPunch: true });
          shared.routePolicyMeta = '全部节点探测完成';
          await renderModal(null);
        } catch (e) {
          shared.routePolicyMeta = `探测失败：${e?.message || e}`;
          if (metaEl) metaEl.textContent = shared.routePolicyMeta;
        }
      });
      document.getElementById('acct-route-policy-form')?.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        const defaultMode = document.getElementById('route-default-mode')?.value || 'auto';
        const manualTransport = document.getElementById('route-manual-transport')?.value || 'lan';
        const directConnectTimeoutMs = Number(document.getElementById('route-connect-timeout')?.value || 1500);
        const udpPunchEnabled = Boolean(document.getElementById('route-udp-enabled')?.checked);
        const allowManualFallback = Boolean(document.getElementById('route-allow-fallback')?.checked);
        const stunServers = String(document.getElementById('route-stun-servers')?.value || '')
          .split(',')
          .map((s) => s.trim())
          .filter(Boolean);
        const metaEl = document.getElementById('route-policy-meta');
        try {
          await apiClient.updateConnectionRoutePolicy({
            defaultMode,
            manualTransport,
            directConnectTimeoutMs,
            udpPunchEnabled,
            allowManualFallback,
            ...(stunServers.length > 0 ? { stunServers } : {}),
          });
          shared.routePolicyMeta = '连接选路策略已保存';
          await renderModal(null);
        } catch (e) {
          shared.routePolicyMeta = `保存失败：${e?.message || e}`;
          if (metaEl) metaEl.textContent = shared.routePolicyMeta;
        }
      });
      document.querySelectorAll('[data-route-node-select]').forEach((sel) => {
        sel.addEventListener('change', async () => {
          const nodeId = sel.getAttribute('data-route-node-select') || '';
          const val = sel.value;
          if (!nodeId) return;
          try {
            if (val === 'global') {
              await apiClient.updateConnectionRoutePolicy({ nodeId, clearNodeOverride: true });
            } else if (val === 'auto_node') {
              await apiClient.updateConnectionRoutePolicy({ nodeId, nodeOverride: { mode: 'auto' } });
            } else {
              await apiClient.updateConnectionRoutePolicy({
                nodeId,
                nodeOverride: { mode: 'manual', pinnedTransport: val },
              });
            }
            shared.routePolicyMeta = `已更新节点 ${nodeId} 选路策略`;
            await renderModal(null);
          } catch (e) {
            shared.routePolicyMeta = `更新节点策略失败：${e?.message || e}`;
            await renderModal(null);
          }
        });
      });
      document.querySelectorAll('[data-route-probe-node]').forEach((btn) => {
        btn.addEventListener('click', async () => {
          const nodeId = btn.getAttribute('data-route-probe-node') || '';
          if (!nodeId) return;
          btn.disabled = true;
          btn.textContent = '探测中…';
          try {
            await apiClient.probeConnectionRoute({ nodeId, includeUdpPunch: true });
            shared.routePolicyMeta = `节点 ${nodeId} 探测完成`;
            await renderModal(null);
          } catch (e) {
            shared.routePolicyMeta = `节点 ${nodeId} 探测失败：${e?.message || e}`;
            await renderModal(null);
          }
        });
      });
      document.getElementById('acct-logout-btn')?.addEventListener('click', async () => {
        try {
          await apiClient.ztermLogout();
          await renderModal(null);
          if (onChanged) await onChanged();
        } catch { /* ignore */ }
      });
      document.getElementById('acct-login-form')?.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        const errEl = document.getElementById('acct-error');
        const btn = document.getElementById('acct-login-submit');
        const relayBaseUrl = (document.getElementById('acct-relay')?.value || '').trim();
        const user = (document.getElementById('acct-user')?.value || '').trim();
        const pass = (document.getElementById('acct-pass')?.value || '');
        if (!user || !pass) return;
        if (btn) { btn.disabled = true; btn.textContent = '登录中…'; }
        try {
          await apiClient.ztermLogin({ relayBaseUrl: relayBaseUrl || undefined, username: user, password: pass });
          await renderModal(null);
          if (onChanged) await onChanged();
        } catch (e) {
          if (errEl) {
            errEl.textContent = e?.message || '登录失败';
            errEl.classList.remove('hidden');
          }
          if (btn) { btn.disabled = false; btn.textContent = '登录账号'; }
        }
      });
      document.querySelectorAll('[data-zterm-pick-device]').forEach((btn) => {
        btn.addEventListener('click', () => {
          const devId = btn.getAttribute('data-zterm-pick-device') || '';
          shared.ztermExecDevice = devId;
          const sel = document.getElementById('acct-zterm-device');
          if (sel) sel.value = devId;
          const cmdEl = document.getElementById('acct-zterm-cmd');
          if (cmdEl) cmdEl.focus();
        });
      });
      document.getElementById('acct-zterm-exec-form')?.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        const device = (document.getElementById('acct-zterm-device')?.value || '').trim();
        const session = (document.getElementById('acct-zterm-session')?.value || '').trim();
        const cwd = (document.getElementById('acct-zterm-cwd')?.value || '').trim();
        const command = (document.getElementById('acct-zterm-cmd')?.value || '').trim();
        const useSudo = Boolean(document.getElementById('acct-zterm-sudo')?.checked);
        const runBtn = document.getElementById('acct-zterm-run-btn');
        const metaEl = document.getElementById('acct-zterm-exec-meta');
        const outEl = document.getElementById('acct-zterm-exec-out');
        if (!device || !command) return;
        shared.ztermExecDevice = device;
        shared.ztermExecSession = session;
        shared.ztermExecCwd = cwd;
        shared.ztermExecCmd = command;
        shared.ztermExecSudo = useSudo;
        if (runBtn) { runBtn.disabled = true; runBtn.textContent = '执行中…'; }
        if (metaEl) metaEl.textContent = `正在 ${device} 执行…`;
        try {
          const res = await apiClient.ztermExec({
            device,
            command,
            ...(session ? { session } : {}),
            ...(cwd ? { cwd } : {}),
            ...(useSudo ? { useSudo: true } : {}),
          });
          const meta = `${res?.ok ? '成功' : '失败'} · exit=${res?.exitCode ?? '-'} · session=${res?.session || 'main'} · ${res?.durationMs ?? 0}ms${res?.timedOut ? ' · 超时' : ''}`;
          const parts = [];
          if (res?.stdout) parts.push(res.stdout);
          if (res?.stderr) parts.push(`[stderr]\n${res.stderr}`);
          const text = parts.join('\n') || res?.message || '(无输出)';
          shared.ztermExecMeta = meta;
          shared.ztermExecOutput = text;
          if (metaEl) metaEl.textContent = meta;
          if (outEl) {
            outEl.textContent = text;
            outEl.classList.remove('hidden');
          }
        } catch (e) {
          const errText = e?.message || String(e);
          shared.ztermExecMeta = `请求失败`;
          shared.ztermExecOutput = errText;
          if (metaEl) metaEl.textContent = '请求失败';
          if (outEl) {
            outEl.textContent = errText;
            outEl.classList.remove('hidden');
          }
        } finally {
          if (runBtn) { runBtn.disabled = false; runBtn.textContent = '执行'; }
        }
      });
  };
  const bindQqbot = (result) => {
      document.getElementById('qqbot-bot-switch-btn')?.addEventListener('click', async () => {
        const sel = document.getElementById('qqbot-bot-select');
        const appId = sel?.value;
        if (!appId) return;
        shared.feedbackText = '正在切换绑定机器人并重启网关...';
        await renderModal(null);
        try {
          const res = await apiClient.selectQqbot(appId);
          const name = res?.selected?.botName || res?.status?.botName || appId;
          shared.feedbackText = res?.ok ? `已切换到机器人：${name}` : `切换失败：${res?.error || ''}`;
        } catch (err) {
          shared.feedbackText = `切换失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
      document.getElementById('qqbot-bot-remove-btn')?.addEventListener('click', async () => {
        const sel = document.getElementById('qqbot-bot-select');
        const appId = sel?.value;
        if (!appId) return;
        if (!window.confirm('确认移除所选 QQ 机器人凭据？')) return;
        try {
          const res = await apiClient.removeQqbot(appId);
          shared.feedbackText = res?.ok ? '已移除所选机器人。' : `移除失败：${res?.error || ''}`;
        } catch (err) {
          shared.feedbackText = `移除失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
      document.getElementById('qqbot-qr-start-btn')?.addEventListener('click', async () => {
        shared.feedbackText = '正在向腾讯官方接口申请配对二维码...';
        await renderModal(null);
        try {
          const res = await apiClient.startQqbotQr();
          shared.feedbackText = res?.ok ? '二维码已生成，请使用手机 QQ 扫码。' : `生成失败：${res?.error || '未知错误'}`;
        } catch (err) {
          shared.feedbackText = `扫码配对启动失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
      document.getElementById('qqbot-qr-cancel-btn')?.addEventListener('click', async () => {
        await apiClient.cancelQqbotQr().catch(() => null);
        shared.feedbackText = '已取消扫码配对。';
        await renderModal(null);
      });
      document.getElementById('qqbot-pair-code-btn')?.addEventListener('click', async () => {
        try {
          const res = await apiClient.generateQqbotPairCode();
          shared.feedbackText = res?.ok ? `配对码已生成：${res.code}（请在 QQ 私聊发送给机器人）` : `生成失败：${res?.error || ''}`;
        } catch (err) {
          shared.feedbackText = `生成配对码失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
      document.getElementById('qqbot-gw-start-btn')?.addEventListener('click', async () => {
        shared.feedbackText = '正在启动 QQ Bot 网关...';
        await renderModal(null);
        try {
          const res = await apiClient.startQqbotGateway();
          shared.feedbackText = res?.ok ? 'QQ Bot 网关已启动并尝试连接。' : `启动失败：${res?.error || ''}`;
        } catch (err) {
          shared.feedbackText = `启动网关失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
      document.getElementById('qqbot-gw-stop-btn')?.addEventListener('click', async () => {
        await apiClient.stopQqbotGateway().catch(() => null);
        shared.feedbackText = 'QQ Bot 网关已停止。';
        await renderModal(null);
      });
      document.getElementById('qqbot-test-send-btn')?.addEventListener('click', async () => {
        const inp = document.getElementById('qqbot-test-input');
        const txt = (inp?.value || '').trim() || 'HumanAgent CEO QQ Bot 通道连通性测试成功。';
        try {
          const res = await apiClient.sendQqbotMessage({ text: txt.startsWith('[CEO]') ? txt : `[CEO] ${txt}` });
          shared.feedbackText = res?.ok ? `发送成功（messageId=${res.messageId || 'ok'}）` : `发送失败：${res?.error || ''}`;
        } catch (err) {
          shared.feedbackText = `发送失败：${err?.message || err}`;
        }
        await renderModal(null);
      });
      if (resolveQrSessionMeta(result?.qqStatus?.qrSession).polling) {
        shared.permPollTimer = setInterval(async () => {
          if (shared.activeTab !== 'qqbot') return;
          const fresh = await apiClient.getQqbotStatus().catch(() => null);
          const freshQrMeta = resolveQrSessionMeta(fresh?.qrSession);
          if (freshQrMeta.scanned) {
            shared.feedbackText = '手机 QQ 扫码配对成功！正在自动启动网关...';
            await apiClient.startQqbotGateway().catch(() => null);
            await renderModal(null);
          } else if (freshQrMeta.failed) {
            shared.feedbackText = `扫码失败：${fresh.qrSession.error || '未知错误'}`;
            await renderModal(null);
          }
        }, 2500);
      }
  };
  return { renderAccountBody, renderQqbotBody, bindAccount, bindQqbot };
}
