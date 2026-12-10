/**
 * Components layer: sole owner of the cluster/settings tab rendering and node controls.
 * Exports createClusterTab for the settings modal composition path.
 */

import { apiClient } from '../../api/client.js';
import { esc } from '../../operators/task-tree.js';
import { resolveQrSessionMeta } from '../../operators/op-table.js';

export function createClusterTab(shared, { renderModal, onChanged }) {
  const renderAccountBody = async () => {
    const [statusRes, machinesRes, clusterRes] = await Promise.all([
      apiClient.getZTermStatus().catch(() => null),
      apiClient.getZTermMachines().catch(() => null),
      apiClient.getClusterStatus().catch(() => null),
    ]);
    const daemonOk = Boolean(statusRes?.daemonAvailable || machinesRes?.daemonAvailable);
    const loggedIn = Boolean(machinesRes?.loggedIn || statusRes?.loggedIn);
    const username = machinesRes?.user?.username || statusRes?.auth?.user?.username || '';
    const localDeviceId = machinesRes?.localDeviceId || statusRes?.deviceId || clusterRes?.localNodeId || 'local';
    const appsCount = statusRes?.health?.appsCount ?? 0;
    const machines = (Array.isArray(machinesRes?.machines) ? machinesRes.machines : []).filter((m) => m.hasHumanAgent);
    const roleLabel = clusterRes?.role === 'local_president' ? '本地节点' : '全局主节点';

    const machinesHtml = machines.length > 0
      ? machines.map((m) => {
          const stText = m.online ? '在线 · HumanAgent 已就绪' : '离线';
          const dotCls = m.online ? 'ok' : 'off';
          const projCount = Array.isArray(m.projects) ? m.projects.length : 0;
          return `<div class="acct-machine-row">
            <div class="acct-machine-main">
              <span class="acct-dot ${dotCls}"></span>
              <strong>${esc(m.deviceName || m.deviceId)}</strong>
              ${m.isLocal ? '<span class="subtle-btn" style="font-size:10px;padding:0 5px;">本机</span>' : ''}
            </div>
            <span class="muted" style="font-size:11px;">${esc(stText)}${projCount > 0 ? ` · ${projCount} 项目` : ''}</span>
          </div>`;
        }).join('')
      : '<div class="muted" style="font-size:12px;">暂无已发现机器</div>';

    const authSectionHtml = !daemonOk
      ? `<div class="modal-error">未检测到本机运行中的 zterm-daemon（~/.zterm/daemon-runtime.json 缺失）。请先启动 zterm-daemon。</div>`
      : (loggedIn
        ? `<div class="acct-signed-card">
            <div>
              <div style="font-size:13px;font-weight:600;color:#4ade80;">● 已登录账号：${esc(username || '已认证')} · ${esc(roleLabel)}</div>
              <div class="muted" style="font-size:11px;margin-top:2px;">本机节点：${esc(localDeviceId)} · Daemon 注册应用数：${appsCount}</div>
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

    return {
      bodyHtml: `
        ${authSectionHtml}
        <div class="acct-section-head">
          <span>同账号机器列表（${machines.length}）</span>
          <button type="button" class="subtle-btn" id="acct-refresh-btn">刷新</button>
        </div>
        <div class="acct-machines-list">${machinesHtml}</div>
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
