/**
 * Operator layer: sole owner of shell/tool display normalization and inspection markup.
 * Driven by declarative grammar & tool display tables hydrated from `/api/system/ui-schema`
 * (`shellGrammar`) and verified 1:1 against Rust `shell_semantic.rs` in `arch-gates`.
 */

import { esc } from './op-table.js';
import { resolveRegisteredOperationId } from './operation-registry.js';
const escHtml = esc;

const liveShellGrammar = {
  wrapperTools: new Set(['exec_command', 'shell', 'run_command', 'bash', 'sh', 'zsh', 'exec']),
  setupBuiltins: new Set(['cd', 'pushd', 'popd', 'export', 'unset', 'set', 'source', '.', 'true', ':', 'umask']),
  subcommandClis: new Set([
    'git', 'cargo', 'npm', 'pnpm', 'yarn', 'npx', 'uv', 'pip', 'pip3', 'docker', 'kubectl', 'gh',
    'brew', 'tmux', 'collab', 'zterm', 'rustup', 'go', 'dotnet', 'aws', 'gcloud', 'systemctl', 'launchctl',
  ]),
  preValueFlags: {
    git: new Set(['-C', '-c', '--git-dir', '--work-tree', '--namespace']),
    cargo: new Set(['--manifest-path', '-C', '--config', '-Z']),
    npm: new Set(['--dir', '-C', '--prefix', '--filter', '-F']),
    pnpm: new Set(['--dir', '-C', '--prefix', '--filter', '-F']),
    yarn: new Set(['--dir', '-C', '--prefix', '--filter', '-F']),
    docker: new Set(['-H', '--context', '-n', '--namespace', '-f', '--kubeconfig']),
    kubectl: new Set(['-H', '--context', '-n', '--namespace', '-f', '--kubeconfig']),
    tmux: new Set(['-S', '-L', '-f']),
  },
};

export function hydrateShellGrammarFromSchema(grammar) {
  if (!grammar || typeof grammar !== 'object') return false;
  if (Array.isArray(grammar.wrapperTools)) liveShellGrammar.wrapperTools = new Set(grammar.wrapperTools);
  if (Array.isArray(grammar.setupBuiltins)) liveShellGrammar.setupBuiltins = new Set(grammar.setupBuiltins);
  if (Array.isArray(grammar.subcommandClis)) liveShellGrammar.subcommandClis = new Set(grammar.subcommandClis);
  if (grammar.preSubcommandValueFlags && typeof grammar.preSubcommandValueFlags === 'object') {
    const nextFlags = {};
    for (const [cli, arr] of Object.entries(grammar.preSubcommandValueFlags)) {
      if (Array.isArray(arr)) nextFlags[cli] = new Set(arr);
    }
    liveShellGrammar.preValueFlags = nextFlags;
  }
  return true;
}

const SHELL_UNWRAP_RULE_TABLE = [
  { tools: new Set(['env']), mode: 'flagPrefix', valueFlags: new Set(['-u', '-C', '-S']), allowEnv: true, extraPos: 0 },
  { tools: new Set(['sudo']), mode: 'flagPrefix', valueFlags: new Set(['-u', '-g', '-p', '-C']), allowEnv: true, extraPos: 0 },
  { tools: new Set(['time', 'nohup', 'command', 'exec']), mode: 'singleToken' },
  { tools: new Set(['nice']), mode: 'singleFlag', valueFlag: '-n' },
  { tools: new Set(['timeout']), mode: 'flagPrefix', valueFlags: new Set(['-k', '-s', '--signal', '--kill-after']), allowEnv: false, extraPos: 1 },
  { tools: new Set(['bash', 'sh', 'zsh']), mode: 'innerShell' },
];

export function isShellWrapperTool(name) {
  return liveShellGrammar.wrapperTools.has(String(name || '').trim());
}

