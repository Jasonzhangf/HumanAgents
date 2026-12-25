import { create } from 'zustand';
import { errorMessage } from '../api/client';
import { uiApi } from '../api/endpoints';
import type {
  ActiveIntake,
  AgentStatusProjection,
  ApprovalInboxResponse,
  AuthoritativeStatusProjection,
  ChatEntry,
  ChatHistoryResponse,
  ContextBudget,
  MetaResponse,
  RuntimeStatus,
  SessionSummary,
  SnapshotResponse,
  TaskDetailResponse,
  TaskProjection,
  UiModeResponse,
  UiVariant,
  WorkspaceRegistry,
} from '../api/types';
import { findAgentRef, normalizeWorkspaces } from '../lib/agents';
import { UiEventSource, type SseStatus, type UiSseEvent } from '../transport/sse';

export type ViewKey = 'session' | 'board' | 'approvals' | 'settings';
export type ThemeKey = 'dark' | 'light';
export type ToastTone = 'info' | 'error';

export interface ChatSlice {
  agentKey: string;
  sessionId: string;
  messages: ChatEntry[];
  hasMoreBefore: boolean;
  oldestSeq?: number;
  latestSeq?: number;
  totalMessages?: number;
  loading: boolean;
  loadingOlder: boolean;
  error: string | null;
  contextBudget?: ContextBudget;
  sessions: SessionSummary[];
}

export interface LiveTaskState {
  taskId: string;
  detail: TaskDetailResponse;
}

export interface TaskDetailState {
  taskId: string;
  loading: boolean;
  detail?: TaskDetailResponse;
  error: string | null;
}

export interface ToastState {
  id: number;
  text: string;
  tone: ToastTone;
}

export interface AppState {
  bootstrapped: boolean;
  bootError: string | null;
  meta: MetaResponse | null;
  uiMode: UiModeResponse | null;
  workspaces: WorkspaceRegistry;
  projection: AuthoritativeStatusProjection | null;
  activeTasks: TaskProjection[];
  activeIntakes: ActiveIntake[];
  tasksVersion: number;
  runtime: RuntimeStatus | null;
  approvals: ApprovalInboxResponse | null;
  approvalsLoading: boolean;
  chat: ChatSlice;
  chatCache: Record<string, ChatSlice>;
  liveTask: LiveTaskState | null;
  taskDetail: TaskDetailState | null;
  view: ViewKey;
  selectedAgentKey: string;
  theme: ThemeKey;
  sseStatus: SseStatus;
  sending: boolean;
  switchingUi: boolean;
  toast: ToastState | null;
  sidebarOpen: boolean;

  bootstrap(): Promise<void>;
  refreshAll(silent?: boolean): Promise<void>;
  refreshSnapshot(): Promise<void>;
  refreshWorkspaces(): Promise<void>;
  refreshApprovals(): Promise<void>;
  selectAgent(agentKey: string): void;
  setView(view: ViewKey): void;
  setTheme(theme: ThemeKey): void;
  toggleTheme(): void;
  setSidebarOpen(open: boolean): void;
  loadChat(agentKey?: string, opts?: { silent?: boolean }): Promise<void>;
  loadOlder(): Promise<void>;
  sendChat(text: string): Promise<boolean>;
  openTask(taskId: string): void;
  closeTask(): void;
  refreshTaskDetail(): Promise<void>;
  refreshLiveTask(): Promise<void>;
  resolveApproval(taskId: string, decision: 'approve' | 'reject'): Promise<void>;
  switchUiMode(mode: UiVariant): Promise<void>;
  showToast(text: string, tone?: ToastTone): void;
  dismissToast(): void;
  handleSse(ev: UiSseEvent): void;
  setSseStatus(status: SseStatus): void;
}

const EMPTY_WORKSPACES: WorkspaceRegistry = { workspaces: [], globalProjects: [] };
const DEFAULT_AGENT_KEY = 'global:ceo';

function emptyChat(agentKey: string): ChatSlice {
  return {
    agentKey,
    sessionId: 'main',
    messages: [],
    hasMoreBefore: false,
    loading: true,
    loadingOlder: false,
    error: null,
    sessions: [],
  };
}

