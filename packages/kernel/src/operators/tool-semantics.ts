import type { ToolCategory, ToolSemantic } from '../types.js';

export function buildLineDiff(before: string, after: string, filePath?: string): string {
  const oldLines = before ? before.split('\n') : [];
  const newLines = after ? after.split('\n') : [];
  const header = filePath ? [`--- a/${filePath}`, `+++ b/${filePath}`] : [];
  const diffLines: string[] = [];
  const maxLines = Math.max(oldLines.length, newLines.length);
  for (let i = 0; i < maxLines && diffLines.length < 40; i += 1) {
    const o = oldLines[i];
    const n = newLines[i];
    if (o === n) continue;
    if (o !== undefined) diffLines.push(`- ${o}`);
    if (n !== undefined) diffLines.push(`+ ${n}`);
  }
  if (maxLines > 40) diffLines.push('... (diff truncated)');
  return [...header, ...diffLines].join('\n');
}

function classifyBashCommand(cmd: string): { category: ToolCategory; targetPath?: string } {
  const trimmed = cmd.trim();
  if (/(?:^|\s)(?:rg|grep|ag)\b/.test(trimmed)) return { category: 'search' };
  const redirMatch = /(?:>>?|\btee\s+(?:-a\s+)?)\s*([^\s;&|]+)/.exec(trimmed);
  if (redirMatch || /\b(?:touch|mkdir|rm|mv|cp)\b/.test(trimmed)) {
    return { category: 'write', ...(redirMatch?.[1] ? { targetPath: redirMatch[1] } : {}) };
  }
  const readMatch = /^(?:cat|head|tail|sed\s+-n|less|stat|wc)\s+(?:-[^\s]+\s+)*([^\s;&|]+)/.exec(trimmed);
  if (readMatch || /^(?:ls|find)\b/.test(trimmed)) {
    return { category: 'read', ...(readMatch?.[1] ? { targetPath: readMatch[1] } : {}) };
  }
  return { category: 'command' };
}

function describeBashCommand(cmd: string, statusTag: string): string {
  const trimmed = cmd.trim();
  if (!trimmed) return `终端操作${statusTag}`;
  const readMatch = /^(?:cat|head|tail|sed\s+-n|less)\s+(?:-[^\s]+\s+)*([^\s;&|]+)/.exec(trimmed);
  if (readMatch?.[1]) return `查看 ${readMatch[1]}${statusTag}`;
  const lsMatch = /^(?:ls|find)\s*(.*)$/.exec(trimmed);
  if (lsMatch) return `列出目录${lsMatch[1] ? ` ${lsMatch[1].slice(0, 40)}` : ''}${statusTag}`;
  const searchMatch = /(?:^|\s)(?:rg|grep|ag)\s+(?:-[^\s]+\s+)*([^\s;&|]+)/.exec(trimmed);
  if (searchMatch?.[1]) return `搜索 ${searchMatch[1].slice(0, 40)}${statusTag}`;
  if (/^git\s+status\b/.test(trimmed)) return `检查 Git 状态${statusTag}`;
  if (/^git\s+diff\b/.test(trimmed)) return `查看 Git 变更${statusTag}`;
  if (/^git\s+log\b/.test(trimmed)) return `查看提交历史${statusTag}`;
  if (/\b(?:pnpm|npm|yarn|vitest|jest|node\s+--test)\b.*\btest\b/.test(trimmed)) return `运行测试：${trimmed.slice(0, 48)}${statusTag}`;
  if (/\b(?:pnpm|npm|yarn)\s+(?:run\s+)?build\b/.test(trimmed)) return `构建项目：${trimmed.slice(0, 48)}${statusTag}`;
  const redirMatch = /(?:>>?|\btee\s+(?:-a\s+)?)\s*([^\s;&|]+)/.exec(trimmed);
  if (redirMatch?.[1]) return `写入 ${redirMatch[1]}${statusTag}`;
  return `${trimmed.slice(0, 72)}${statusTag}`;
}

