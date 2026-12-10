/**
 * Operator layer: sole owner of shell/tool display normalization and inspection markup.
 * Exports parsing, diff, read, timing, duration, and tool display projection helpers.
 */

const SHELL_WRAPPER_TOOLS = new Set([
  'exec_command',
  'shell',
  'run_command',
  'bash',
  'sh',
  'zsh',
  'exec',
]);

const SETUP_BUILTINS = new Set([
  'cd',
  'pushd',
  'popd',
  'export',
  'unset',
  'set',
  'source',
  '.',
  'true',
  ':',
  'umask',
]);

const SUBCOMMAND_CLIS = new Set([
  'git',
  'cargo',
  'npm',
  'pnpm',
  'yarn',
  'npx',
  'uv',
  'pip',
  'pip3',
  'docker',
  'kubectl',
  'gh',
  'brew',
  'tmux',
  'collab',
  'zterm',
  'rustup',
  'go',
  'dotnet',
  'aws',
  'gcloud',
  'systemctl',
  'launchctl',
]);

const PRE_SUBCOMMAND_VALUE_FLAGS = {
  git: new Set(['-C', '-c', '--git-dir', '--work-tree', '--namespace']),
  cargo: new Set(['--manifest-path', '-C', '--config', '-Z']),
  pnpm: new Set(['--dir', '-C', '--prefix', '--filter', '-F']),
  npm: new Set(['--dir', '-C', '--prefix', '--filter', '-F']),
  yarn: new Set(['--dir', '-C', '--prefix', '--filter', '-F']),
  docker: new Set(['-H', '--context', '-n', '--namespace', '-f', '--kubeconfig']),
  kubectl: new Set(['-H', '--context', '-n', '--namespace', '-f', '--kubeconfig']),
  tmux: new Set(['-S', '-L', '-f']),
};

export function isShellWrapperTool(name) {
  return SHELL_WRAPPER_TOOLS.has(String(name || '').trim());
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
  if (eq <= 0) return false;
  return /^[A-Za-z_][A-Za-z0-9_]*$/.test(tok.slice(0, eq));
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
      continue;
    }
    if (inDouble) {
      if (ch === '\\' && i + 1 < cmd.length) {
        cur += ch + cmd[i + 1];
        i += 1;
        continue;
      }
      if (ch === '"') inDouble = false;
      cur += ch;
      continue;
    }
    if (ch === '\\' && i + 1 < cmd.length) {
      cur += ch + cmd[i + 1];
      i += 1;
    } else if (ch === "'") {
      inSingle = true;
      cur += ch;
    } else if (ch === '"') {
      inDouble = true;
      cur += ch;
    } else if (ch === ';' || ch === '\n') {
      const s = cur.trim();
      if (s) segments.push(s);
      cur = '';
    } else if (ch === '&' && cmd[i + 1] === '&') {
      const s = cur.trim();
      if (s) segments.push(s);
      cur = '';
      i += 1;
    } else if (ch === '|') {
      const s = cur.trim();
      if (s) segments.push(s);
      cur = '';
      if (cmd[i + 1] === '|') i += 1;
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
      continue;
    }
    if (inDouble) {
      if (ch === '\\' && i + 1 < seg.length) {
        cur += seg[i + 1];
        i += 1;
      } else if (ch === '"') {
        inDouble = false;
      } else {
        cur += ch;
      }
      hasToken = true;
      continue;
    }
    if (ch === '\\' && i + 1 < seg.length) {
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
    if (skipNext) {
      skipNext = false;
      continue;
    }
    if (['>', '>>', '<', '1>', '2>', '2>>', '&>', '&>>'].includes(tok)) {
      skipNext = true;
      continue;
    }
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
    if (base === 'env' || base === 'sudo') {
      const valueFlags = base === 'env'
        ? new Set(['-u', '-C', '-S'])
        : new Set(['-u', '-g', '-p', '-C']);
      let i = 1;
      while (i < tokens.length) {
        const t = tokens[i];
        if (valueFlags.has(t)) i += 2;
        else if (t.startsWith('-') || isEnvAssignment(t)) i += 1;
        else break;
      }
      if (i < tokens.length) {
        tokens.splice(0, i);
        continue;
      }
      return tokens;
    }
    if (base === 'time' || base === 'nohup' || base === 'command' || base === 'exec') {
      if (tokens.length > 1) {
        tokens.shift();
        continue;
      }
      return tokens;
    }
    if (base === 'nice') {
      let i = 1;
      if (tokens[i] === '-n') i += 2;
      else if (tokens[i]?.startsWith('-')) i += 1;
      if (i < tokens.length) {
        tokens.splice(0, i);
        continue;
      }
      return tokens;
    }
    if (base === 'timeout') {
      let i = 1;
      while (i < tokens.length && tokens[i].startsWith('-')) {
        if (['-k', '-s', '--signal', '--kill-after'].includes(tokens[i])) i += 2;
        else i += 1;
      }
      if (i + 1 < tokens.length) {
        tokens.splice(0, i + 1);
        continue;
      }
      return tokens;
    }
    if (base === 'bash' || base === 'sh' || base === 'zsh') {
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
        const innerSegs = splitShellSegments(stripHeredocBodies(tokens[i]));
        const innerToks = pickPrimarySegmentTokens(innerSegs, depth + 1);
        if (innerToks && innerToks.length > 0) return innerToks;
      }
      return tokens;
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
    const base = toolBasename(toks[0]);
    if (!SETUP_BUILTINS.has(base)) return toks;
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

  if (SUBCOMMAND_CLIS.has(tool)) {
    const valFlags = PRE_SUBCOMMAND_VALUE_FLAGS[tool] || new Set();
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
      if (tok.startsWith('-')) flags.push(tok);
      else args.push(tok);
      previewParts.push(tok);
    }
  } else {
    for (const tok of rest) {
      if (tok.startsWith('-')) flags.push(tok);
      else args.push(tok);
      previewParts.push(tok);
    }
  }

  const displayName = subcommand ? `${tool} ${subcommand}` : tool;
  let argsPreview = null;
  if (previewParts.length > 0) {
    const joined = previewParts.join(' ');
    argsPreview = joined.length > 120 ? `${joined.slice(0, 120)}…` : joined;
  }
  const displayCommand = argsPreview ? `${displayName} ${argsPreview}` : displayName;
  return {
    tool,
    subcommand,
    flags,
    args,
    displayName,
    argsPreview,
    displayCommand,
    chain: [],
  };
}

