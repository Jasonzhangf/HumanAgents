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

function formatErrorSummary(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.startsWith('SANDBOX_PATH_APPROVAL_REQUIRED: ')) {
    return `需用户授权新路径：${trimmed.slice('SANDBOX_PATH_APPROVAL_REQUIRED: '.length).trim()}`;
  }
  if (trimmed.includes('sandbox: read-only')) return '只读沙箱拦截了写入或命令执行';
  if (trimmed.includes('sandbox protects control file')) return '沙箱保护控制面文件，禁止修改';
  if (trimmed.includes('ENOENT')) return '目标文件或目录不存在';
  if (trimmed.includes('Invalid JSON arguments')) return '工具参数 JSON 格式错误';
  const lastLine = trimmed.split('\n').map((l) => l.trim()).filter(Boolean).at(-1) ?? trimmed;
  return lastLine.slice(0, 120);
}

function summarizeToolOutput(
  name: string,
  args: Record<string, unknown>,
  output: string | undefined,
  ok: boolean | undefined,
): string | undefined {
  if (output === undefined) return undefined;
  if (ok === false) return formatErrorSummary(output);
  const trimmed = output.trim();
  if (name === 'file.read') {
    const lines = output ? output.split('\n').length : 0;
    const bytes = Buffer.from(output, 'utf8').length;
    return `已读取 ${lines} 行（${bytes} B）`;
  }
  if (name === 'file.write') {
    const content = typeof args.content === 'string' ? args.content : '';
    const lines = content ? content.split('\n').length : 0;
    return `已写入（${lines} 行，${Buffer.from(content, 'utf8').length} B）`;
  }
  if (name === 'file.edit') {
    return '已完成局部替换';
  }
  if (name === 'bash.exec') {
    if (!trimmed || trimmed === '(no output)') return '执行完成（无标准输出）';
    const nonEmpty = trimmed.split('\n').map((l) => l.trim()).filter(Boolean);
    const preview = (nonEmpty[0] ?? '').slice(0, 90);
    return nonEmpty.length > 1 ? `输出 ${nonEmpty.length} 行 · ${preview}` : preview;
  }
  if (name === 'code.search') {
    if (!trimmed || trimmed === '(no matches)') return '未命中任何匹配';
    const lines = trimmed.split('\n').filter(Boolean);
    const files = new Set(lines.map((l) => l.split(':')[0]).filter(Boolean));
    return `命中 ${lines.length} 处匹配（涉及 ${files.size} 个文件）`;
  }
  if (name === 'web.search') {
    return trimmed ? trimmed.slice(0, 120) : '检索完成';
  }
  return trimmed ? trimmed.slice(0, 120) : undefined;
}

/**
 * Resolve human-readable semantic fields for a tool invocation/result.
 * If an explicit `semantic` field is already present, return it directly;
 * otherwise parse from tool name, arguments, and output.
 */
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
  const path = typeof args.path === 'string' ? args.path : '';
  const query = typeof args.query === 'string' ? args.query : '';
  const cmd = typeof args.command === 'string' ? args.command : '';
  const statusTag = input.ok === false ? '（失败）' : '';
  const summary = summarizeToolOutput(input.name, args, input.output, input.ok);

  switch (input.name) {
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
        title: `执行命令${statusTag}`,
        action: cmd ? `运行 ${cmd.slice(0, 60)}` : '运行终端命令',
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
