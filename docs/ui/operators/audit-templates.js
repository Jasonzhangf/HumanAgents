/**
 * Operators layer: sole owner of Deep Audit checklist items, presets, project architecture notes,
 * and structured audit prompt assembly (`localStorage`-persisted, fully user-editable).
 */

const ITEMS_STORAGE_KEY = 'ha.auditChecklistItems.v1';
const SCOPE_STORAGE_KEY = 'ha.auditSelectedScope.v1';
const ARCH_NOTE_PREFIX = 'ha.auditProjectArch.v1.';

export const AUDIT_SCOPES = [
  {
    id: 'recent_24h',
    label: '最近 24 小时提交',
    directive: '最近 24 小时内的全部活跃代码与提交（请先用只读 git log --since="24 hours ago" --stat 与 git show 核对真实改动范围）',
  },
  {
    id: 'recent_7d',
    label: '最近 7 天活跃代码',
    directive: '最近 7 天内的活跃提交与主要改动模块（请先用只读 git log --since="7 days ago" --stat 梳理变更热点）',
  },
  {
    id: 'last_commit',
    label: '最近一次提交',
    directive: '最近一次提交（HEAD~1..HEAD）的全部变更与受影响调用链',
  },
  {
    id: 'working_diff',
    label: '当前未提交改动',
    directive: '当前工作区未提交的改动（git status / git diff）及受影响上下游模块',
  },
  {
    id: 'full_repo',
    label: '全仓库核心链路',
    directive: '本项目核心主干链路、状态机与关键边界模块的全量架构审计',
  },
];

export const DEFAULT_AUDIT_ITEMS = [
  {
    id: 'arch_sanity',
    title: '架构是否合理',
    detail: '检查职责划分、唯一 owner、核心主干是否清晰，是否存在职责错位或架构漂移。',
    checked: true,
    builtin: true,
  },
  {
    id: 'operatorization',
    title: '是否遵守算子化',
    detail: '检查是否符合「骨架 + 算子 + 配置」结构，纯算子是否单一职责、无杂糅副作用或冗余包装层。',
    checked: true,
    builtin: true,
  },
  {
    id: 'layer_coupling',
    title: '是否遵守分层耦合与唯一收口',
    detail: '检查同层模块交互与跨层入口是否唯一收口，有无越层穿透、旁路直连或同义重复实现。',
    checked: true,
    builtin: true,
  },
  {
    id: 'hardcoding',
    title: '是否有硬编码',
    detail: '排查魔法字符串/中文前缀控制流、写死的路径/端口/凭据/阈值及应外部化的配置项。',
    checked: true,
    builtin: true,
  },
  {
    id: 'bypass_patch',
    title: '是否有绕路与补丁式修复',
    detail: '排查 bypass、band-aid 临时兜底、脱离生命周期的静态全局缓存及未直击唯一 owner 根因的绕行逻辑。',
    checked: true,
    builtin: true,
  },
  {
    id: 'illegal_fallback',
    title: '是否有非法或无条件 fallback',
    detail: '排查掩盖真实错误的静默吞错（let _ = / .catch(() => {})）、伪造成功、无条件降级或吞掉真实请求/响应语义。',
    checked: true,
    builtin: true,
  },
  {
    id: 'redundant_defense_ablation',
    title: '是否有不必要防御与错误冗余消融路径',
    detail: '排查内部通道层层重复校验、多余 DTO/接口/转发合同，以及消融不彻底遗留的死代码或双写路径。',
    checked: true,
    builtin: true,
  },
  {
    id: 'cpu_deadlock',
    title: '高 CPU / 异步阻塞 / 死锁风险',
    detail: '排查同步阻塞异步运行时、无界递归/符号链接循环、锁竞争、热循环与缺失超时保护。',
    checked: false,
    builtin: true,
  },
  {
    id: 'resource_lifecycle',
    title: '资源生命周期与确定性回收',
    detail: '排查子进程、端口、socket、定时器、worktree、浏览器会话与临时目录是否经 try/finally 或 RAII 确定性回收。',
    checked: false,
    builtin: true,
  },
  {
    id: 'state_machine_recovery',
    title: '状态机坏假设与崩溃恢复一致性',
    detail: '检查状态迁移是否按坏假设编写、wait 是否绑定固定锚点、Journal/Index 真源是否一致且可崩溃恢复。',
    checked: false,
    builtin: true,
  },
];

export const AUDIT_PRESETS = [
  {
    id: 'core7',
    label: '核心 7 项',
    ids: ['arch_sanity', 'operatorization', 'layer_coupling', 'hardcoding', 'bypass_patch', 'illegal_fallback', 'redundant_defense_ablation'],
  },
  {
    id: 'all',
    label: '一键全选',
    ids: null, // selects all current items (including custom)
  },
  {
    id: 'arch_ablation',
    label: '架构与消融',
    ids: ['arch_sanity', 'operatorization', 'layer_coupling', 'redundant_defense_ablation'],
  },
  {
    id: 'patch_risk',
    label: '补丁与风险',
    ids: ['hardcoding', 'bypass_patch', 'illegal_fallback', 'cpu_deadlock', 'resource_lifecycle'],
  },
];