function stripHeredocBodies(cmd) {
  const re = /<<-?\s*['"]?([A-Za-z_][A-Za-z0-9_]*)['"]?/;
  const out = [];
  let terminator = null;
  for (const line of String(cmd || '').split(/\r?\n/)) {
    if (terminator !== null) {
      if (line.trim() === terminator) terminator = null;
      continue;
    }
    out.push(line);
    const m = line.match(re);
    if (m && m[1]) terminator = m[1];
  }
  return out.join('\n');
}

function isEnvAssignment(tok) {
  const eq = tok.indexOf('=');
  return eq > 0 && /^[A-Za-z_][A-Za-z0-9_]*$/.test(tok.slice(0, eq));
}

function toolBasename(raw) {
  const trimmed = String(raw || '').replace(/\/+$/, '');
  const idx = trimmed.lastIndexOf('/');
  return idx >= 0 ? trimmed.slice(idx + 1) : trimmed;
}

function splitShellSegments(cmd) {
  const segments = [];
  let cur = '';
  let inSingle = false;
  let inDouble = false;
  for (let i = 0; i < cmd.length; i += 1) {
    const ch = cmd[i];
    if (inSingle) {
      if (ch === "'") inSingle = false;
      cur += ch;
    } else if (inDouble) {
      if (ch === '\\' && i + 1 < cmd.length) {
        cur += ch + cmd[i + 1];
        i += 1;
      } else {
        if (ch === '"') inDouble = false;
        cur += ch;
      }
    } else if (ch === '\\' && i + 1 < cmd.length) {
      cur += ch + cmd[i + 1];
      i += 1;
    } else if (ch === "'") {
      inSingle = true;
      cur += ch;
    } else if (ch === '"') {
      inDouble = true;
      cur += ch;
    } else if (ch === ';' || ch === '\n' || (ch === '&' && cmd[i + 1] === '&') || ch === '|') {
      const s = cur.trim();
      if (s) segments.push(s);
      cur = '';
      if ((ch === '&' && cmd[i + 1] === '&') || (ch === '|' && cmd[i + 1] === '|')) i += 1;
    } else {
      cur += ch;
    }
  }
  const s = cur.trim();
  if (s) segments.push(s);
  return segments;
}

function tokenizeShellSegment(seg) {
  const tokens = [];
  let cur = '';
  let hasToken = false;
  let inSingle = false;
  let inDouble = false;
  for (let i = 0; i < seg.length; i += 1) {
    const ch = seg[i];
    if (inSingle) {
      if (ch === "'") inSingle = false;
      else cur += ch;
      hasToken = true;
    } else if (inDouble) {
      if (ch === '\\' && i + 1 < seg.length) {
        cur += seg[i + 1];
        i += 1;
      } else if (ch === '"') inDouble = false;
      else cur += ch;
      hasToken = true;
    } else if (ch === '\\' && i + 1 < seg.length) {
      cur += seg[i + 1];
      i += 1;
      hasToken = true;
    } else if (ch === "'") {
      inSingle = true;
      hasToken = true;
    } else if (ch === '"') {
      inDouble = true;
      hasToken = true;
    } else if (/\s/.test(ch)) {
      if (hasToken) {
        tokens.push(cur);
        cur = '';
        hasToken = false;
      }
    } else if (ch === '#' && !hasToken) {
      break;
    } else {
      cur += ch;
      hasToken = true;
    }
  }
  if (hasToken) tokens.push(cur);

  const cleaned = [];
  let skipNext = false;
  for (const tok of tokens) {
    if (skipNext) { skipNext = false; continue; }
    if (['>', '>>', '<', '1>', '2>', '2>>', '&>', '&>>'].includes(tok)) { skipNext = true; continue; }
    if (/^(?:[12&]?>|<)/.test(tok)) continue;
    cleaned.push(tok);
  }
  return cleaned;
}

function unwrapShellTokens(inputTokens, depth = 0) {
  const tokens = inputTokens.slice();
  if (depth > 4) return tokens;
  while (tokens.length > 0) {
    while (tokens.length > 0 && isEnvAssignment(tokens[0])) tokens.shift();
    if (tokens.length === 0) return tokens;
    const base = toolBasename(tokens[0]);
    const rule = SHELL_UNWRAP_RULE_TABLE.find((r) => r.tools.has(base));
    if (!rule) return tokens;
    if (rule.mode === 'singleToken') {
      if (tokens.length > 1) { tokens.shift(); continue; }
      return tokens;
    }
    if (rule.mode === 'singleFlag') {
      const i = tokens[1] === rule.valueFlag ? 3 : (tokens[1]?.startsWith('-') ? 2 : 1);
      if (i < tokens.length) { tokens.splice(0, i); continue; }
      return tokens;
    }
    if (rule.mode === 'flagPrefix') {
      let i = 1;
      while (i < tokens.length) {
        const t = tokens[i];
        if (rule.valueFlags.has(t)) i += 2;
        else if (t.startsWith('-') || (rule.allowEnv && isEnvAssignment(t))) i += 1;
        else break;
      }
      const cut = i + rule.extraPos;
      if (cut < tokens.length) { tokens.splice(0, cut); continue; }
      return tokens;
    }
    let i = 1;
    let hasC = false;
    while (i < tokens.length && tokens[i].startsWith('-')) {
      const f = tokens[i];
      if (f === '-c' || f === '-lc' || f === '-cl' || (!f.startsWith('--') && f.includes('c'))) {
        hasC = true;
        i += 1;
        break;
      }
      i += 1;
    }
    if (hasC && i < tokens.length) {
      const innerToks = pickPrimarySegmentTokens(splitShellSegments(stripHeredocBodies(tokens[i])), depth + 1);
      if (innerToks && innerToks.length > 0) return innerToks;
    }
    return tokens;
  }
  return tokens;
}

function pickPrimarySegmentTokens(segments, depth = 0) {
  let fallback = null;
  for (const seg of segments) {
    const toks = unwrapShellTokens(tokenizeShellSegment(seg), depth);
    if (toks.length === 0) continue;
    if (!fallback) fallback = toks;
    if (!liveShellGrammar.setupBuiltins.has(toolBasename(toks[0]))) return toks;
  }
  return fallback;
}

function parseSegmentIntoShellTool(tokens) {
  if (!tokens || tokens.length === 0) return null;
  const tool = toolBasename(tokens[0]);
  if (!tool) return null;
  const rest = tokens.slice(1);
  let subcommand = null;
  const flags = [];
  const args = [];
  const previewParts = [];

  if (liveShellGrammar.subcommandClis.has(tool)) {
    const valFlags = liveShellGrammar.preValueFlags[tool] || new Set();
    for (let i = 0; i < rest.length; i += 1) {
      const tok = rest[i];
      if (subcommand === null) {
        if (tool === 'cargo' && tok.startsWith('+')) {
          flags.push(tok);
          previewParts.push(tok);
          continue;
        }
        if (tok.startsWith('-')) {
          flags.push(tok);
          previewParts.push(tok);
          if (valFlags.has(tok) && i + 1 < rest.length) {
            i += 1;
            args.push(rest[i]);
            previewParts.push(rest[i]);
          }
          continue;
        }
        subcommand = tok;
        continue;
      }
      (tok.startsWith('-') ? flags : args).push(tok);
      previewParts.push(tok);
    }
  } else {
    for (const tok of rest) {
      (tok.startsWith('-') ? flags : args).push(tok);
      previewParts.push(tok);
    }
  }

  const displayName = subcommand ? `${tool} ${subcommand}` : tool;
  const joined = previewParts.join(' ');
  const argsPreview = previewParts.length > 0 ? (joined.length > 120 ? `${joined.slice(0, 120)}…` : joined) : null;
  const displayCommand = argsPreview ? `${displayName} ${argsPreview}` : displayName;
  return { tool, subcommand, flags, args, displayName, argsPreview, displayCommand, chain: [] };
}

function parseShellCommand(rawCmd) {
  const text = String(rawCmd || '').trim();
  if (!text) return null;
  const segments = splitShellSegments(stripHeredocBodies(text));
  const parsed = parseSegmentIntoShellTool(pickPrimarySegmentTokens(segments, 0));
  if (!parsed) return null;

  const chain = [];
  const chainCommands = [];
  for (const seg of segments) {
    const toks = unwrapShellTokens(tokenizeShellSegment(seg), 0);
    if (toks.length === 0 || liveShellGrammar.setupBuiltins.has(toolBasename(toks[0]))) continue;
    const segParsed = parseSegmentIntoShellTool(toks);
    if (segParsed) {
      chain.push(segParsed.displayName);
      chainCommands.push(segParsed.displayCommand);
    }
  }
  if (chain.length > 1) {
    parsed.displayName = chain.join(' → ');
    parsed.chain = chain;
    parsed.chainCommands = chainCommands;
    const joinedCmds = chainCommands.join(' → ');
    parsed.argsPreview = joinedCmds.length > 160 ? `${joinedCmds.slice(0, 160)}…` : joinedCmds;
    parsed.displayCommand = joinedCmds;
  }
  return parsed;
}

function shortenFilePath(rawPath) {
  const p = String(rawPath || '').trim();
  if (!p) return '';
  const parts = p.split('/').filter(Boolean);
  return parts.length <= 3 ? p : `…/${parts.slice(-3).join('/')}`;
}

function parseArgumentsObject(args) {
  if (!args) return {};
  if (typeof args === 'string') {
    try {
      const parsed = JSON.parse(args);
      return parsed && typeof parsed === 'object' ? parsed : {};
    } catch {
      return {};
    }
  }
  return typeof args === 'object' ? args : {};
}



function pickStr(obj, ...keys) {
  for (const k of keys) {
    const v = obj[k];
    if (typeof v === 'string' && v.trim()) return v.trim();
  }
  return '';
}

function synthesizeEditDiff(path, argsObj) {
  const oldText = String(argsObj.oldText ?? argsObj.old_text ?? '');
  const newText = String(argsObj.newText ?? argsObj.new_text ?? '');
  if (!oldText && !newText) return null;
  const oldLines = oldText ? oldText.split(/\r?\n/) : [];
  const newLines = newText ? newText.split(/\r?\n/) : [];
  const lines = [`--- ${path}`, `+++ ${path}`, `@@ -1,${oldLines.length} +1,${newLines.length} @@`];
  for (const l of oldLines) lines.push(`- ${l}`);
  for (const l of newLines) lines.push(`+ ${l}`);
  return { path, added: newLines.length, removed: oldLines.length, diff: lines.join('\n') };
}

function synthesizeWriteDiff(path, argsObj) {
  const content = String(argsObj.content ?? '');
  if (!content) return null;
  const newLines = content.split(/\r?\n/);
  const preview = newLines.slice(0, 120);
  const lines = [`--- /dev/null`, `+++ ${path}`, `@@ -0,0 +1,${newLines.length} @@`];
  for (const l of preview) lines.push(`+ ${l}`);
  if (newLines.length > preview.length) lines.push(`... (+${newLines.length - preview.length} more lines)`);
  return { path, added: newLines.length, removed: 0, diff: lines.join('\n') };
}

// @table:ui object=ToolLabels kind=tool_label_table module=ui_shell_tool
const TOOL_LABELS = {
  'file.read': '读取文件', read_file: '读取文件', view_file: '读取文件',
  'file.write': '写入文件', write_file: '写入文件',
  'file.edit': '编辑文件', edit_file: '编辑文件',
  'code.search': '代码搜索', grep_search: '代码搜索', find_by_name: '文件查找', list_dir: '列出目录',
  search_web: '网络搜索', 'code.query': '代码查询', 'code.symbols': '符号检索',
  'code.calls': '调用链', 'code.value_flow': '值流分析',
  'task.create': '创建任务', 'task.inspect': '检查任务', 'task.close': '关闭任务',
  'task.set_title': '设置任务标题', 'task.handoff': '移交任务', 'task.resume': '恢复任务',
  'task.update': '更新任务', 'task.accept': '验收交付', 'task.reject': '退回重做',
  'swarm.list': '查看任务列表', 'scope.status': '查看项目状态', 'board.read': '查看看板',
  'swarm.read': '读取任务详情', 'swarm.spawn': '派发子任务', 'swarm.send': '发送消息',
  'swarm.post': '发布进展', 'swarm.board': '查看协作板', 'swarm.model': '切换模型',
  'checkpoint.read': '读取检查点', 'checkpoint.tree': '查看存档树', 'checkpoint.save': '保存存档',
  'checkpoint.load': '恢复存档', 'checkpoint.search': '检索存档', 'checkpoint.edit': '编辑存档',
  'checkpoint.prune': '清理存档',
  'bug.search': '查询缺陷', 'bug.create': '创建缺陷', 'bug.reopen': '重开缺陷', 'bug.update': '更新缺陷',
  'ticket.list': '查看协作单', 'ticket.reject': '驳回协作单',
  'inbox.list': '查看收件箱', 'inbox.claim': '认领消息', 'inbox.complete': '完成消息',
  'comm.inbox': '查看收件箱', 'session.list': '查看会话列表',
  'exec.status': '查看命令状态', 'exec.cancel': '取消后台命令', 'timer.schedule': '设置定时唤醒',
  'patrol.status': '查看巡检状态', 'patrol.list': '查看巡检列表', 'patrol.trigger': '触发巡检',
  'patrol.silence': '静默巡检', 'patrol.create': '创建巡检', 'patrol.update': '更新巡检',
  'patrol.subscribe': '订阅巡检', 'patrol.unsubscribe': '取消订阅巡检', 'patrol.delete': '删除巡检',
  'ask.agent': '向上级请示', 'permission.request': '申请权限',
  'approval.approve': '批准审批', 'approval.reject': '拒绝审批', 'approval.escalate': '升级审批',
  'review.write_report': '写入审查报告', 'memory.commit_default': '写入记忆',
  'remote.machines': '查看远端机器', 'remote.exec': '远端执行命令',
  'browser.nodes': '查看浏览器节点', 'browser.op': '操作浏览器', 'browser.takeover': '移交浏览器',
  'plan.update': '更新计划', 'user.reply': '回复用户',
  'ticket.create': '安排协作', 'ticket.update': '同步协作进展', 'ticket.resolve': '确认交付',
  'comm.send': '同步消息', 'memory.propose_approval': '记忆提案', 'turn.end': '结束本轮', 'ask.user': '询问用户',
};

const FILE_IO_KIND_TABLE = {
  'file.read': 'read', read_file: 'read', view_file: 'read',
  'file.edit': 'edit', edit_file: 'edit',
  'file.write': 'write', write_file: 'write',
};

const GENERIC_SKIP_KEYS = new Set([
  'content', 'Content', 'target', 'Target', 'replacement', 'Replacement',
  'edits', 'Edits', 'purpose', 'directive', 'summary', 'description',
]);

const NON_SHELL_TARGET_SUMMARY_TABLE = [
  {
    match: (n) => n.startsWith('code.') || ['grep_search', 'find_by_name', 'search_web', 'list_dir'].includes(n),
    format: (a, sp) => {
      const q = pickStr(a, 'pattern', 'Pattern', 'query', 'Query', 'symbol', 'name', 'entrySymbol', 'anchorSymbol');
      return q && sp ? `「${q}」· ${sp}` : (q ? `「${q}」` : sp);
    },
  },
  {
    match: (n) => n === 'task.create' || n === 'ticket.create' || n === 'swarm.spawn',
    format: (a) => [pickStr(a, 'subagentRole'), pickStr(a, 'taskKind', 'kind') ? `[${pickStr(a, 'taskKind', 'kind')}]` : '', pickStr(a, 'title')].filter(Boolean).join(' · '),
  },
  {
    match: (n) => n === 'task.set_title',
    format: (a) => pickStr(a, 'title', 'sessionTitle'),
  },
  {
    match: (n) => ['swarm.list', 'scope.status', 'board.read', 'session.list', 'ticket.list', 'inbox.list', 'comm.inbox'].includes(n),
    format: (a) => [
      pickStr(a, 'projectId', 'project_id', 'taskId', 'status'),
      a.onlySubagents ? '仅子任务' : '',
      a.includeHistory ? '含历史' : '',
    ].filter(Boolean).join(' · '),
  },
  {
    match: (n) => ['swarm.read', 'task.inspect', 'task.close', 'checkpoint.read', 'checkpoint.tree', 'checkpoint.load', 'checkpoint.save'].includes(n),
    format: (a) => [
      pickStr(a, 'taskId', 'task_id', 'ticketId', 'ticket_id'),
      pickStr(a, 'checkpointId', 'checkpoint_id', 'label', 'summary'),
    ].filter(Boolean).join(' · '),
  },
  {
    match: (n) => n === 'comm.send' || n === 'swarm.send' || n === 'swarm.post',
    format: (a) => [pickStr(a, 'toAgentKey', 'to'), pickStr(a, 'subject', 'message').slice(0, 48)].filter(Boolean).join(' · '),
  },
  {
    match: (n) => n === 'bug.search' || n === 'checkpoint.search',
    format: (a) => pickStr(a, 'query', 'keyword', 'status', 'projectId'),
  },
  {
    match: (n) => n === 'memory.propose_approval',
    format: (a) => pickStr(a, 'title'),
  },
  {
    match: (n) => n === 'plan.update',
    format: (a) => pickStr(a, 'focus') || (Array.isArray(a.steps) && a.steps.length > 0 ? `共 ${a.steps.length} 个步骤` : '刷新步骤'),
  },
  {
    match: (n) => n === 'user.reply',
    format: (a) => {
      const f = pickStr(a, 'focus');
      const m = pickStr(a, 'message');
      return f || (m.length > 36 ? `${m.slice(0, 36)}…` : m);
    },
  },
  {
    match: (n) => n === 'turn.end',
    format: (a) => pickStr(a, 'outcome'),
  },
  {
    match: (n) => n.startsWith('task.') || n.startsWith('ticket.') || n.startsWith('comm.') || n === 'ask.user',
    format: (a) => [
      pickStr(a, 'subagentRole'),
      pickStr(a, 'taskKind', 'kind') ? `[${pickStr(a, 'taskKind', 'kind')}]` : '',
      pickStr(a, 'taskId', 'ticketId', 'toAgentKey', 'projectId'),
      pickStr(a, 'title', 'subject', 'question', 'outcome', 'status').slice(0, 48),
    ].filter(Boolean).join(' · '),
  },
];

function summarizeGenericArgPairs(argsObj) {
  const pairs = [];
  for (const [k, v] of Object.entries(argsObj)) {
    if (GENERIC_SKIP_KEYS.has(k) || v === null || v === undefined || v === false) continue;
    if (typeof v === 'string' && v.trim()) {
      const val = /path|file/i.test(k) ? shortenFilePath(v) : v.trim().slice(0, 40);
      pairs.push(`${k}=${val}`);
    } else if (typeof v === 'number' || v === true) {
      pairs.push(`${k}=${v}`);
    } else if (Array.isArray(v) && v.length > 0) {
      const preview = v.slice(0, 3).map((x) => (typeof x === 'string' ? shortenFilePath(x) : String(x))).join(',');
      pairs.push(`${k}=[${preview}${v.length > 3 ? ',…' : ''}]`);
    }
    if (pairs.length >= 3) break;
  }
  return pairs.join(' ');
}

export function resolveToolDisplay(name, args, extra = {}) {
  const rawName = String(name || 'tool');
  const argsObj = parseArgumentsObject(args);
  if (isShellWrapperTool(rawName)) {
    const rawCommand = pickStr(argsObj, 'command', 'cmd', 'CommandLine', 'commandLine');
    const reparsed = rawCommand ? parseShellCommand(rawCommand) : null;
    const parsed = (reparsed && Array.isArray(reparsed.chainCommands) && reparsed.chainCommands.length > 1)
      ? reparsed
      : ((extra?.shellTool && extra.shellTool.tool) ? extra.shellTool : reparsed);
    const displayName = (Array.isArray(parsed?.chain) && parsed.chain.length > 1)
      ? parsed.chain.join(' → ')
      : (parsed?.displayName || 'shell-command');
    const argsPreview = parsed?.argsPreview || reparsed?.argsPreview || '';
    return {
      isShell: true,
      kind: 'shell',
      rawName,
      parsed,
      displayName,
      targetLabel: argsPreview,
      argsPreview,
      displayCommand: parsed?.displayCommand || rawCommand || displayName,
      rawCommand,
      filePath: '',
      fileChange: null,
      readInfo: null,
    };
  }

  const canonicalName = resolveRegisteredOperationId(rawName) || rawName;
  const label = TOOL_LABELS[rawName] || TOOL_LABELS[canonicalName] || canonicalName;
  const pathArg = pickStr(
    argsObj,
    'path', 'Path', 'filePath', 'file_path', 'TargetFile', 'AbsolutePath', 'SearchPath', 'DirectoryPath',
    'scope', 'Scope', 'anchorFile', 'anchor_file',
  ) || String(extra?.fileChange?.path || extra?.readInfo?.path || '').trim();
  const shortPath = shortenFilePath(pathArg);
  const ioKind = FILE_IO_KIND_TABLE[rawName];

  if (ioKind === 'read') {
    const startLine = argsObj.startLine ?? argsObj.StartLine ?? argsObj.start_line ?? argsObj.offset;
    const endLine = argsObj.endLine ?? argsObj.EndLine ?? argsObj.end_line
      ?? (typeof startLine === 'number' && typeof argsObj.limit === 'number' ? startLine + argsObj.limit - 1 : undefined);
    const rangeSuffix = typeof startLine === 'number'
      ? (typeof endLine === 'number' ? `:${startLine}-${endLine}` : `:${startLine}`)
      : '';
    const targetLabel = shortPath ? `${shortPath}${rangeSuffix}` : '';
    const readInfo = extra?.readInfo || (typeof extra?.output === 'string' && extra.output
      ? { path: pathArg, lines: extra.output.split(/\r?\n/).length, bytes: extra.output.length }
      : null);
    return {
      isShell: false, kind: 'read', rawName, parsed: null, displayName: label, targetLabel, argsPreview: targetLabel,
      displayCommand: targetLabel ? `${label} ${targetLabel}` : label, rawCommand: '', filePath: pathArg, fileChange: null, readInfo,
    };
  }

  if (ioKind === 'edit' || ioKind === 'write') {
    const fc = extra?.fileChange
      || (ioKind === 'edit' ? synthesizeEditDiff(pathArg || 'file', argsObj) : synthesizeWriteDiff(pathArg || 'file', argsObj));
    return {
      isShell: false, kind: ioKind, rawName, parsed: null, displayName: label, targetLabel: shortPath, argsPreview: shortPath,
      displayCommand: shortPath ? `${label} ${shortPath}` : label, rawCommand: '', filePath: pathArg, fileChange: fc, readInfo: null,
    };
  }

  const summaryName = resolveRegisteredOperationId(rawName) || rawName;
  const rule = NON_SHELL_TARGET_SUMMARY_TABLE.find((r) => r.match(rawName) || (summaryName !== rawName && r.match(summaryName)));
  const targetLabel = (rule ? rule.format(argsObj, shortPath) : '') || shortPath || summarizeGenericArgPairs(argsObj);
  return {
    isShell: false, kind: 'other', rawName, parsed: null, displayName: label, targetLabel, argsPreview: targetLabel,
    displayCommand: targetLabel ? `${label} ${targetLabel}` : label, rawCommand: '', filePath: pathArg,
    fileChange: extra?.fileChange || null, readInfo: null,
  };
}

export function renderToolDiffHtml(fileChange, opts = {}) {
  if (!fileChange || !fileChange.diff) return '';
  const maxLines = opts.maxLines || 160;
  const rawLines = String(fileChange.diff).split(/\r?\n/);
  const visible = rawLines.slice(0, maxLines);
  const path = String(fileChange.path || '').trim();
  const added = Number(fileChange.added || 0);
  const removed = Number(fileChange.removed || 0);
  let oldLn = 0;
  let newLn = 0;
  let hasHunk = false;
  const linesHtml = visible.map((line) => {
    if (line.startsWith('@@')) {
      const m = line.match(/@@\s*-(\d+)(?:,\d+)?\s+\+(\d+)(?:,\d+)?\s*@@/);
      if (m) {
        oldLn = Number(m[1]) || 1;
        newLn = Number(m[2]) || 1;
        hasHunk = true;
      }
      return `<div class="tool-diff-line diff-hunk"><span class="tool-diff-ln"></span><span class="tool-diff-code">${escHtml(line)}</span></div>`;
    }
    if (line.startsWith('+++') || line.startsWith('---')) {
      if (opts.compact) return '';
      return `<div class="tool-diff-line diff-meta"><span class="tool-diff-ln"></span><span class="tool-diff-code">${escHtml(line)}</span></div>`;
    }
    let cls = 'diff-ctx';
    let lnText = '';
    if (line.startsWith('+')) {
      cls = 'diff-add';
      if (hasHunk) { lnText = String(newLn); newLn += 1; }
    } else if (line.startsWith('-')) {
      cls = 'diff-del';
      if (hasHunk) { lnText = String(oldLn); oldLn += 1; }
    } else if (hasHunk) {
      lnText = String(newLn);
      oldLn += 1;
      newLn += 1;
    }
    return `<div class="tool-diff-line ${cls}"><span class="tool-diff-ln">${lnText}</span><span class="tool-diff-code">${escHtml(line || ' ')}</span></div>`;
  }).join('');
  const truncHtml = rawLines.length > maxLines
    ? `<div class="tool-diff-line diff-meta"><span class="tool-diff-ln"></span><span class="tool-diff-code">… 已省略其余 ${rawLines.length - maxLines} 行</span></div>`
    : '';
  const closeBtnHtml = opts.closable && !opts.readOnly
    ? '<button type="button" class="diff-popover-close" data-close-diff-popover="1" aria-label="关闭">×</button>'
    : '';
  const diffFileHeadHtml = opts.readOnly
    ? `<span class="tool-file-label" title="${escHtml(path)}">${escHtml(path || 'diff')}</span>`
    : `<button type="button" class="tool-file-btn" data-open-doc-path="${escHtml(path)}" title="${escHtml(path)}">${escHtml(path || 'diff')}</button>`;
  return `<div class="tool-diff-box${opts.compact ? ' is-popover' : ''}">
    <div class="tool-diff-head">
      ${diffFileHeadHtml}
      <span class="tool-diff-head-right">
        <span class="tool-diff-stats">
          ${added > 0 ? `<span class="diff-stat-add">+${added}</span>` : ''}
          ${removed > 0 ? `<span class="diff-stat-del">-${removed}</span>` : ''}
        </span>
        ${closeBtnHtml}
      </span>
    </div>
    <div class="tool-diff-lines">${linesHtml}${truncHtml}</div>
  </div>`;
}

export function renderToolReadPreviewHtml(filePath, content, readInfo = null, opts = {}) {
  const path = String(filePath || readInfo?.path || '').trim();
  const text = String(content || '');
  const lines = text ? text.split(/\r?\n/) : [];
  const totalLines = Number(readInfo?.lines || lines.length || 0);
  const previewLines = lines.slice(0, 80);
  const bodyHtml = previewLines.length > 0
    ? previewLines.map((line, idx) => `<div class="tool-read-line"><span class="tool-read-ln">${idx + 1}</span><span class="tool-read-code">${escHtml(line || ' ')}</span></div>`).join('')
    : '<div class="tool-diff-line diff-meta">（空文件或等待返回）</div>';
  const truncHtml = lines.length > previewLines.length
    ? `<div class="tool-diff-line diff-meta">… 已预览前 ${previewLines.length} 行（共 ${totalLines} 行）</div>`
    : '';
  const readFileHeadHtml = opts.readOnly
    ? `<span class="tool-file-label" title="${escHtml(path)}">${escHtml(path || 'file')}</span>`
    : `<button type="button" class="tool-file-btn" data-open-doc-path="${escHtml(path)}" title="${escHtml(path)}">${escHtml(path || 'file')}</button>`;
  return `<div class="tool-diff-box tool-read-box">
    <div class="tool-diff-head">
      ${readFileHeadHtml}
      <span class="tool-diff-stats"><span class="muted">${totalLines} 行</span></span>
    </div>
    <div class="tool-diff-lines">${bodyHtml}${truncHtml}</div>
  </div>`;
}

const PARSED_SHELL_PAYLOAD_ROW_TABLE = [
  ['工具', (p) => p?.tool || ''],
  ['子命令', (p) => (p?.tool && p.subcommand ? p.subcommand : '')],
  ['选项', (p) => (p?.tool && Array.isArray(p.flags) && p.flags.length > 0 ? p.flags.join(' ') : '')],
  ['参数', (p) => (p?.tool && Array.isArray(p.args) && p.args.length > 0 ? p.args.join(' ') : '')],
  ['链式命令', (p) => (p?.tool && Array.isArray(p.chain) && p.chain.length > 1 ? p.chain.join(' → ') : '')],
  ['命令', (_p, raw) => raw || ''],
];

export function formatParsedShellPayload(parsed, rawCommand = '') {
  const lines = [];
  for (const [label, read] of PARSED_SHELL_PAYLOAD_ROW_TABLE) {
    const val = read(parsed, rawCommand);
    if (val) lines.push(`${label}: ${val}`);
  }
  return lines.join('\n') || rawCommand || '(无参数)';
}

export function formatDurationMs(ms) {
  const n = Number(ms);
  if (!Number.isFinite(n) || n < 0) return '';
  return n < 1000 ? `${Math.round(n)}ms` : `${(n / 1000).toFixed(1)}s`;
}

export function formatModelTimingSummary(timing) {
  if (!timing || typeof timing !== 'object') return '';
  const total = typeof timing.durationMs === 'number' ? formatDurationMs(timing.durationMs) : '';
  const ttft = typeof timing.ttftMs === 'number' ? formatDurationMs(timing.ttftMs) : '';
  const tps = typeof timing.tokensPerSec === 'number' && timing.tokensPerSec > 0
    ? `${timing.estimated ? '~' : ''}${Math.round(timing.tokensPerSec)}t/s`
    : '';
  const cache = typeof timing.cacheHitRate === 'number' ? `缓${Math.round(timing.cacheHitRate)}%` : '';
  return [total && ttft ? `${total}/首${ttft}` : total, tps, cache].filter(Boolean).join('·');
}

const TIMING_DETAIL_ROW_TABLE = [
  ['本地处理', (loc) => (loc !== null ? formatDurationMs(loc) : '')],
  ['模型总耗时', (_l, mt) => (typeof mt?.durationMs === 'number' ? formatDurationMs(mt.durationMs) : '')],
  ['首字耗时', (_l, mt) => (typeof mt?.ttftMs === 'number' ? formatDurationMs(mt.ttftMs) : '')],
  ['生成速度', (_l, mt) => (typeof mt?.tokensPerSec === 'number' && mt.tokensPerSec > 0 ? `${mt.estimated ? '~' : ''}${mt.tokensPerSec.toFixed(1)} tok/s` : '')],
  ['缓存命中率', (_l, mt) => (typeof mt?.cacheHitRate === 'number' ? `${mt.cacheHitRate.toFixed(1).replace(/\.0$/, '')}%` : '')],
  ['输出 Token', (_l, mt) => (typeof mt?.outputTokens === 'number' && mt.outputTokens > 0 ? `${mt.estimated ? '~' : ''}${mt.outputTokens}` : '')],
  ['模型', (_l, mt) => (mt?.model ? String(mt.model) : '')],
];

export function renderTimingDetailPopoverHtml(payload) {
  const localMs = typeof payload?.localDurationMs === 'number' ? payload.localDurationMs : null;
  const mt = payload?.modelTiming || null;
  const rows = [];
  for (const [k, read] of TIMING_DETAIL_ROW_TABLE) {
    const v = read(localMs, mt);
    if (v) rows.push([k, v]);
  }
  if (rows.length === 0) return '';
  return `<div class="timing-detail-card">
    <div class="timing-detail-head">
      <span>耗时与速度明细</span>
      <button type="button" class="diff-popover-close" data-close-diff-popover="1" aria-label="关闭">×</button>
    </div>
    <div class="timing-detail-rows">
      ${rows.map(([k, v]) => `<div class="timing-detail-row"><span class="muted">${escHtml(k)}</span><span>${escHtml(v)}</span></div>`).join('')}
    </div>
  </div>`;
}

export function renderToolTimingBadgesHtml(localDurationMs, modelTiming, isPending = false) {
  const hasLocal = typeof localDurationMs === 'number';
  const localStr = hasLocal ? formatDurationMs(localDurationMs) : (isPending ? '执行中…' : '');
  const totalStr = typeof modelTiming?.durationMs === 'number' ? formatDurationMs(modelTiming.durationMs) : '';
  const ttftStr = typeof modelTiming?.ttftMs === 'number' ? formatDurationMs(modelTiming.ttftMs) : '';
  const modelDurStr = totalStr && ttftStr ? `${totalStr}/首${ttftStr}` : totalStr;
  const tpsVal = typeof modelTiming?.tokensPerSec === 'number' && modelTiming.tokensPerSec > 0 ? modelTiming.tokensPerSec : 0;
  const tpsStr = tpsVal > 0 ? `${modelTiming.estimated ? '~' : ''}${Math.round(tpsVal)}t/s` : '';
  const hasCache = typeof modelTiming?.cacheHitRate === 'number';
  const cacheStr = hasCache ? `缓${Math.round(modelTiming.cacheHitRate)}%` : '';
  const cacheHigh = hasCache && modelTiming.cacheHitRate >= 50;
  if (!localStr && !modelDurStr && !tpsStr && !cacheStr) return '';

  const payload = (hasLocal || modelTiming)
    ? encodeURIComponent(JSON.stringify({ localDurationMs: hasLocal ? localDurationMs : null, modelTiming: modelTiming || null }))
    : '';
  const payloadAttr = payload ? ` data-timing-popover-payload="${escHtml(payload)}"` : '';
  const tooltipParts = [
    hasLocal ? `本地 ${localStr}` : '',
    totalStr ? `模型 ${totalStr}` : '',
    ttftStr ? `首字 ${ttftStr}` : '',
    tpsVal > 0 ? `${modelTiming.estimated ? '~' : ''}${tpsVal.toFixed(1)} tok/s` : '',
    hasCache ? `缓存 ${modelTiming.cacheHitRate}%` : '',
  ].filter(Boolean);
  const titleAttr = tooltipParts.length > 0 ? ` title="${escHtml(tooltipParts.join(' · '))}"` : '';

  return `<span class="live-tool-timing"${payloadAttr}${titleAttr}>${
    localStr ? `<span class="timing-local${isPending ? '' : ' timing-desktop-only'}">${escHtml(localStr)}</span>` : ''
  }${
    modelDurStr ? `<span class="timing-model timing-desktop-only">${escHtml(modelDurStr)}</span>` : ''
  }${
    tpsStr ? `<span class="timing-tps">${escHtml(tpsStr)}</span>` : ''
  }${
    cacheStr ? `<span class="timing-cache${cacheHigh ? ' is-high' : ''}">${escHtml(cacheStr)}</span>` : ''
  }</span>`;
}
