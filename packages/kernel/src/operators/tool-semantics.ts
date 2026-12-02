import type { ToolCategory, ToolSemantic } from '../types.js';

export function buildLineDiff(before: string, after: string, filePath?: string): string {
  const oldLines = before ? before.split('\n') : [];
  const newLines = after ? after.split('\n') : [];
  const header = filePath ? [`--- a/${filePath}`, `+++ b/${filePath}`] : [];
  const diffLines: string[] = [];
  const maxLines = Math.max(oldLines.length, newLines.length);
  for (let i = 0; i < maxLines; i += 1) {
    const o = oldLines[i];
    const n = newLines[i];
    if (o === n) continue;
    if (o !== undefined) diffLines.push(`- ${o}`);
    if (n !== undefined) diffLines.push(`+ ${n}`);
  }
  return [...header, ...diffLines].join('\n');
}

function countDiffStats(diff?: string): { added: number; removed: number } | undefined {
  if (!diff) return undefined;
  let added = 0;
  let removed = 0;
  for (const line of diff.split('\n')) {
    if (line.startsWith('+') && !line.startsWith('+++')) added += 1;
    else if (line.startsWith('-') && !line.startsWith('---')) removed += 1;
  }
  return added > 0 || removed > 0 ? { added, removed } : undefined;
}

function formatFullArgs(args: Record<string, unknown>): string {
  const keys = Object.keys(args);
  if (keys.length === 0) return '（无参数）';
  return JSON.stringify(args);
}

function humanizeActor(actor?: unknown): string {
  const s = typeof actor === 'string' ? actor.trim() : '';
  if (!s) return '当前角色';
  if (s === 'user') return '用户';
  if (s === 'admin') return '管理员';
  if (s.endsWith(':ceo') || s === 'ceo') return 'CEO';
  if (s.endsWith(':explicit') || s === 'explicit') return '显式 Agent';
  if (s.endsWith(':implicit') || s === 'implicit') return '隐式编排 Agent';
  if (s.endsWith(':memory') || s === 'memory') return '记忆 Agent';
  return s;
}

function humanizeStage(stage?: unknown): string {
  const s = typeof stage === 'string' ? stage.trim() : '';
  switch (s) {
    case 'dispatching':
      return '派发待执行';
    case 'executing':
      return '执行中';
    case 'waiting_user':
      return '等待用户回复';
    case 'blocked_escalated':
      return '受阻升级至显式 Agent';
    case 'ready_for_review':
      return '待创建者验收';
    case 'closed':
      return '已关闭';
    default:
      return s || '执行中';
  }
}

const MEMORY_CAT_MAP: Readonly<Record<string, string>> = {
  architecture: '架构演进',
  decision: '关键决策',
  convention: '工程规范',
  risk: '风险与阻塞',
  progress: '阶段总结',
  general: '项目记忆',
};

/**
 * Parse single-intent file read / file write / code search from a shell command.
 * If the command is compound (`&&`, `;`, `|`, subshells, scripts) or cannot be cleanly
 * resolved to a single file/search target, return `parsed: false` so the caller displays
 * the full raw command verbatim without guessing or truncating.
 */