function formatErrorSummary(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.startsWith('SANDBOX_PATH_APPROVAL_REQUIRED: ')) {
    return `需用户授权新路径：${trimmed.slice('SANDBOX_PATH_APPROVAL_REQUIRED: '.length).trim()}`;
  }
  if (trimmed.startsWith('TASK_CLOSE_FORBIDDEN:')) return '权限拦截：仅任务创建者或项目管理者可关闭任务';
  if (trimmed.startsWith('TASK_CAS_CONFLICT:')) return '并发冲突：任务负责人版本号已变更';
  if (trimmed.includes('sandbox: read-only')) return '只读沙箱拦截了写入或命令执行';
  if (trimmed.includes('sandbox protects control file')) return '沙箱保护控制面文件，禁止修改';
  if (trimmed.includes('ENOENT')) return '目标文件或目录不存在';
  if (trimmed.includes('Invalid JSON arguments')) return '工具参数 JSON 格式错误';
  const lastLine = trimmed.split('\n').map((l) => l.trim()).filter(Boolean).at(-1) ?? trimmed;
  return lastLine.slice(0, 120);
}

function summarizeToolOutput(
  name: string,
  _args: Record<string, unknown>,
  output: string | undefined,
  ok: boolean | undefined,
): string | undefined {
  if (output === undefined) return undefined;
  if (ok === false) return formatErrorSummary(output);
  const trimmed = output.trim();
  if (name === 'file.read') {
    const firstLine = trimmed.split('\n').map((l) => l.trim()).find(Boolean);
    return firstLine ? firstLine.slice(0, 90) : undefined;
  }
  if (name === 'file.write') return '已写入文件';
  if (name === 'file.edit') return '已局部更新';
  if (name === 'bash.exec') {
    if (!trimmed || trimmed === '(no output)') return '无输出';
    const firstLine = trimmed.split('\n').map((l) => l.trim()).find(Boolean) ?? '';
    return firstLine.slice(0, 100);
  }
  if (name === 'code.search') {
    if (!trimmed || trimmed === '(no matches)') return '未命中匹配';
    const files = [...new Set(trimmed.split('\n').map((l) => l.split(':')[0]).filter(Boolean))];
    return files.length > 0 ? `涉及 ${files.slice(0, 3).join(', ')}` : trimmed.slice(0, 100);
  }
  if (name === 'web.search') return trimmed ? trimmed.slice(0, 120) : '检索完成';
  return trimmed ? trimmed.slice(0, 120) : undefined;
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
  const normalizedName = input.name === 'shell' || input.name === 'bash' || input.name === 'exec_command'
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
  const path = typeof args.path === 'string' ? args.path : (typeof args.file_path === 'string' ? args.file_path : '');
  const query = typeof args.query === 'string' ? args.query : '';
  const cmd = typeof args.command === 'string' ? args.command : (typeof args.cmd === 'string' ? args.cmd : '');
  const statusTag = input.ok === false ? '（失败）' : '';
  const summary = summarizeToolOutput(normalizedName, args, input.output, input.ok);

  switch (normalizedName) {
    case 'file.read': {
      const preview = input.ok !== false && input.output ? input.output.slice(0, 400) : undefined;
      return {
        category: 'read',
        title: `读取文件${statusTag}`,
        action: path ? `读取 ${path}` : '读取工作区文件',
        ...(path ? { targetPath: path } : {}),
        ...(summary ? { summary } : {}),
        ...(preview ? { preview } : {}),
      };
    }
    case 'file.write': {
      const content = typeof args.content === 'string' ? args.content : '';
      const diff = input.diff ?? (content ? buildLineDiff('', content, path || undefined) : undefined);
      return {
        category: 'write',
        title: `写入文件${statusTag}`,
        action: path ? `写入 ${path}` : '写入工作区文件',
        ...(path ? { targetPath: path } : {}),
        ...(summary ? { summary } : {}),
        ...(diff ? { diff } : {}),
      };
    }
    case 'file.edit': {
      const target = typeof args.target === 'string' ? args.target : '';
      const replacement = typeof args.replacement === 'string' ? args.replacement : '';
      const diff = input.diff ?? ((target || replacement) ? buildLineDiff(target, replacement, path || undefined) : undefined);
      return {
        category: 'write',
        title: `编辑文件${statusTag}`,
        action: path ? `修改 ${path}` : '修改工作区文件',
        ...(path ? { targetPath: path } : {}),
        ...(summary ? { summary } : {}),
        ...(diff ? { diff } : {}),
      };
    }
    case 'bash.exec': {
      const cls = classifyBashCommand(cmd);
      const preview = input.ok !== false && input.output && input.output !== '(no output)' ? input.output.slice(0, 400) : undefined;
      return {
        category: cls.category,
        title: describeBashCommand(cmd, statusTag),
        action: '',
        ...(cls.targetPath ? { targetPath: cls.targetPath } : {}),
        ...(summary ? { summary } : {}),
        ...(preview ? { preview } : {}),
      };
    }
    case 'code.search':
      return {
        category: 'search',
        title: `检索代码${statusTag}`,
        action: query ? `搜索 "${query.slice(0, 50)}"` : '检索工作区代码',
        ...(summary ? { summary } : {}),
      };
    case 'web.search':
      return {
        category: 'search',
        title: `网络检索${statusTag}`,
        action: query ? `查询 "${query.slice(0, 50)}"` : '执行网络检索',
        ...(summary ? { summary } : {}),
      };
    case 'task.create':
      return {
        category: 'control',
        title: `创建任务${statusTag}`,
        action: typeof args.title === 'string' ? `建单：${args.title.slice(0, 60)}` : '创建新任务并绑定负责人',
        ...(summary ? { summary } : {}),
      };
    case 'task.update':
      return {
        category: 'control',
        title: `更新任务进度${statusTag}`,
        action: typeof args.progressNote === 'string' ? args.progressNote.slice(0, 70) : '同步任务执行进度',
        ...(summary ? { summary } : {}),
      };
    case 'task.handoff':
      return {
        category: 'control',
        title: `原子移交负责人${statusTag}`,
        action: typeof args.toOwner === 'string' ? `移交至 ${args.toOwner}` : '更新当前任务负责人',
        ...(summary ? { summary } : {}),
      };
    case 'task.close':
      return {
        category: 'control',
        title: `验收关闭任务${statusTag}`,
        action: typeof args.summary === 'string' ? args.summary.slice(0, 70) : '完成核验并关闭任务',
        ...(summary ? { summary } : {}),
      };
    case 'comm.send':
      return {
        category: 'control',
        title: `发送协作消息${statusTag}`,
        action: typeof args.toAgentKey === 'string' ? `投递至 ${args.toAgentKey}` : '发送内部消息',
        ...(summary ? { summary } : {}),
      };
    case 'comm.inbox':
      return {
        category: 'read',
        title: `读取收件箱${statusTag}`,
        action: '检查待处理协作消息',
        ...(summary ? { summary } : {}),
      };
    case 'board.read':
      return {
        category: 'read',
        title: `查看项目看板${statusTag}`,
        action: '读取任务状态与当前负责人',
        ...(summary ? { summary } : {}),
      };
    case 'patrol.status':
      return {
        category: 'read',
        title: `查看巡检状态${statusTag}`,
        action: '检查各周期巡检运行记录',
        ...(summary ? { summary } : {}),
      };
    case 'memory.commit_default':
      return {
        category: 'write',
        title: `写入项目记忆${statusTag}`,
        action: typeof args.title === 'string' ? args.title.slice(0, 60) : '沉淀项目默认总结',
        ...(summary ? { summary } : {}),
      };
    case 'memory.propose_approval':
      return {
        category: 'control',
        title: `提交待审记忆${statusTag}`,
        action: typeof args.title === 'string' ? `待审批：${args.title.slice(0, 56)}` : '推送至用户收件箱与待办审批',
        ...(summary ? { summary } : {}),
      };
    case 'ask.user':
      return {
        category: 'control',
        title: '等待用户确认',
        action: typeof args.question === 'string' ? args.question.slice(0, 80) : '向用户询问补充信息',
      };
    case 'turn.end':
      return {
        category: 'control',
        title: '汇总本轮检查点',
        action: typeof args.summary === 'string' ? args.summary.slice(0, 80) : '提交当前 live turn 压缩检查点',
      };
    default:
      return {
        category: 'command',
        title: `执行操作${statusTag}`,
        action: `调用 ${input.name}`,
        ...(summary ? { summary } : {}),
      };
  }
}