function initialTheme(): ThemeKey {
  try {
    const stored = localStorage.getItem('ha.ui.theme');
    if (stored === 'light' || stored === 'dark') return stored;
  } catch {
    /* ignore */
  }
  return document.documentElement.dataset.theme === 'light' ? 'light' : 'dark';
}

function applyTheme(theme: ThemeKey): void {
  document.documentElement.dataset.theme = theme;
  try {
    localStorage.setItem('ha.ui.theme', theme);
  } catch {
    /* ignore */
  }
}

function initialAgentKey(): string {
  try {
    const params = new URLSearchParams(window.location.search);
    const fromQuery = params.get('agent');
    if (fromQuery) return fromQuery;
    const stored = localStorage.getItem('ha.ui.selectedAgent');
    if (stored) return stored;
  } catch {
    /* ignore */
  }
  return DEFAULT_AGENT_KEY;
}

function persistAgentKey(agentKey: string): void {
  try {
    localStorage.setItem('ha.ui.selectedAgent', agentKey);
  } catch {
    /* ignore */
  }
}

function pickAgentKey(registry: WorkspaceRegistry, preferred: string): string {
  if (findAgentRef(registry, preferred)) return preferred;
  if (findAgentRef(registry, DEFAULT_AGENT_KEY)) return DEFAULT_AGENT_KEY;
  const first = registry.globalProjects.flatMap((p) => p.agents ?? [])[0] ?? registry.workspaces.flatMap((w) => w.projects ?? []).flatMap((p) => p.agents ?? [])[0];
  return first?.key ?? preferred;
}

function chatFromHistory(agentKey: string, res: ChatHistoryResponse): ChatSlice {
  return {
    agentKey,
    sessionId: res.sessionId ?? 'main',
    messages: res.messages ?? [],
    hasMoreBefore: res.hasMoreBefore ?? false,
    oldestSeq: res.oldestSeq,
    latestSeq: res.latestSeq,
    totalMessages: res.totalMessages,
    loading: false,
    loadingOlder: false,
    error: null,
    contextBudget: res.contextBudget,
    sessions: res.sessions ?? [],
  };
}

function applySnapshot(
  set: (partial: Partial<AppState>) => void,
  get: () => AppState,
  snap: SnapshotResponse,
): void {
  if (snap.unchanged) {
    if (typeof snap.tasksVersion === 'number' && snap.tasksVersion !== get().tasksVersion) set({ tasksVersion: snap.tasksVersion });
    return;
  }
  set({
    projection: snap.projection ?? get().projection,
    activeTasks: snap.activeTasks ?? [],
    activeIntakes: snap.activeIntakes ?? [],
    tasksVersion: snap.tasksVersion ?? get().tasksVersion,
  });
}

let sse: UiEventSource | null = null;
let toastCounter = 0;
const timers = {
  snapshot: 0,
  chat: 0,
  live: 0,
  taskDetail: 0,
  approvals: 0,
};

function schedule(key: keyof typeof timers, delayMs: number, run: () => void): void {
  window.clearTimeout(timers[key]);
  timers[key] = window.setTimeout(run, delayMs);
}