function parseSimpleShellTarget(cmd: string): {
  readonly parsed: boolean;
  readonly category: ToolCategory;
  readonly title?: string;
  readonly targetPath?: string;
} {
  const trimmed = cmd.trim();
  if (!trimmed) return { parsed: false, category: 'command' };

  // Strip a single leading `cd <dir> &&` if present, then check if remainder is a single simple command.
  let body = trimmed;
  const cdPrefix = /^cd\s+([^\s;&|]+|"[^"]+"|'[^']+')\s*&&\s*(.+)$/s.exec(body);
  if (cdPrefix?.[2]) {
    body = cdPrefix[2].trim();
  }

  const hasCompoundOperators = /&&|\|\||;|\||\n|`|\$\(/.test(body);

  if (!hasCompoundOperators) {
    const readMatch = /^(?:cat|head|tail|less|stat|wc)\s+(?:-[^\s]+\s+)*([^\s><;&|]+)$/.exec(body)
      ?? /^sed\s+-n\s+(?:'[^']+'|"[^"]+"|[^\s]+)\s+([^\s><;&|]+)$/.exec(body);
    if (readMatch?.[1]) {
      const targetPath = readMatch[1].replace(/^['"]|['"]$/g, '');
      return {
        parsed: true,
        category: 'read',
        title: `查看 ${targetPath}`,
        targetPath,
      };
    }

    const searchMatch = /^(?:rg|grep|ag)\s+(?:-[^\s]+\s+)*('[^']+'|"[^"]+"|[^\s]+)(?:\s+([^\s]+))?$/.exec(body);
    if (searchMatch?.[1]) {
      const pattern = searchMatch[1].replace(/^['"]|['"]$/g, '');
      const scope = searchMatch[2]?.replace(/^['"]|['"]$/g, '');
      return {
        parsed: true,
        category: 'search',
        title: `搜索 ${pattern}${scope ? ` (${scope})` : ''}`,
        ...(scope ? { targetPath: scope } : {}),
      };
    }

    const writeRedir = /^(?:echo|printf|cat)\b.*>>?\s*([^\s;&|]+)$/.exec(body)
      ?? /\btee\s+(?:-a\s+)?([^\s;&|]+)$/.exec(body);
    if (writeRedir?.[1]) {
      const targetPath = writeRedir[1].replace(/^['"]|['"]$/g, '');
      return {
        parsed: true,
        category: 'write',
        title: `写入 ${targetPath}`,
        targetPath,
      };
    }
  }

  // Classify broad category for step icons without fabricating fake titles on unparsed commands:
  if (/(?:^|\s)(?:rg|grep|ag)\b/.test(body) && !hasCompoundOperators) {
    return { parsed: false, category: 'search' };
  }
  const redirAny = /(?:>>?|\btee\s+(?:-a\s+)?)\s*([^\s;&|]+)/.exec(body);
  if (redirAny || /\b(?:touch|mkdir|rm|mv|cp)\b/.test(body)) {
    return {
      parsed: false,
      category: 'write',
      ...(redirAny?.[1] ? { targetPath: redirAny[1].replace(/^['"]|['"]$/g, '') } : {}),
    };
  }
  if (/^(?:cat|head|tail|sed\s+-n|less|stat|wc|ls|find)\b/.test(body) && !hasCompoundOperators) {
    return { parsed: false, category: 'read' };
  }
  return { parsed: false, category: 'command' };
}

function formatErrorSummary(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.startsWith('SANDBOX_PATH_APPROVAL_REQUIRED: ')) {
    return `需用户授权访问路径：${trimmed.slice('SANDBOX_PATH_APPROVAL_REQUIRED: '.length).trim()}`;
  }
  if (trimmed.startsWith('TASK_CLOSE_FORBIDDEN:')) return '权限拦截：仅任务创建者或项目管理者可关闭任务';
  if (trimmed.startsWith('TASK_CAS_CONFLICT:')) return '并发冲突：任务负责人锁版本号已变更，需刷新后重试';
  if (trimmed.includes('sandbox: read-only')) return '只读沙箱拦截了写入或命令执行';
  if (trimmed.includes('sandbox protects control file')) return '沙箱保护控制面配置文件，禁止修改';
  if (trimmed.includes('ENOENT')) return '目标文件或目录不存在';
  if (trimmed.includes('Invalid JSON arguments')) return '工具调用参数 JSON 格式有误';
  const lastLine = trimmed.split('\n').map((l) => l.trim()).filter(Boolean).at(-1) ?? trimmed;
  return lastLine.slice(0, 160);
}

function tryParseJson(raw: string): Record<string, unknown> | unknown[] | undefined {
  try {
    const parsed = JSON.parse(raw);
    if (typeof parsed === 'object' && parsed !== null) return parsed as Record<string, unknown> | unknown[];
  } catch {
    // Plain text output
  }
  return undefined;
}

function summarizeToolOutput(
  name: string,
  _args: Record<string, unknown>,
  output: string | undefined,
  ok: boolean | undefined,
  diff?: string,
): string | undefined {
  if (output === undefined) return undefined;
  if (ok === false) return formatErrorSummary(output);
  const trimmed = output.trim();

  if (name === 'file.read') {
    const firstLine = trimmed
      .split('\n')
      .map((l) => l.trim())
      .find((l) => Boolean(l) && !l.startsWith('<!-- project-memory:'));
    return firstLine ? firstLine.slice(0, 100) : undefined;
  }
  if (name === 'file.write') {
    const stats = countDiffStats(diff);
    return stats ? `已写入文件（+${stats.added}${stats.removed > 0 ? ` -${stats.removed}` : ''}）` : '已写入文件';
  }
  if (name === 'file.edit') {
    const stats = countDiffStats(diff);
    return stats ? `已局部更新（+${stats.added} -${stats.removed}）` : '已局部更新';
  }
  if (name === 'bash.exec') {
    if (!trimmed || trimmed === '(no output)') return '命令执行完成（无标准输出）';
    const firstLine = trimmed.split('\n').map((l) => l.trim()).find(Boolean) ?? '';
    return firstLine.slice(0, 120);
  }
  if (name === 'code.search') {
    if (!trimmed || trimmed === '(no matches)') return '未命中匹配项';
    const lines = trimmed.split('\n').filter(Boolean);
    const files = [...new Set(lines.map((l) => l.split(':')[0]).filter(Boolean))];
    return files.length > 0
      ? `命中 ${lines.length} 处 · 涉及 ${files.slice(0, 4).join(', ')}${files.length > 4 ? ` 等 ${files.length} 个文件` : ''}`
      : trimmed.slice(0, 120);
  }
  if (name === 'web.search') {
    return trimmed ? trimmed.slice(0, 140) : '网络检索完成';
  }

  // Internal kernel tools: translate JSON receipts into clear human-readable explanations
  const parsed = tryParseJson(trimmed);
  if (parsed && !Array.isArray(parsed)) {
    if (name === 'task.create') {
      return `已建单 ${String(parsed.taskId ?? '')}，当前负责人绑定为 ${humanizeActor(parsed.currentOwner)}（锁版本 #${String(parsed.ownerEpoch ?? 1)}）`;
    }
    if (name === 'task.update') {
      return `已同步任务 ${String(parsed.taskId ?? '')} 进度（阶段：${humanizeStage(parsed.stage)}）`;
    }
    if (name === 'task.handoff') {
      return `负责人已原子切换至 ${humanizeActor(parsed.currentOwner)}，进入「${humanizeStage(parsed.stage)}」（锁版本 #${String(parsed.ownerEpoch ?? '')}）`;
    }
    if (name === 'task.close') {
      return `已由 ${humanizeActor(parsed.closedBy)} 验收关闭任务 ${String(parsed.taskId ?? '')}（锁版本 #${String(parsed.ownerEpoch ?? '')}）`;
    }
    if (name === 'comm.send') {
      return `协作消息已投递（序号 #${String(parsed.seq ?? '')}${parsed.deduplicated ? '，命中幂等去重' : ''}）`;
    }
    if (name === 'board.read') {
      const tasks = Array.isArray(parsed.tasks) ? parsed.tasks.length : 0;
      const todos = Array.isArray(parsed.todos) ? parsed.todos.length : 0;
      return `项目看板共 ${tasks} 个任务、${todos} 项待办`;
    }
    if (name === 'patrol.status') {
      const agents = Array.isArray(parsed.agents) ? parsed.agents.length : 0;
      return `独立巡检池运行中 ${String(parsed.activePatrols ?? 0)} 个，已配置 ${agents} 个角色周期`;
    }
    if (name === 'memory.commit_default') {
      return `已直接写入项目记忆库（${String(parsed.memoryId ?? '')} · ${MEMORY_CAT_MAP[String(parsed.category ?? '')] ?? '默认总结'}）`;
    }
    if (name === 'memory.propose_approval') {
      return `已推送至用户收件箱与待办列表等待审批（${String(parsed.candidateId ?? '')}）`;
    }
  }
  if (parsed && Array.isArray(parsed) && name === 'comm.inbox') {
    return parsed.length === 0 ? '收件箱暂无待处理协作消息' : `从收件箱读取到 ${parsed.length} 条协作消息`;
  }

  return trimmed ? trimmed.slice(0, 140) : undefined;
}

