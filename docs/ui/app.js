const chatFeedEl = document.getElementById('chat-feed');
const activeTasksEl = document.getElementById('active-tasks');
const taskListEl = document.getElementById('task-list');
const traceBodyEl = document.getElementById('trace-body');
const taskDrawerEl = document.getElementById('task-drawer');
const traceDrawerEl = document.getElementById('trace-drawer');
const toggleTasksBtn = document.getElementById('toggle-tasks-btn');
const closeTasksBtn = document.getElementById('close-tasks-btn');
const closeTraceBtn = document.getElementById('close-trace-btn');
const chatForm = document.getElementById('chat-form');
const chatInput = document.getElementById('chat-input');
const livenessBadge = document.getElementById('liveness-badge');

const state = {
  messages: [],
  tasks: [],
  selectedTraceTaskId: null,
};

function escapeHtml(text) {
  return String(text ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;');
}

function renderChat() {
  if (state.messages.length === 0) {
    chatFeedEl.innerHTML = '<div class="msg system">已就绪：可直接提问，或输入开发/调研指令自动创建任务执行。</div>';
    return;
  }
  chatFeedEl.innerHTML = state.messages
    .map((m) => {
      const role = m.data?.role || 'system';
      const content = m.data?.content || '';
      return `<div class="msg ${escapeHtml(role)}">${escapeHtml(content)}</div>`;
    })
    .join('');
  chatFeedEl.scrollTop = chatFeedEl.scrollHeight;
}

function renderTaskCard(task, compact = false) {
  const retryHtml = task.retryCount > 0 ? `<div class="msg system">已自动退避重试 ${task.retryCount} 次</div>` : '';
  const errHtml = task.error ? `<div class="task-error">${escapeHtml(task.error.message)}</div>` : '';
  const waitingHtml = task.status === 'waiting' && !compact
    ? `<div class="task-waiting">
        <div><strong>需要补充信息：</strong>${escapeHtml(task.waitingQuestion || '请补充执行信息')}</div>
        <form class="waiting-form" data-waiting-task="${escapeHtml(task.taskId)}">
          <input type="text" placeholder="输入回答继续执行..." required />
          <button type="submit" class="btn-primary">提交回答</button>
        </form>
      </div>`
    : '';
  const canStop = ['created', 'queued', 'running', 'waiting'].includes(task.status);
  const stopBtn = canStop && !compact
    ? `<button type="button" class="btn-danger" data-stop-task="${escapeHtml(task.taskId)}">停止任务</button>`
    : '';

  return `<article class="task-card" data-task-id="${escapeHtml(task.taskId)}">
    <div class="task-head">
      <span class="task-title">${escapeHtml(task.title)}</span>
      <span class="task-stage">${escapeHtml(task.semanticStage || '处理中')}</span>
    </div>
    ${retryHtml}
    ${task.output ? `<div class="task-output">${escapeHtml(task.output)}</div>` : ''}
    ${errHtml}
    ${waitingHtml}
    <div class="task-actions">
      <button type="button" data-trace-task="${escapeHtml(task.taskId)}">技术详情</button>
      ${stopBtn}
    </div>
  </article>`;
}

function renderTasks() {
  const visibleMain = state.tasks.slice(0, 4);
  activeTasksEl.innerHTML = visibleMain.map((t) => renderTaskCard(t, false)).join('');
  taskListEl.innerHTML = state.tasks.length === 0
    ? '<div class="msg system">暂无任务</div>'
    : state.tasks.map((t) => renderTaskCard(t, true)).join('');
}

function parseTraceSemantic(entry) {
  const d = entry?.data || {};
  if (d.semantic && d.semantic.title) return d.semantic;
  if (entry.kind === 'model.request') {
    return { title: '发出模型请求', action: `调用模型 ${d.model || '默认模型'}（上下文 ${d.messageCount ?? 0} 条）` };
  }
  if (entry.kind === 'model.delta') {
    return { title: '接收流式响应', action: `接收文本片段 ${d.bytes ?? 0} 字节` };
  }
  if (entry.kind === 'tool.ask_user') {
    return { title: '向用户询问', action: d.question || '等待补充信息' };
  }
  if (entry.kind === 'tool.turn_end') {
    return { title: '汇总本轮检查点', action: d.shouldRollback ? '触发回退重算' : '提交本轮压缩检查点' };
  }
  if (d.name) {
    return { title: d.ok === false ? '工具执行失败' : '执行工具', action: `操作：${d.name}`, summary: d.output };
  }
  return { title: '执行步骤', action: entry.kind || '步骤记录' };
}

async function openTrace(taskId) {
  state.selectedTraceTaskId = taskId;
  traceDrawerEl.classList.remove('hidden');
  traceBodyEl.innerHTML = '<div class="msg system">加载只读观测记录...</div>';
  const res = await fetch(`/api/tasks/${encodeURIComponent(taskId)}/trace`).then((r) => r.json());
  const entries = Array.isArray(res.entries) ? res.entries : [];
  traceBodyEl.innerHTML = entries.length === 0
    ? '<div class="msg system">暂无步骤轨迹</div>'
    : entries.map((e) => {
        const sem = parseTraceSemantic(e);
        return `<div class="trace-item">
          <div><strong>#${e.seq} ${escapeHtml(sem.title)}</strong> · ${escapeHtml(sem.action)}</div>
          ${sem.summary ? `<div class="msg system">${escapeHtml(sem.summary)}</div>` : ''}
          <details><summary>技术详情</summary><pre>${escapeHtml(JSON.stringify(e.data))}</pre></details>
        </div>`;
      }).join('');
}

async function refreshAll() {
  const [historyRes, liveRes] = await Promise.all([
    fetch('/api/chat/history').then((r) => r.json()),
    fetch('/api/liveness').then((r) => r.json()),
  ]);
  state.messages = Array.isArray(historyRes.messages) ? historyRes.messages : [];
  state.tasks = Array.isArray(historyRes.tasks) ? historyRes.tasks : [];
  livenessBadge.textContent = `运行中 · 活跃 ${liveRes.activeCount ?? 0}`;
  renderChat();
  renderTasks();
  if (state.selectedTraceTaskId && !traceDrawerEl.classList.contains('hidden')) {
    await openTrace(state.selectedTraceTaskId);
  }
}

toggleTasksBtn.addEventListener('click', () => {
  const hidden = taskDrawerEl.classList.toggle('hidden');
  toggleTasksBtn.setAttribute('aria-expanded', String(!hidden));
});
closeTasksBtn.addEventListener('click', () => {
  taskDrawerEl.classList.add('hidden');
  toggleTasksBtn.setAttribute('aria-expanded', 'false');
});
closeTraceBtn.addEventListener('click', () => {
  traceDrawerEl.classList.add('hidden');
  state.selectedTraceTaskId = null;
});

chatForm.addEventListener('submit', async (e) => {
  e.preventDefault();
  const input = chatInput.value.trim();
  if (!input) return;
  chatInput.value = '';
  const res = await fetch('/api/chat', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ input }),
  });
  if (!res.ok) {
    const errBody = await res.json().catch(() => ({ error: `HTTP ${res.status}` }));
    state.messages.push({ data: { role: 'system', content: `请求失败：${errBody.error || res.status}` } });
    renderChat();
    return;
  }
  await refreshAll();
});

document.addEventListener('submit', async (e) => {
  const form = e.target.closest('form[data-waiting-task]');
  if (!form) return;
  e.preventDefault();
  const taskId = form.getAttribute('data-waiting-task');
  const inputEl = form.querySelector('input');
  const input = inputEl?.value?.trim();
  if (!taskId || !input) return;
  await fetch('/api/chat', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ input, taskId }),
  });
  await refreshAll();
});

document.addEventListener('click', async (e) => {
  const stopBtn = e.target.closest('button[data-stop-task]');
  if (stopBtn) {
    const taskId = stopBtn.getAttribute('data-stop-task');
    await fetch(`/api/tasks/${encodeURIComponent(taskId)}/stop`, { method: 'POST' });
    await refreshAll();
    return;
  }
  const traceBtn = e.target.closest('button[data-trace-task]');
  if (traceBtn) {
    const taskId = traceBtn.getAttribute('data-trace-task');
    await openTrace(taskId);
  }
});

const sse = new EventSource('/api/events');
sse.addEventListener('snapshot', () => { void refreshAll(); });
sse.addEventListener('update', () => { void refreshAll(); });
sse.onerror = () => { livenessBadge.textContent = '重连中'; };

void refreshAll();