export const useAppStore = create<AppState>((set, get) => ({
  bootstrapped: false,
  bootError: null,
  meta: null,
  uiMode: null,
  workspaces: EMPTY_WORKSPACES,
  projection: null,
  activeTasks: [],
  activeIntakes: [],
  tasksVersion: 0,
  runtime: null,
  approvals: null,
  approvalsLoading: false,
  chat: emptyChat(initialAgentKey()),
  chatCache: {},
  liveTask: null,
  taskDetail: null,
  view: 'session',
  selectedAgentKey: initialAgentKey(),
  theme: initialTheme(),
  sseStatus: 'connecting',
  sending: false,
  switchingUi: false,
  toast: null,
  sidebarOpen: false,

  async bootstrap() {
    if (get().bootstrapped) return;
    set({ bootError: null });
    try {
      const [meta, uiMode, rawWorkspaces, snapshot, runtime, approvals] = await Promise.all([
        uiApi.meta(),
        uiApi.uiMode().catch(() => null),
        uiApi.workspaces(),
        uiApi.snapshot(),
        uiApi.runtimeStatus().catch(() => null),
        uiApi.approvalsInbox().catch(() => null),
      ]);
      const workspaces = normalizeWorkspaces(rawWorkspaces);
      const selectedAgentKey = pickAgentKey(workspaces, get().selectedAgentKey);
      set({
        meta,
        uiMode,
        workspaces,
        runtime,
        approvals,
        projection: snapshot.projection ?? null,
        activeTasks: snapshot.activeTasks ?? [],
        activeIntakes: snapshot.activeIntakes ?? [],
        tasksVersion: snapshot.tasksVersion ?? 0,
        selectedAgentKey,
        chat: emptyChat(selectedAgentKey),
        bootstrapped: true,
      });
      persistAgentKey(selectedAgentKey);
      await get().loadChat(selectedAgentKey);
      void get().refreshLiveTask();
      if (!sse) {
        sse = new UiEventSource({
          onEvent: (ev) => useAppStore.getState().handleSse(ev),
          onStatus: (status) => useAppStore.getState().setSseStatus(status),
        });
        sse.start();
      }
    } catch (err) {
      set({ bootError: errorMessage(err) });
    }
  },

  async refreshAll(silent = true) {
    try {
      const [meta, uiMode, rawWorkspaces, snapshot, runtime, approvals] = await Promise.all([
        uiApi.meta(),
        uiApi.uiMode().catch(() => null),
        uiApi.workspaces(),
        uiApi.snapshot(),
        uiApi.runtimeStatus().catch(() => null),
        uiApi.approvalsInbox().catch(() => null),
      ]);
      const workspaces = normalizeWorkspaces(rawWorkspaces);
      set({
        meta,
        uiMode: uiMode ?? get().uiMode,
        workspaces,
        runtime: runtime ?? get().runtime,
        approvals: approvals ?? get().approvals,
        projection: snapshot.projection ?? get().projection,
        activeTasks: snapshot.activeTasks ?? [],
        activeIntakes: snapshot.activeIntakes ?? [],
        tasksVersion: snapshot.tasksVersion ?? get().tasksVersion,
      });
      if (!silent) get().showToast('已刷新', 'info');
      await get().loadChat(get().selectedAgentKey, { silent: true });
      void get().refreshLiveTask();
    } catch (err) {
      if (!silent) get().showToast(`刷新失败：${errorMessage(err)}`, 'error');
    }
  },

  async refreshSnapshot() {
    try {
      const snap = await uiApi.snapshot();
      applySnapshot(set, get, snap);
      void get().refreshLiveTask();
    } catch {
      /* transient fetch failure; SSE reconnect will resync */
    }
  },

  async refreshWorkspaces() {
    try {
      const raw = await uiApi.workspaces();
      set({ workspaces: normalizeWorkspaces(raw) });
    } catch {
      /* ignore */
    }
  },

  async refreshApprovals() {
    set({ approvalsLoading: true });
    try {
      const approvals = await uiApi.approvalsInbox();
      set({ approvals, approvalsLoading: false });
    } catch {
      set({ approvalsLoading: false });
    }
  },

  selectAgent(agentKey) {
    const prev = get().selectedAgentKey;
    persistAgentKey(agentKey);
    if (prev === agentKey) {
      set({ view: 'session', sidebarOpen: false });
      return;
    }
    const cached = get().chatCache[agentKey];
    set({
      selectedAgentKey: agentKey,
      view: 'session',
      sidebarOpen: false,
      liveTask: null,
      chat: cached ?? emptyChat(agentKey),
    });
    void get().loadChat(agentKey, { silent: Boolean(cached) });
    void get().refreshLiveTask();
  },

  setView(view) {
    set({ view, sidebarOpen: false });
    if (view === 'approvals') void get().refreshApprovals();
    if (view === 'board') void get().refreshSnapshot();
  },

  setTheme(theme) {
    applyTheme(theme);
    set({ theme });
  },

  toggleTheme() {
    const next: ThemeKey = get().theme === 'dark' ? 'light' : 'dark';
    get().setTheme(next);
  },

  setSidebarOpen(open) {
    set({ sidebarOpen: open });
  },

  async loadChat(agentKey, opts) {
    const key = agentKey ?? get().selectedAgentKey;
    const silent = opts?.silent ?? false;
    if (!silent) {
      const cached = get().chatCache[key];
      set({ chat: cached ?? { ...emptyChat(key) } });
    }
    try {
      const res = await uiApi.chatHistory(key, 'main', { limit: 80 });
      const slice = chatFromHistory(key, res);
      set((state) => ({
        chatCache: { ...state.chatCache, [key]: slice },
        chat: state.selectedAgentKey === key ? slice : state.chat,
      }));
    } catch (err) {
      if (get().selectedAgentKey === key) {
        set((state) => ({ chat: { ...state.chat, loading: false, error: errorMessage(err) } }));
      }
    }
  },

  async loadOlder() {
    const slice = get().chat;
    if (slice.loadingOlder || !slice.hasMoreBefore || !slice.oldestSeq) return;
    set({ chat: { ...slice, loadingOlder: true } });
    try {
      const res = await uiApi.chatHistory(slice.agentKey, slice.sessionId, { limit: 80, beforeSeq: slice.oldestSeq });
      const existing = new Set(slice.messages.map((m) => m.seq));
      const older = (res.messages ?? []).filter((m) => !existing.has(m.seq));
      set((state) => {
        if (state.chat.agentKey !== slice.agentKey) return {};
        const next: ChatSlice = {
          ...state.chat,
          messages: [...older, ...state.chat.messages],
          hasMoreBefore: res.hasMoreBefore ?? false,
          oldestSeq: res.oldestSeq ?? state.chat.oldestSeq,
          loadingOlder: false,
        };
        return { chat: next, chatCache: { ...state.chatCache, [slice.agentKey]: next } };
      });
    } catch (err) {
      set({ chat: { ...get().chat, loadingOlder: false, error: errorMessage(err) } });
    }
  },

  async sendChat(text) {
    const trimmed = text.trim();
    if (!trimmed || get().sending) return false;
    const { selectedAgentKey, chat } = get();
    const optimisticSeq = -Date.now();
    const optimistic: ChatEntry = {
      seq: optimisticSeq,
      ts: new Date().toISOString(),
      kind: 'chat.message',
      data: { role: 'user', content: trimmed },
    };
    set({
      sending: true,
      chat: { ...chat, messages: [...chat.messages, optimistic] },
    });
    try {
      const res = await uiApi.postChat(selectedAgentKey, chat.sessionId || 'main', trimmed);
      set({ sending: false });
      if (res.message && res.decision?.kind === 'rejected') {
        get().showToast(res.message, 'error');
      }
      await Promise.all([
        get().refreshSnapshot(),
        get().loadChat(selectedAgentKey, { silent: true }),
      ]);
      void get().refreshLiveTask();
      return true;
    } catch (err) {
      set((state) => ({
        sending: false,
        chat:
          state.chat.agentKey === selectedAgentKey
            ? { ...state.chat, messages: state.chat.messages.filter((m) => m.seq !== optimisticSeq) }
            : state.chat,
      }));
      get().showToast(`发送失败：${errorMessage(err)}`, 'error');
      return false;
    }
  },

  openTask(taskId) {
    set({ taskDetail: { taskId, loading: true, error: null } });
    void uiApi
      .taskDetail(taskId)
      .then((detail) => {
        if (get().taskDetail?.taskId !== taskId) return;
        set({ taskDetail: { taskId, loading: false, detail, error: null } });
      })
      .catch((err) => {
        if (get().taskDetail?.taskId !== taskId) return;
        set({ taskDetail: { taskId, loading: false, error: errorMessage(err) } });
      });
  },

  closeTask() {
    set({ taskDetail: null });
  },

  async refreshTaskDetail() {
    const current = get().taskDetail;
    if (!current || current.loading) return;
    try {
      const detail = await uiApi.taskDetail(current.taskId);
      if (get().taskDetail?.taskId !== current.taskId) return;
      set({ taskDetail: { ...current, detail, error: null } });
    } catch {
      /* ignore transient */
    }
  },

  async refreshLiveTask() {
    const { projection, selectedAgentKey, activeTasks, liveTask } = get();
    const agentProj: AgentStatusProjection | undefined = projection?.agents?.[selectedAgentKey];
    let taskId = agentProj?.activeTaskIds?.[0];
    if (!taskId) {
      const candidate = activeTasks.find(
        (t) => t.isLive && (t.attributedAgentKey === selectedAgentKey || t.agentKey === selectedAgentKey),
      );
      taskId = candidate?.taskId;
    }
    if (!taskId) {
      if (liveTask) set({ liveTask: null });
      return;
    }
    try {
      const detail = await uiApi.taskDetail(taskId);
      if (get().selectedAgentKey !== selectedAgentKey) return;
      set({ liveTask: { taskId, detail } });
    } catch {
      /* ignore transient */
    }
  },

  async resolveApproval(taskId, decision) {
    try {
      const res = await uiApi.resolveApproval([{ taskId, decision }]);
      if (res.ok === false) throw new Error(res.error ?? '审批失败');
      get().showToast(decision === 'approve' ? '已批准' : '已拒绝', 'info');
      await Promise.all([
        get().refreshApprovals(),
        get().refreshSnapshot(),
        get().loadChat(get().selectedAgentKey, { silent: true }),
      ]);
    } catch (err) {
      get().showToast(`审批失败：${errorMessage(err)}`, 'error');
      void get().refreshApprovals();
    }
  },

  async switchUiMode(mode) {
    if (get().switchingUi) return;
    if (mode === 'next' && !get().uiMode?.available.next) {
      get().showToast('当前未安装新版 UI 资源包', 'error');
      return;
    }
    set({ switchingUi: true });
    try {
      await uiApi.setUiMode(mode);
      window.location.assign(mode === 'next' ? '/v3/' : '/v2/');
    } catch (err) {
      set({ switchingUi: false });
      get().showToast(`切换失败：${errorMessage(err)}`, 'error');
    }
  },

  showToast(text, tone = 'info') {
    toastCounter += 1;
    set({ toast: { id: toastCounter, text, tone } });
  },

  dismissToast() {
    set({ toast: null });
  },

  handleSse(ev) {
    if (ev.event === 'snapshot') {
      const resync = ev.data.resync === true || typeof ev.data.lagged === 'number';
      if (resync) {
        void get().refreshAll(true);
        return;
      }
      if (typeof ev.data.tasksVersion === 'number' && ev.data.tasksVersion > get().tasksVersion) {
        schedule('snapshot', 140, () => void useAppStore.getState().refreshSnapshot());
      }
      return;
    }
    const kind = typeof ev.data.kind === 'string' ? ev.data.kind : '';
    if (kind === 'stream.caught_up') {
      schedule('snapshot', 120, () => void useAppStore.getState().refreshSnapshot());
      schedule('chat', 200, () => {
        const st = useAppStore.getState();
        void st.loadChat(st.selectedAgentKey, { silent: true });
      });
      return;
    }
    if (kind === 'daemon.update_ready') return;

    schedule('snapshot', 140, () => void useAppStore.getState().refreshSnapshot());
    schedule('live', 260, () => void useAppStore.getState().refreshLiveTask());
    schedule('chat', 300, () => {
      const st = useAppStore.getState();
      void st.loadChat(st.selectedAgentKey, { silent: true });
    });
    schedule('taskDetail', 320, () => void useAppStore.getState().refreshTaskDetail());
    if (kind.includes('approval') || kind.includes('waiting')) {
      schedule('approvals', 300, () => void useAppStore.getState().refreshApprovals());
    }
  },

  setSseStatus(status) {
    set({ sseStatus: status });
  },
}));
