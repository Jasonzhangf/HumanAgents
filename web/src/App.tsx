import { AlertTriangle, X } from 'lucide-react';
import { useEffect } from 'react';
import { captureTokenFromUrl } from './api/client';
import { ApprovalsView } from './components/ApprovalsView';
import { BoardView } from './components/BoardView';
import { SessionView } from './components/SessionView';
import { SettingsView } from './components/SettingsView';
import { Sidebar } from './components/Sidebar';
import { TaskDrawer } from './components/TaskDrawer';
import { TopBar } from './components/TopBar';
import { Spinner } from './components/ui';
import { useAppStore } from './store/appStore';

let bootStarted = false;

export function App() {
  const bootstrapped = useAppStore((s) => s.bootstrapped);
  const bootError = useAppStore((s) => s.bootError);
  const view = useAppStore((s) => s.view);
  const toast = useAppStore((s) => s.toast);
  const dismissToast = useAppStore((s) => s.dismissToast);
  const theme = useAppStore((s) => s.theme);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  useEffect(() => {
    captureTokenFromUrl();
    if (!bootStarted) {
      bootStarted = true;
      void useAppStore.getState().bootstrap();
    }
  }, []);

  useEffect(() => {
    if (!toast) return;
    const timer = window.setTimeout(() => dismissToast(), 3600);
    return () => window.clearTimeout(timer);
  }, [toast, dismissToast]);

  if (bootError) {
    return (
      <div className="flex h-full w-full items-center justify-center bg-bg p-6 text-text">
        <div className="w-full max-w-md rounded-2xl border border-edge bg-surface p-5">
          <div className="mb-2 flex items-center gap-2 text-[14px] font-semibold text-status-danger">
            <AlertTriangle size={16} /> 无法连接 HumanAgent 守护进程
          </div>
          <div className="mb-4 break-words text-[12.5px] leading-relaxed text-muted">{bootError}</div>
          <button
            type="button"
            onClick={() => {
              useAppStore.setState({ bootError: null });
              void useAppStore.getState().bootstrap();
            }}
            className="rounded-lg bg-accent px-3 py-1.5 text-[12.5px] font-medium text-[#0b1016] hover:opacity-90"
          >
            重试连接
          </button>
        </div>
      </div>
    );
  }

  if (!bootstrapped) {
    return (
      <div className="flex h-full w-full flex-col items-center justify-center gap-3 bg-bg text-muted">
        <Spinner size={22} />
        <div className="text-[13px]">正在连接 HumanAgent 守护进程…</div>
      </div>
    );
  }

  return (
    <div data-ui-variant="next" className="flex h-full w-full overflow-hidden bg-bg text-text">
      <Sidebar />
      <div className="flex min-w-0 flex-1 flex-col">
        <TopBar />
        <main className="min-h-0 flex-1 overflow-hidden">
          {view === 'session' ? <SessionView /> : null}
          {view === 'board' ? <BoardView /> : null}
          {view === 'approvals' ? <ApprovalsView /> : null}
          {view === 'settings' ? <SettingsView /> : null}
        </main>
      </div>
      <TaskDrawer />
      {toast ? (
        <div
          key={toast.id}
          className={`fade-up fixed bottom-5 left-1/2 z-[70] flex -translate-x-1/2 items-center gap-2 rounded-xl border px-3.5 py-2 text-[12.5px] shadow-xl ${
            toast.tone === 'error'
              ? 'border-status-danger/40 bg-surface text-status-danger'
              : 'border-edge-strong bg-surface text-text'
          }`}
          role="status"
        >
          <span>{toast.text}</span>
          <button type="button" onClick={dismissToast} aria-label="关闭提示" className="opacity-60 hover:opacity-100">
            <X size={13} />
          </button>
        </div>
      ) : null}
    </div>
  );
}
