/**
 * Global startup restart-storm inference gate modal component.
 * Renders and resolves the single global pause/resume confirmation dialog via apiClient.
 */

import { apiClient } from '../api/client.js';

export function syncStartupGateModal(gate, { onResolved } = {}) {
  const existing = document.getElementById('startup-gate-modal');
  if (!gate || !gate.paused) {
    if (existing) existing.remove();
    return;
  }
  const reasonText = gate.reason
    || `检测到 ${gate.windowMinutes || 5} 分钟内连续重启 ${gate.recentRestarts || 10} 次，为防止重启风暴已暂停自动推理。是否继续推理？`;
  const pendingCount = Array.isArray(gate.pendingTaskIds) ? gate.pendingTaskIds.length : 0;
  if (existing) {
    const descEl = existing.querySelector('.startup-gate-desc');
    if (descEl && descEl.textContent !== reasonText) descEl.textContent = reasonText;
    return;
  }
  const overlay = document.createElement('div');
  overlay.id = 'startup-gate-modal';
  overlay.className = 'modal-overlay';
  overlay.style.cssText = 'position:fixed;inset:0;z-index:9999;background:rgba(0,0,0,0.68);display:flex;align-items:center;justify-content:center;padding:16px;';
  overlay.innerHTML = `
    <div class="ws-modal-dialog" style="max-width:480px;width:100%;padding:20px;gap:14px;">
      <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;">
        <h3 style="margin:0;font-size:16px;color:#fbbf24;">检测到频繁重启 · 是否继续推理？</h3>
        <span class="inbox-count-pill">待恢复 ${pendingCount} 项</span>
      </div>
      <div class="startup-gate-desc" style="font-size:13.5px;line-height:1.6;color:var(--text);"></div>
      <div class="startup-gate-err" style="display:none;font-size:12px;color:#f87171;"></div>
      <div style="display:flex;justify-content:flex-end;gap:10px;margin-top:4px;">
        <button type="button" class="subtle-btn" data-startup-gate-choice="pause">暂不推理（保持空闲）</button>
        <button type="button" class="send-btn" data-startup-gate-choice="resume">继续推理</button>
      </div>
    </div>
  `;
  overlay.querySelector('.startup-gate-desc').textContent = reasonText;
  overlay.addEventListener('click', async (ev) => {
    const btn = ev.target.closest('button[data-startup-gate-choice]');
    if (!btn) return;
    const allow = btn.getAttribute('data-startup-gate-choice') === 'resume';
    const pauseBtn = overlay.querySelector('button[data-startup-gate-choice="pause"]');
    const resumeBtn = overlay.querySelector('button[data-startup-gate-choice="resume"]');
    const errEl = overlay.querySelector('.startup-gate-err');
    if (errEl) {
      errEl.style.display = 'none';
      errEl.textContent = '';
    }
    for (const b of overlay.querySelectorAll('button')) b.disabled = true;
    btn.textContent = allow ? '正在恢复推理...' : '保持空闲中...';
    try {
      await apiClient.resolveStartupGate(allow);
      overlay.remove();
      onResolved?.();
    } catch (err) {
      const latest = await apiClient.getStartupGate().catch(() => null);
      if (latest && latest.gate && !latest.gate.paused) {
        overlay.remove();
        onResolved?.();
        return;
      }
      if (pauseBtn) { pauseBtn.disabled = false; pauseBtn.textContent = '暂不推理（保持空闲）'; }
      if (resumeBtn) { resumeBtn.disabled = false; resumeBtn.textContent = '继续推理'; }
      if (errEl) {
        errEl.textContent = `恢复请求超时或失败：${err?.message || err}，请重试。`;
        errEl.style.display = 'block';
      }
    }
  });
  document.body.appendChild(overlay);
}
