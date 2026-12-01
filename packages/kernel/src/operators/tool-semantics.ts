import type { ToolSemantic } from '../types.js';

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
}): ToolSemantic {
  if (input.semantic && input.semantic.title && input.semantic.action) {
    return input.semantic;
  }
  const args = input.arguments ?? {};
  const path = typeof args.path === 'string' ? args.path : '';
  const query = typeof args.query === 'string' ? args.query : '';
  const cmd = typeof args.command === 'string' ? args.command : '';
  const statusTag = input.ok === false ? '（失败）' : '';

  switch (input.name) {
    case 'file.read':
      return {
        title: `读取文件${statusTag}`,
        action: path ? `读取 ${path}` : '读取工作区文件',
        ...(input.output ? { summary: input.output.slice(0, 120) } : {}),
      };
    case 'file.write':
      return {
        title: `写入文件${statusTag}`,
        action: path ? `写入 ${path}` : '写入工作区文件',
        ...(input.output ? { summary: input.output.slice(0, 120) } : {}),
      };
    case 'file.edit':
      return {
        title: `编辑文件${statusTag}`,
        action: path ? `修改 ${path}` : '修改工作区文件',
        ...(input.output ? { summary: input.output.slice(0, 120) } : {}),
      };
    case 'bash.exec':
      return {
        title: `执行命令${statusTag}`,
        action: cmd ? `运行 ${cmd.slice(0, 60)}` : '运行终端命令',
        ...(input.output ? { summary: input.output.slice(0, 120) } : {}),
      };
    case 'code.search':
      return {
        title: `检索代码${statusTag}`,
        action: query ? `搜索 "${query.slice(0, 50)}"` : '检索工作区代码',
        ...(input.output ? { summary: input.output.slice(0, 120) } : {}),
      };
    case 'web.search':
      return {
        title: `网络检索${statusTag}`,
        action: query ? `查询 "${query.slice(0, 50)}"` : '执行网络检索',
        ...(input.output ? { summary: input.output.slice(0, 120) } : {}),
      };
    case 'ask.user':
      return {
        title: '等待用户确认',
        action: typeof args.question === 'string' ? args.question.slice(0, 80) : '向用户询问补充信息',
      };
    case 'turn.end':
      return {
        title: '汇总本轮检查点',
        action: typeof args.summary === 'string' ? args.summary.slice(0, 80) : '提交当前 live turn 压缩检查点',
      };
    default:
      return {
        title: `执行操作${statusTag}`,
        action: `调用 ${input.name}`,
        ...(input.output ? { summary: input.output.slice(0, 120) } : {}),
      };
  }
}