export function loadAuditItems() {
  try {
    const raw = localStorage.getItem(ITEMS_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw);
      if (Array.isArray(parsed) && parsed.length > 0) {
        return parsed
          .filter((it) => it && typeof it.title === 'string' && it.title.trim())
          .map((it, idx) => ({
            id: String(it.id || `custom_${idx}`),
            title: String(it.title).trim(),
            detail: String(it.detail || '').trim(),
            checked: Boolean(it.checked),
            builtin: Boolean(it.builtin),
          }));
      }
    }
  } catch { /* fallback to defaults */ }
  return DEFAULT_AUDIT_ITEMS.map((it) => ({ ...it }));
}

export function saveAuditItems(items) {
  try {
    localStorage.setItem(ITEMS_STORAGE_KEY, JSON.stringify(items));
  } catch { /* ignore storage errors */ }
}

export function resetAuditItems() {
  const defaults = DEFAULT_AUDIT_ITEMS.map((it) => ({ ...it }));
  saveAuditItems(defaults);
  return defaults;
}

export function loadSelectedScope() {
  try {
    const val = localStorage.getItem(SCOPE_STORAGE_KEY);
    if (val && AUDIT_SCOPES.some((s) => s.id === val)) return val;
  } catch { /* ignore */ }
  return AUDIT_SCOPES[0].id;
}

export function saveSelectedScope(scopeId) {
  try {
    localStorage.setItem(SCOPE_STORAGE_KEY, scopeId);
  } catch { /* ignore */ }
}

export function loadProjectArchNote(projectId) {
  const key = `${ARCH_NOTE_PREFIX}${projectId || 'global'}`;
  try {
    return localStorage.getItem(key) || '';
  } catch {
    return '';
  }
}

export function saveProjectArchNote(projectId, text) {
  const key = `${ARCH_NOTE_PREFIX}${projectId || 'global'}`;
  try {
    const clean = String(text || '');
    if (clean.trim()) localStorage.setItem(key, clean);
    else localStorage.removeItem(key);
  } catch { /* ignore */ }
}

export function buildSingleAuditItemPrompt({ projectName, projectCwd, scopeId, item, archNote }) {
  const scope = AUDIT_SCOPES.find((s) => s.id === scopeId) || AUDIT_SCOPES[0];
  const archSection = String(archNote || '').trim()
    ? `\n\n本项目补充架构规范与重点关注要求：\n${String(archNote).trim()}`
    : '';
  const locLine = projectCwd ? `（工作区：${projectCwd}）` : '';
  return [
    `请作为独立只读深度审计 Agent（Auditor），对项目「${projectName || '当前项目'}」${locLine}执行专项深度审计。`,
    `审计范围：${scope.directive}。`,
    '',
    `本次专项审计维度：${item.title}${item.detail ? `\n具体检查标准：${item.detail}` : ''}`,
    archSection,
    '',
    '审计要求：',
    '1. 仅聚焦上述单一维度深入排查真实代码与只读 git 历史，每条结论必须附精确 file:line 或真实只读命令证据，严禁修改代码或工单。',
    '2. 结束时调用 turn.end(outcome="succeeded", summary="...") 输出结构化中文专项审计报告：先给出一句话结论（最终结论：通过 / 有风险需关注 / 必须返工），再列出发现的问题（含 file:line、根因、级别 P0/P1/P2）与最小根因整改建议；无问题请明确说明核查范围与依据。',
  ].join('\n').replace(/\n{3,}/g, '\n\n').trim();
}

export function buildAuditPrompt({ projectName, projectCwd, scopeId, items, archNote }) {
  const scope = AUDIT_SCOPES.find((s) => s.id === scopeId) || AUDIT_SCOPES[0];
  const selected = (items || []).filter((it) => it.checked);
  const checklistLines = selected.length > 0
    ? selected.map((it, idx) => `${idx + 1}. ${it.title}${it.detail ? `：${it.detail}` : ''}`).join('\n')
    : '1. 请对当前范围进行全面架构、根因与风险深度审计。';
  const archSection = String(archNote || '').trim()
    ? `\n\n本项目补充架构规范与重点关注要求：\n${String(archNote).trim()}`
    : '';
  const locLine = projectCwd ? `（工作区：${projectCwd}）` : '';
  return [
    `请作为独立只读深度审计 Agent（Auditor），对项目「${projectName || '当前项目'}」${locLine}执行深度代码审计。`,
    `审计范围：${scope.directive}。`,
    '',
    '请逐项核查以下审计清单（每条结论必须附精确 file:line 或真实只读命令证据，严禁修改代码或工单）：',
    checklistLines,
    archSection,
    '',
    '输出要求：先给出一句话最终结论（通过 / 有风险需关注 / 必须返工），再按上述清单逐项列出发现的问题（含 file:line、根因、影响级别 P0/P1/P2）以及最小根因整改建议；确认无问题的项请明确写「未发现问题」及核查依据。',
  ].join('\n').replace(/\n{3,}/g, '\n\n').trim();
}