export function parseShellCommand(rawCmd) {
  const text = String(rawCmd || '').trim();
  if (!text) return null;
  const segments = splitShellSegments(stripHeredocBodies(text));
  const primaryTokens = pickPrimarySegmentTokens(segments, 0);
  const parsed = parseSegmentIntoShellTool(primaryTokens);
  if (!parsed) return null;

  const chain = [];
  const chainCommands = [];
  for (const seg of segments) {
    const toks = unwrapShellTokens(tokenizeShellSegment(seg), 0);
    if (toks.length === 0) continue;
    const base = toolBasename(toks[0]);
    if (!SETUP_BUILTINS.has(base)) {
      const segParsed = parseSegmentIntoShellTool(toks);
      if (segParsed) {
        chain.push(segParsed.displayName);
        chainCommands.push(segParsed.displayCommand);
      }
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

function compactPath(p) {
  const s = String(p || '').trim();
  if (!s) return '';
  const parts = s.split('/').filter(Boolean);
  if (parts.length <= 3) return s;
  return `…/${parts.slice(-3).join('/')}`;
}

function summarizeNonShellArgs(rawName, argsObj) {
  if (!argsObj || typeof argsObj !== 'object') return '';
  const name = String(rawName || '').toLowerCase();
  const pickStr = (...keys) => {
    for (const k of keys) {
      const v = argsObj[k];
      if (typeof v === 'string' && v.trim()) return v.trim();
    }
    return '';
  };
  const pickNum = (...keys) => {
    for (const k of keys) {
      const v = argsObj[k];
      if (typeof v === 'number' && Number.isFinite(v)) return v;
    }
    return null;
  };

  // File read / edit / write tools: always surface target file path + line range
  if (
    name === 'read_file' || name === 'file.read'
    || name === 'edit_file' || name === 'file.edit'
    || name === 'write_file' || name === 'file.write'
  ) {
    const fp = compactPath(pickStr('path', 'Path', 'file', 'filePath', 'file_path', 'targetFile', 'TargetFile'));
    const startLine = pickNum('startLine', 'StartLine', 'start_line', 'offset');
    const endLine = pickNum('endLine', 'EndLine', 'end_line');
    const range = startLine !== null
      ? (endLine !== null ? ` (L${startLine}-${endLine})` : ` (L${startLine}+)`)
      : '';
    if (fp) return `${fp}${range}`;
  }

  // Code intelligence & search tools: always surface symbol/query/pattern + scope/file
  if (
    name.startsWith('code.')
    || name === 'grep_search' || name === 'find_by_name' || name === 'list_dir'
  ) {
    const parts = [];
    const sym = pickStr('symbol', 'query', 'pattern', 'Query', 'Pattern', 'name', 'target');
    const fp = compactPath(pickStr('path', 'Path', 'file', 'dir', 'SearchPath', 'SearchDirectory', 'DirectoryPath', 'scope'));
    const kind = pickStr('kind', 'mode', 'subcommand');
    if (kind) parts.push(kind);
    if (sym) parts.push(`"${sym.slice(0, 48)}"`);
    if (fp) parts.push(`in ${fp}`);
    if (parts.length > 0) return parts.join(' ');
  }

  // Task / Ticket / Comm orchestration tools: surface role/kind/target/title
  if (name.startsWith('task.') || name.startsWith('ticket.') || name.startsWith('comm.') || name === 'ask.user') {
    const parts = [];
    const role = pickStr('subagentRole');
    const kind = pickStr('taskKind', 'kind');
    const id = pickStr('taskId', 'ticketId', 'toAgentKey', 'projectId');
    const title = pickStr('title', 'subject', 'question', 'outcome', 'status');
    if (role) parts.push(role);
    if (kind) parts.push(`[${kind}]`);
    if (id) parts.push(id);
    if (title) parts.push(title.slice(0, 48));
    if (parts.length > 0) return parts.join(' · ');
  }

  // Generic concise parameter summary (skip huge text blobs)
  const skip = new Set(['content', 'Content', 'target', 'Target', 'replacement', 'Replacement', 'edits', 'Edits', 'purpose', 'directive', 'summary', 'description']);
  const pairs = [];
  for (const [k, v] of Object.entries(argsObj)) {
    if (skip.has(k) || v === null || v === undefined) continue;
    if (typeof v === 'string' && v.trim()) {
      const val = (k.toLowerCase().includes('path') || k.toLowerCase().includes('file'))
        ? compactPath(v)
        : v.trim().slice(0, 40);
      pairs.push(`${k}=${val}`);
    } else if (typeof v === 'number' || typeof v === 'boolean') {
      pairs.push(`${k}=${v}`);
    } else if (Array.isArray(v) && v.length > 0) {
      const preview = v.slice(0, 3).map((x) => (typeof x === 'string' ? compactPath(x) : String(x))).join(',');
      pairs.push(`${k}=[${preview}${v.length > 3 ? ',…' : ''}]`);
    }
    if (pairs.length >= 3) break;
  }
  return pairs.join(' ');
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

function escHtml(s) {
  return String(s ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

export function shortenFilePath(rawPath) {
  const p = String(rawPath || '').trim();
  if (!p) return '';
  const parts = p.split('/').filter(Boolean);
  if (parts.length <= 3) return p;
  return `…/${parts.slice(-3).join('/')}`;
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
  return {
    path,
    added: newLines.length,
    removed: oldLines.length,
    diff: lines.join('\n'),
  };
}

function synthesizeWriteDiff(path, argsObj) {
  const content = String(argsObj.content ?? '');
  if (!content) return null;
  const newLines = content.split(/\r?\n/);
  const preview = newLines.slice(0, 120);
  const lines = [`--- /dev/null`, `+++ ${path}`, `@@ -0,0 +1,${newLines.length} @@`];
  for (const l of preview) lines.push(`+ ${l}`);
  if (newLines.length > preview.length) {
    lines.push(`... (+${newLines.length - preview.length} more lines)`);
  }
  return {
    path,
    added: newLines.length,
    removed: 0,
    diff: lines.join('\n'),
  };
}

const TOOL_LABELS = {
  'file.read': '读取文件',
  read_file: '读取文件',
  view_file: '读取文件',
  'file.write': '写入文件',
  write_file: '写入文件',
  'file.edit': '编辑文件',
  edit_file: '编辑文件',
  'code.search': '代码搜索',
  grep_search: '代码搜索',
  find_by_name: '文件查找',
  list_dir: '列出目录',
  search_web: '网络搜索',
  'code.query': '代码查询',
  'code.symbols': '符号检索',
  'code.calls': '调用链',
  'code.value_flow': '值流分析',
  'task.create': '创建任务',
  'task.inspect': '检查任务',
  'task.close': '关闭任务',
  'checkpoint.read': '读取检查点',
  'plan.update': '更新计划',
  'user.reply': '回复用户',
  'ticket.create': '安排协作',
  'ticket.update': '同步协作进展',
  'ticket.resolve': '确认交付',
  'comm.send': '同步消息',
  'memory.propose_approval': '记忆提案',
  'turn.end': '结束本轮',
  'ask.user': '询问用户',
};

export function resolveToolDisplay(name, args, extra = {}) {
  const rawName = String(name || 'tool');
  const argsObj = parseArgumentsObject(args);
  if (isShellWrapperTool(rawName)) {
    const rawCommand = String(
      argsObj.command
      || argsObj.cmd
      || argsObj.CommandLine
      || argsObj.commandLine
      || '',
    ).trim();
    const reparsed = rawCommand ? parseShellCommand(rawCommand) : null;
    const parsed = (reparsed && Array.isArray(reparsed.chainCommands) && reparsed.chainCommands.length > 1)
      ? reparsed
      : ((extra?.shellTool && extra.shellTool.tool) ? extra.shellTool : reparsed);
    const displayName = (Array.isArray(parsed?.chain) && parsed.chain.length > 1)
      ? parsed.chain.join(' → ')
      : (parsed?.displayName || 'shell-command');
    const argsPreview = parsed?.argsPreview || reparsed?.argsPreview || '';
    const displayCommand = parsed?.displayCommand || rawCommand || displayName;
    return {
      isShell: true,
      kind: 'shell',
      parsed,
      displayName,
      targetLabel: argsPreview,
      argsPreview,
      displayCommand,
      rawCommand,
      filePath: '',
      fileChange: null,
      readInfo: null,
    };
  }
  const label = TOOL_LABELS[rawName] || rawName;
  const pathArg = String(
    argsObj.path
    || argsObj.Path
    || argsObj.filePath
    || argsObj.file_path
    || argsObj.TargetFile
    || argsObj.AbsolutePath
    || argsObj.SearchPath
    || argsObj.DirectoryPath
    || extra?.fileChange?.path
    || extra?.readInfo?.path
    || '',
  ).trim();
  const shortPath = shortenFilePath(pathArg);

  if (rawName === 'file.read' || rawName === 'read_file' || rawName === 'view_file') {
    const startLine = argsObj.startLine ?? argsObj.StartLine ?? argsObj.start_line ?? argsObj.offset;
    const endLine = argsObj.endLine ?? argsObj.EndLine ?? argsObj.end_line ?? (typeof startLine === 'number' && typeof argsObj.limit === 'number' ? startLine + argsObj.limit - 1 : undefined);
    const rangeSuffix = typeof startLine === 'number'
      ? (typeof endLine === 'number' ? `:${startLine}-${endLine}` : `:${startLine}`)
      : '';
    const targetLabel = shortPath ? `${shortPath}${rangeSuffix}` : '';
    const readInfo = extra?.readInfo || (typeof extra?.output === 'string' && extra.output
      ? { path: pathArg, lines: extra.output.split(/\r?\n/).length, bytes: extra.output.length }
      : null);
    return {
      isShell: false,
      kind: 'read',
      parsed: null,
      displayName: label,
      targetLabel,
      argsPreview: targetLabel,
      displayCommand: targetLabel ? `${label} ${targetLabel}` : label,
      rawCommand: '',
      filePath: pathArg,
      fileChange: null,
      readInfo,
    };
  }

  if (rawName === 'file.edit' || rawName === 'edit_file' || rawName === 'file.write' || rawName === 'write_file') {
    const isEdit = rawName === 'file.edit' || rawName === 'edit_file';
    const fc = extra?.fileChange
      || (isEdit ? synthesizeEditDiff(pathArg || 'file', argsObj) : synthesizeWriteDiff(pathArg || 'file', argsObj));
    return {
      isShell: false,
      kind: isEdit ? 'edit' : 'write',
      parsed: null,
      displayName: label,
      targetLabel: shortPath,
      argsPreview: shortPath,
      displayCommand: shortPath ? `${label} ${shortPath}` : label,
      rawCommand: '',
      filePath: pathArg,
      fileChange: fc,
      readInfo: null,
    };
  }

  let targetLabel = '';
  if (rawName.startsWith('code.') || rawName === 'grep_search' || rawName === 'find_by_name' || rawName === 'search_web') {
    const q = String(argsObj.pattern || argsObj.Pattern || argsObj.query || argsObj.Query || argsObj.symbol || argsObj.name || '').trim();
    targetLabel = q && shortPath ? `${q} · ${shortPath}` : (q || shortPath);
  } else if (rawName === 'task.create' || rawName === 'ticket.create') {
    const role = String(argsObj.subagentRole || '').trim();
    const kind = String(argsObj.taskKind || argsObj.kind || '').trim();
    const title = String(argsObj.title || '').trim();
    targetLabel = [role, kind ? `[${kind}]` : '', title].filter(Boolean).join(' · ');
  } else if (rawName === 'task.inspect' || rawName === 'task.close' || rawName === 'checkpoint.read') {
    targetLabel = String(argsObj.taskId || argsObj.task_id || '').trim();
  } else if (rawName === 'comm.send') {
    const to = String(argsObj.toAgentKey || argsObj.to || '').trim();
    const subj = String(argsObj.subject || '').trim();
    targetLabel = to && subj ? `${to} · ${subj}` : (subj || to);
  } else if (rawName === 'memory.propose_approval') {
    targetLabel = String(argsObj.title || '').trim();
  } else if (rawName === 'plan.update') {
    const cnt = Array.isArray(argsObj.steps) ? argsObj.steps.length : 0;
    const focus = String(argsObj.focus || '').trim();
    targetLabel = focus || (cnt > 0 ? `共 ${cnt} 个步骤` : '刷新步骤');
  } else if (rawName === 'user.reply') {
    const focus = String(argsObj.focus || '').trim();
    const msg = String(argsObj.message || '').trim();
    targetLabel = focus || (msg.length > 36 ? `${msg.slice(0, 36)}…` : msg);
  } else if (rawName === 'turn.end') {
    targetLabel = String(argsObj.outcome || '').trim();
  } else if (shortPath) {
    targetLabel = shortPath;
  }
  if (!targetLabel) {
    targetLabel = summarizeNonShellArgs(rawName, argsObj);
  }

  return {
    isShell: false,
    kind: 'other',
    parsed: null,
    displayName: label,
    targetLabel,
    argsPreview: targetLabel,
    displayCommand: targetLabel ? `${label} ${targetLabel}` : label,
    rawCommand: '',
    filePath: pathArg,
    fileChange: extra?.fileChange || null,
    readInfo: null,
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
  const closeBtnHtml = opts.closable
    ? '<button type="button" class="diff-popover-close" data-close-diff-popover="1" aria-label="关闭">×</button>'
    : '';
  return `<div class="tool-diff-box${opts.compact ? ' is-popover' : ''}">
    <div class="tool-diff-head">
      <button type="button" class="tool-file-btn" data-open-doc-path="${escHtml(path)}" title="${escHtml(path)}">${escHtml(path || 'diff')}</button>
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

export function renderToolReadPreviewHtml(filePath, content, readInfo = null) {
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
  return `<div class="tool-diff-box tool-read-box">
    <div class="tool-diff-head">
      <button type="button" class="tool-file-btn" data-open-doc-path="${escHtml(path)}" title="${escHtml(path)}">${escHtml(path || 'file')}</button>
      <span class="tool-diff-stats"><span class="muted">${totalLines} 行</span></span>
    </div>
    <div class="tool-diff-lines">${bodyHtml}${truncHtml}</div>
  </div>`;
}

export function formatParsedShellPayload(parsed, rawCommand = '') {
  const lines = [];
  if (parsed?.tool) {
    lines.push(`工具: ${parsed.tool}`);
    if (parsed.subcommand) lines.push(`子命令: ${parsed.subcommand}`);
    if (Array.isArray(parsed.flags) && parsed.flags.length > 0) {
      lines.push(`选项: ${parsed.flags.join(' ')}`);
    }
    if (Array.isArray(parsed.args) && parsed.args.length > 0) {
      lines.push(`参数: ${parsed.args.join(' ')}`);
    }
    if (Array.isArray(parsed.chain) && parsed.chain.length > 1) {
      lines.push(`链式命令: ${parsed.chain.join(' → ')}`);
    }
  }
  if (rawCommand) lines.push(`命令: ${rawCommand}`);
  return lines.join('\n') || rawCommand || '(无参数)';
}

/**
 * Format duration in milliseconds:
 * - < 1000ms: integer ms (e.g. `420ms`)
 * - >= 1000ms: seconds with 1 decimal (e.g. `1.2s`, `24.8s`)
 */
export function formatDurationMs(ms) {
  const n = Number(ms);
  if (!Number.isFinite(n) || n < 0) return '';
  if (n < 1000) return `${Math.round(n)}ms`;
  return `${(n / 1000).toFixed(1)}s`;
}

export function formatModelTimingSummary(timing) {
  if (!timing || typeof timing !== 'object') return '';
  const total = typeof timing.durationMs === 'number' ? formatDurationMs(timing.durationMs) : '';
  const ttft = typeof timing.ttftMs === 'number' ? formatDurationMs(timing.ttftMs) : '';
  const tps = typeof timing.tokensPerSec === 'number' && timing.tokensPerSec > 0
    ? `${timing.estimated ? '~' : ''}${Math.round(timing.tokensPerSec)}t/s`
    : '';
  const cache = typeof timing.cacheHitRate === 'number'
    ? `缓${Math.round(timing.cacheHitRate)}%`
    : '';
  const parts = [];
  if (total && ttft) parts.push(`${total}/首${ttft}`);
  else if (total) parts.push(total);
  if (tps) parts.push(tps);
  if (cache) parts.push(cache);
  return parts.join('·');
}

export function renderTimingDetailPopoverHtml(payload) {
  const localMs = typeof payload?.localDurationMs === 'number' ? payload.localDurationMs : null;
  const mt = payload?.modelTiming || null;
  const rows = [];
  if (localMs !== null) rows.push(['本地处理', formatDurationMs(localMs)]);
  if (mt && typeof mt.durationMs === 'number') rows.push(['模型总耗时', formatDurationMs(mt.durationMs)]);
  if (mt && typeof mt.ttftMs === 'number') rows.push(['首字耗时', formatDurationMs(mt.ttftMs)]);
  if (mt && typeof mt.tokensPerSec === 'number' && mt.tokensPerSec > 0) {
    rows.push(['生成速度', `${mt.estimated ? '~' : ''}${mt.tokensPerSec.toFixed(1)} tok/s`]);
  }
  if (mt && typeof mt.cacheHitRate === 'number') {
    rows.push(['缓存命中率', `${mt.cacheHitRate.toFixed(1).replace(/\.0$/, '')}%`]);
  }
  if (mt && typeof mt.outputTokens === 'number' && mt.outputTokens > 0) {
    rows.push(['输出 Token', `${mt.estimated ? '~' : ''}${mt.outputTokens}`]);
  }
  if (mt?.model) rows.push(['模型', String(mt.model)]);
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
  const tooltipParts = [];
  if (hasLocal) tooltipParts.push(`本地 ${localStr}`);
  if (totalStr) tooltipParts.push(`模型 ${totalStr}`);
  if (ttftStr) tooltipParts.push(`首字 ${ttftStr}`);
  if (tpsVal > 0) tooltipParts.push(`${modelTiming.estimated ? '~' : ''}${tpsVal.toFixed(1)} tok/s`);
  if (hasCache) tooltipParts.push(`缓存 ${modelTiming.cacheHitRate}%`);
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
