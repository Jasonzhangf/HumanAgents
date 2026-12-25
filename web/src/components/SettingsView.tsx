import { Check, History, Info, Moon, Palette, RefreshCw, Server, Sparkles, Sun, Wifi } from 'lucide-react';
import type { ReactNode } from 'react';
import { useAppStore } from '../store/appStore';
import { Spinner, StatusDot } from './ui';

function Card({ icon, title, children }: { icon: ReactNode; title: string; children: ReactNode }) {
  return (
    <section className="rounded-2xl border border-edge bg-surface p-4">
      <div className="mb-3 flex items-center gap-2 text-[13px] font-semibold text-text">
        {icon}
        {title}
      </div>
      {children}
    </section>
  );
}

function InfoRow({ label, value, mono }: { label: string; value: ReactNode; mono?: boolean }) {
  return (
    <div className="flex items-center justify-between gap-3 border-b border-edge/60 py-1.5 text-[12.5px] last:border-b-0">
      <span className="shrink-0 text-muted">{label}</span>
      <span className={`min-w-0 truncate text-right text-text/90 ${mono ? 'font-mono text-[11.5px]' : ''}`}>{value}</span>
    </div>
  );
}

export function SettingsView() {
  const uiMode = useAppStore((s) => s.uiMode);
  const meta = useAppStore((s) => s.meta);
  const runtime = useAppStore((s) => s.runtime);
  const theme = useAppStore((s) => s.theme);
  const switchTheme = useAppStore((s) => s.setTheme);
  const switchUiMode = useAppStore((s) => s.switchUiMode);
  const switchingUi = useAppStore((s) => s.switchingUi);
  const refreshAll = useAppStore((s) => s.refreshAll);
  const sseStatus = useAppStore((s) => s.sseStatus);
  const tasksVersion = useAppStore((s) => s.tasksVersion);

  const legacyAvailable = uiMode?.available.legacy ?? true;
  const nextAvailable = uiMode?.available.next ?? true;
  const active = uiMode?.active ?? 'legacy';
  const buildId = document.querySelector('meta[name="ha-ui-build-id"]')?.getAttribute('content') ?? '—';

  return (
    <div className="scrollbar-thin h-full min-h-0 overflow-y-auto px-4 py-4">
      <div className="mx-auto flex max-w-3xl flex-col gap-3.5">
        <Card icon={<Sparkles size={15} className="text-accent" />} title="界面版本 · 新旧共存">
          <p className="mb-3 text-[12.5px] leading-relaxed text-muted">
            当前守护进程同时提供两套界面：旧版 WASM（<code className="font-mono">/v2/</code>）与新版 React（<code className="font-mono">/v3/</code>），两者共用同一套 API 与数据。
            随时可以切换，确认新版没有问题后将下线旧版。
          </p>
          <div className="mb-3 grid gap-2 sm:grid-cols-2">
            <div className={`rounded-xl border px-3 py-2.5 ${active === 'legacy' ? 'border-edge-strong bg-surface-raised' : 'border-edge bg-surface-raised/30'}`}>
              <div className="flex items-center justify-between">
                <span className="text-[12.5px] font-medium text-text">旧版 WASM UI</span>
                <span className="flex items-center gap-1.5 text-[10.5px] text-muted">
                  <StatusDot tone={legacyAvailable ? 'success' : 'neutral'} size={6} />
                  {legacyAvailable ? '可用' : '未安装'}
                </span>
              </div>
              <div className="mt-1 font-mono text-[11px] text-muted">/v2/ · {meta?.uiBundle?.uiVersion ?? '2.0.0-wasm'}</div>
              {active === 'legacy' ? (
                <div className="mt-2 inline-flex items-center gap-1 rounded-md bg-accent/15 px-1.5 py-0.5 text-[10.5px] font-medium text-accent">
                  <Check size={11} /> 当前使用中
                </div>
              ) : (
                <button
                  type="button"
                  disabled={!legacyAvailable || switchingUi}
                  onClick={() => void switchUiMode('legacy')}
                  className="mt-2 flex h-7 items-center gap-1.5 rounded-lg border border-edge bg-surface px-2.5 text-[12px] text-muted hover:bg-surface-raised hover:text-text disabled:opacity-40"
                >
                  <History size={13} /> 切回旧版 UI
                </button>
              )}
            </div>
            <div className={`rounded-xl border px-3 py-2.5 ${active === 'next' ? 'border-edge-strong bg-surface-raised' : 'border-edge bg-surface-raised/30'}`}>
              <div className="flex items-center justify-between">
                <span className="text-[12.5px] font-medium text-text">新版 React UI</span>
                <span className="flex items-center gap-1.5 text-[10.5px] text-muted">
                  <StatusDot tone={nextAvailable ? 'success' : 'neutral'} size={6} />
                  {nextAvailable ? '可用' : '未安装'}
                </span>
              </div>
              <div className="mt-1 font-mono text-[11px] text-muted">/v3/ · 2.1.0-react · {buildId}</div>
              {active === 'next' ? (
                <div className="mt-2 inline-flex items-center gap-1 rounded-md bg-accent/15 px-1.5 py-0.5 text-[10.5px] font-medium text-accent">
                  <Check size={11} /> 当前使用中
                </div>
              ) : (
                <button
                  type="button"
                  disabled={!nextAvailable || switchingUi}
                  onClick={() => void switchUiMode('next')}
                  className="mt-2 flex h-7 items-center gap-1.5 rounded-lg border border-edge bg-surface px-2.5 text-[12px] text-muted hover:bg-surface-raised hover:text-text disabled:opacity-40"
                >
                  {switchingUi ? <Spinner size={12} /> : <Sparkles size={13} />} 使用新版 UI
                </button>
              )}
            </div>
          </div>
          <div className="flex items-start gap-2 rounded-lg border border-edge bg-surface-raised/40 px-2.5 py-2 text-[11.5px] leading-relaxed text-muted">
            <Info size={13} className="mt-0.5 shrink-0 opacity-70" />
            <span>
              切换会写入守护进程的 <code className="font-mono">ui-mode.json</code>，之后从 <code className="font-mono">/</code> 进入（包括桌面端与手机端外壳）都会打开所选界面；
              在旧版界面右下角也会出现「切换到新版 UI」按钮。
            </span>
          </div>
        </Card>

        <Card icon={<Palette size={15} className="text-accent" />} title="外观">
          <div className="flex gap-2">
            <button
              type="button"
              onClick={() => switchTheme('dark')}
              className={`flex flex-1 items-center gap-2 rounded-xl border px-3 py-2 text-[12.5px] ${
                theme === 'dark' ? 'border-edge-strong bg-surface-raised text-text' : 'border-edge bg-surface text-muted hover:text-text'
              }`}
            >
              <Moon size={14} /> 深色（默认）
              {theme === 'dark' ? <Check size={13} className="ml-auto text-accent" /> : null}
            </button>
            <button
              type="button"
              onClick={() => switchTheme('light')}
              className={`flex flex-1 items-center gap-2 rounded-xl border px-3 py-2 text-[12.5px] ${
                theme === 'light' ? 'border-edge-strong bg-surface-raised text-text' : 'border-edge bg-surface text-muted hover:text-text'
              }`}
            >
              <Sun size={14} /> 浅色
              {theme === 'light' ? <Check size={13} className="ml-auto text-accent" /> : null}
            </button>
          </div>
          <p className="mt-2 text-[11.5px] text-muted">配色来自与旧版一致的语义 Token 表（ui-semantic-table.json），随主题自动切换。</p>
        </Card>

        <Card icon={<Server size={15} className="text-accent" />} title="守护进程">
          <InfoRow label="节点" value={meta?.nodeId ?? '—'} />
          <InfoRow label="角色" value={meta?.role ?? '—'} />
          <InfoRow label="版本" value={`${meta?.daemonVersion ?? '—'} · API ${meta?.apiSemver ?? '—'} · ${runtime?.engine ?? 'rust'}`} />
          <InfoRow label="默认模型" value={`${runtime?.defaultProvider ?? '—'}${runtime?.defaultModel ? ` / ${runtime.defaultModel}` : ''}`} />
          <InfoRow label="并发" value={runtime ? `${runtime.activeCount ?? 0} 执行 / ${runtime.queuedCount ?? 0} 排队 / 上限 ${runtime.maxConcurrent ?? '—'}` : '—'} />
          <InfoRow label="旧版 UI 校验" value={meta?.uiBundle?.ok ? `通过 · ${meta.uiBundle.uiVersion ?? ''}` : meta?.uiBundle?.reason ?? '—'} />
          <InfoRow label="新版构建 ID" value={buildId} mono />
        </Card>

        <Card icon={<Wifi size={15} className="text-accent" />} title="连接与同步">
          <InfoRow
            label="实时通道（SSE）"
            value={
              <span className="inline-flex items-center gap-1.5">
                <StatusDot tone={sseStatus === 'live' ? 'success' : sseStatus === 'reconnecting' ? 'warning' : 'neutral'} pulse={sseStatus === 'live'} size={6} />
                {sseStatus === 'live' ? '已连接' : sseStatus === 'connecting' ? '连接中' : sseStatus === 'reconnecting' ? '重连中' : '已断开'}
              </span>
            }
          />
          <InfoRow label="状态版本" value={`tasksVersion ${tasksVersion}`} mono />
          <button
            type="button"
            onClick={() => void refreshAll(false)}
            className="mt-3 flex h-8 items-center gap-1.5 rounded-lg border border-edge bg-surface px-3 text-[12px] text-muted hover:bg-surface-raised hover:text-text"
          >
            <RefreshCw size={13} /> 立即刷新全部状态
          </button>
        </Card>

        <Card icon={<Info size={15} className="text-accent" />} title="新版预览覆盖范围">
          <ul className="list-disc space-y-1 pl-5 text-[12.5px] leading-relaxed text-muted">
            <li>已覆盖：全局 / 项目 Agent 会话流（含实时执行轨迹）、消息发送、任务板与泳道筛选、任务详情与执行日志、审批中心（批准 / 拒绝）、深色 / 浅色主题、新旧界面动态切换。</li>
            <li>尚未迁移：插件 / 记忆 / 巡检配置、Provider 与模型设置、工作区管理、工单、演示文稿内嵌查看等高级面板——这些仍在旧版 UI 中操作。</li>
            <li>切换逻辑：<code className="font-mono">GET/PUT /api/ui/mode</code> 持久化选择；<code className="font-mono">/</code> 按所选版本跳转；旧版页面右下角注入切换入口。</li>
          </ul>
        </Card>
      </div>
    </div>
  );
}