export function resolveToolSemantic(input: {
  readonly name: string;
  readonly arguments?: Record<string, unknown>;
  readonly output?: string;
  readonly ok?: boolean;
  readonly semantic?: ToolSemantic;
  readonly diff?: string;
}): ToolSemantic {
  if (input.semantic && input.semantic.title && input.semantic.action) {
    return input.semantic;
  }
  const args = input.arguments ?? {};
  const normalizedName =
    input.name === 'shell' || input.name === 'bash' || input.name === 'exec_command'
      ? 'bash.exec'
      : input.name === 'read_file'
        ? 'file.read'
        : input.name === 'write_file'
          ? 'file.write'
          : input.name === 'edit_file'
            ? 'file.edit'
            : input.name === 'grep_search' || input.name === 'search_files'
              ? 'code.search'
              : input.name;

  const path = typeof args.path === 'string' ? args.path.trim() : (typeof args.file_path === 'string' ? args.file_path.trim() : '');
  const query = typeof args.query === 'string' ? args.query.trim() : (typeof args.pattern === 'string' ? args.pattern.trim() : '');
  const cmd = typeof args.command === 'string' ? args.command.trim() : (typeof args.cmd === 'string' ? args.cmd.trim() : '');
  const statusTag = input.ok === false ? '（失败）' : '';

  let computedDiff = input.diff;
  if (!computedDiff && normalizedName === 'file.write' && typeof args.content === 'string') {
    computedDiff = buildLineDiff('', args.content, path || undefined);
  } else if (!computedDiff && normalizedName === 'file.edit') {
    const t = typeof args.target === 'string' ? args.target : (typeof args.old_string === 'string' ? args.old_string : '');
    const r = typeof args.replacement === 'string' ? args.replacement : (typeof args.new_string === 'string' ? args.new_string : '');
    if (t || r) computedDiff = buildLineDiff(t, r, path || undefined);
  }

  const summary = summarizeToolOutput(normalizedName, args, input.output, input.ok, computedDiff);

  switch (normalizedName) {
    case 'file.read': {
      const preview = input.ok !== false && input.output ? input.output.slice(0, 600) : undefined;
      return {
        category: 'read',
        title: `读取文件${statusTag}`,
        action: path ? `读取 ${path}` : formatFullArgs(args),
        ...(path ? { targetPath: path } : {}),
        ...(summary ? { summary } : {}),
        ...(preview ? { preview } : {}),
      };
    }
    case 'file.write': {
      return {
        category: 'write',
        title: `写入文件${statusTag}`,
        action: path ? `写入 ${path}` : formatFullArgs(args),
        ...(path ? { targetPath: path } : {}),
        ...(summary ? { summary } : {}),
        ...(computedDiff ? { diff: computedDiff } : {}),
      };
    }
    case 'file.edit': {
      return {
        category: 'write',
        title: `编辑文件${statusTag}`,
        action: path ? `修改 ${path}` : formatFullArgs(args),
        ...(path ? { targetPath: path } : {}),
        ...(summary ? { summary } : {}),
        ...(computedDiff ? { diff: computedDiff } : {}),
      };
    }
    case 'bash.exec': {
      const parsedShell = parseSimpleShellTarget(cmd);
      const preview = input.ok !== false && input.output && input.output !== '(no output)' ? input.output.slice(0, 600) : undefined;
      if (parsedShell.parsed && parsedShell.title) {
        return {
          category: parsedShell.category,
          title: `${parsedShell.title}${statusTag}`,
          action: '',
          ...(parsedShell.targetPath ? { targetPath: parsedShell.targetPath } : {}),
          ...(summary ? { summary } : {}),
          ...(preview ? { preview } : {}),
        };
      }
      // Fallback rule: when target file cannot be cleanly extracted, list the FULL command/arguments verbatim!
      return {
        category: parsedShell.category,
        title: `执行命令${statusTag}`,
        action: cmd || formatFullArgs(args),
        ...(parsedShell.targetPath ? { targetPath: parsedShell.targetPath } : {}),
        ...(summary ? { summary } : {}),
        ...(preview ? { preview } : {}),
      };
    }
    case 'code.search': {
      const scopeDir = path ? `（范围：${path}）` : '';
      return {
        category: 'search',
        title: `检索代码${statusTag}`,
        action: query ? `搜索 "${query}"${scopeDir}` : formatFullArgs(args),
        ...(path ? { targetPath: path } : {}),
        ...(summary ? { summary } : {}),
      };
    }
    case 'web.search':
      return {
        category: 'search',
        title: `网络检索${statusTag}`,
        action: query ? `查询 "${query}"` : formatFullArgs(args),
        ...(summary ? { summary } : {}),
      };

    // Internal Kernel Tools: explain clearly in human terms what business/governance action occurred!
    case 'task.create': {
      const title = typeof args.title === 'string' ? args.title : '';
      const directive = typeof args.directive === 'string' ? args.directive : '';
      const target = humanizeActor(args.toAgentKey);
      const parentTag = typeof args.parentTaskId === 'string' && args.parentTaskId ? `（子任务挂靠 ${args.parentTaskId}）` : '';
      return {
        category: 'control',
        title: `${parentTag ? '创建并派发子任务' : '创建并派发任务'}${statusTag}`,
        action: `新建「${title || '未命名任务'}」${parentTag} → 交由 ${target} 负责执行${directive ? `：${directive}` : ''}`,
        ...(summary ? { summary } : {}),
      };
    }
    case 'task.update': {
      const tId = typeof args.taskId === 'string' && args.taskId ? `任务 ${args.taskId} ` : '';
      const note = typeof args.progressNote === 'string' ? args.progressNote : formatFullArgs(args);
      const st = typeof args.stage === 'string' ? `（阶段：${humanizeStage(args.stage)}）` : '';
      return {
        category: 'control',
        title: `同步任务执行进度${statusTag}`,
        action: `${tId}${st}更新说明：${note}`,
        ...(summary ? { summary } : {}),
      };
    }
    case 'task.handoff': {
      const tId = typeof args.taskId === 'string' && args.taskId ? `任务 ${args.taskId} ` : '当前任务';
      const to = humanizeActor(args.toOwner);
      const st = humanizeStage(args.stage);
      const reason = typeof args.reason === 'string' && args.reason ? ` · 原因：${args.reason}` : '';
      const note = typeof args.progressNote === 'string' && args.progressNote ? ` · 交接说明：${args.progressNote}` : '';
      return {
        category: 'control',
        title: `原子移交任务负责人${statusTag}`,
        action: `将${tId}的当前负责人移交至 ${to}，推进至「${st}」阶段${reason}${note}`,
        ...(summary ? { summary } : {}),
      };
    }
    case 'task.close': {
      const tId = typeof args.taskId === 'string' && args.taskId ? ` ${args.taskId}` : '';
      const outcomeLabel = args.outcome === 'failed' ? '失败终止' : args.outcome === 'stopped' ? '主动停止' : '验收通过';
      const closeSum = typeof args.summary === 'string' && args.summary ? `：${args.summary}` : '';
      return {
        category: 'control',
        title: `验收并关闭任务${statusTag}`,
        action: `以「${outcomeLabel}」结论正式关闭任务${tId}${closeSum}`,
        ...(summary ? { summary } : {}),
      };
    }
    case 'task.inspect': {
      const tId = typeof args.taskId === 'string' && args.taskId ? args.taskId : '当前任务';
      return {
        category: 'read',
        title: `检查任务与隐式执行状态${statusTag}`,
        action: `查看 ${tId} 的负责人、空闲时长、最近步骤与检查点`,
        ...(summary ? { summary } : {}),
      };
    }
    case 'task.resume': {
      const tId = typeof args.taskId === 'string' && args.taskId ? args.taskId : '当前任务';
      const guide = typeof args.guidance === 'string' && args.guidance.trim() ? `（附带指引：${args.guidance.trim()}）` : '';
      return {
        category: 'control',
        title: `原路恢复并推动任务${statusTag}`,
        action: `唤醒 ${tId} 从最近检查点继续执行${guide}`,
        ...(summary ? { summary } : {}),
      };
    }
    case 'comm.send': {
      const to = humanizeActor(args.toAgentKey);
      const subj = typeof args.subject === 'string' && args.subject ? `「${args.subject}」` : '';
      const body = typeof args.body === 'string' ? args.body : '';
      const tId = typeof args.taskId === 'string' && args.taskId ? `（关联任务 ${args.taskId}）` : '';
      return {
        category: 'control',
        title: `发送内部协作消息${statusTag}`,
        action: `向 ${to} 发送消息${subj}${tId}${body ? `：${body}` : ''}`,
        ...(summary ? { summary } : {}),
      };
    }
    case 'comm.inbox': {
      const ack = typeof args.ackMessageId === 'string' && args.ackMessageId ? `确认消息回执 ${args.ackMessageId}，并` : '';
      const scope = args.unprocessedOnly === true ? '未读/未处理' : '收件箱';
      const tId = typeof args.taskId === 'string' && args.taskId ? `（筛选任务 ${args.taskId}）` : '';
      return {
        category: 'read',
        title: `查收内部协作收件箱${statusTag}`,
        action: `${ack}读取当前角色的${scope}消息${tId}`,
        ...(summary ? { summary } : {}),
      };
    }
    case 'board.read': {
      const pId = typeof args.projectId === 'string' && args.projectId ? `（项目 ${args.projectId}）` : '';
      return {
        category: 'read',
        title: `查看项目任务看板${statusTag}`,
        action: `读取项目任务列表、实时负责人归属与待办清单${pId}`,
        ...(summary ? { summary } : {}),
      };
    }
    case 'patrol.status':
      return {
        category: 'read',
        title: `检查独立周期巡检状态${statusTag}`,
        action: '查看各 Agent 周期巡检开关、间隔配置与上次巡检时间',
        ...(summary ? { summary } : {}),
      };
    case 'memory.commit_default': {
      const cat = MEMORY_CAT_MAP[String(args.category ?? '')] ?? '阶段总结';
      const title = typeof args.title === 'string' ? args.title : '';
      const content = typeof args.content === 'string' ? args.content : '';
      return {
        category: 'write',
        title: `沉淀项目默认记忆${statusTag}`,
        action: `向项目记忆库直接写入 [${cat}]「${title}」${content ? `：${content}` : ''}`,
        ...(summary ? { summary } : {}),
      };
    }
    case 'memory.propose_approval': {
      const cat = MEMORY_CAT_MAP[String(args.category ?? '')] ?? '项目记忆';
      const title = typeof args.title === 'string' ? args.title : '';
      const content = typeof args.content === 'string' ? args.content : '';
      return {
        category: 'control',
        title: `提交待审批记忆条目${statusTag}`,
        action: `将 [${cat}]「${title}」推送至用户收件箱与待办列表等待审批${content ? `：${content}` : ''}`,
        ...(summary ? { summary } : {}),
      };
    }
    case 'permission.request': {
      const scope = typeof args.scope === 'string' ? args.scope : 'operation';
      const resource = typeof args.resource === 'string' ? args.resource : '';
      const reason = typeof args.reason === 'string' ? args.reason : '';
      return {
        category: 'control',
        title: `请求授予权限${statusTag}`,
        action: `申请 ${scope} 权限（${resource}）${reason ? `：${reason}` : ''}`,
        ...(summary ? { summary } : {}),
      };
    }
    case 'ask.user': {
      const q = typeof args.question === 'string' ? args.question : formatFullArgs(args);
      const opts = Array.isArray(args.options)
        ? args.options
            .map((o) => (typeof o === 'object' && o !== null && 'label' in o ? String((o as { label: unknown }).label) : ''))
            .filter(Boolean)
        : [];
      return {
        category: 'control',
        title: '向用户发起确认询问',
        action: `${q}${opts.length > 0 ? `（可选：${opts.join(' / ')}）` : ''}`,
      };
    }
    case 'turn.end': {
      const rb = (args.rollback as { shouldRollback?: boolean; reason?: string } | undefined)?.shouldRollback === true;
      const reason = (args.rollback as { reason?: string } | undefined)?.reason;
      const concl =
        (typeof args.userSummary === 'string' && args.userSummary.trim()) ||
        (typeof args.result === 'string' && args.result.trim()) ||
        (typeof args.summary === 'string' && args.summary.trim()) ||
        '提交当轮检查点';
      return {
        category: 'control',
        title: rb ? '记录失败探索并回退重算' : '汇总本轮结论并收口检查点',
        action: rb ? `回退原因：${reason || concl}` : concl,
      };
    }
    default:
      return {
        category: 'command',
        title: `调用工具 ${input.name}${statusTag}`,
        action: formatFullArgs(args),
        ...(summary ? { summary } : {}),
      };
  }
}
