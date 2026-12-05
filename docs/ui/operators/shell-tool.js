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
  for (const seg of segments) {
    const toks = unwrapShellTokens(tokenizeShellSegment(seg), 0);
    if (toks.length === 0) continue;
    const base = toolBasename(toks[0]);
    if (!SETUP_BUILTINS.has(base)) {
      const segParsed = parseSegmentIntoShellTool(toks);
      if (segParsed) chain.push(segParsed.displayName);
    }
  }
  if (chain.length > 1) {
    parsed.displayName = chain.join(' → ');
    parsed.chain = chain;
  }
  return parsed;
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

export function resolveToolDisplay(name, args, extra = {}) {
  const rawName = String(name || 'tool');
  const argsObj = parseArgumentsObject(args);
  if (isShellWrapperTool(rawName)) {
    const rawCommand = String(argsObj.command || argsObj.cmd || '').trim();
    const parsed = (extra?.shellTool && extra.shellTool.tool)
      ? extra.shellTool
      : parseShellCommand(rawCommand);
    const displayName = (Array.isArray(parsed?.chain) && parsed.chain.length > 1)
      ? parsed.chain.join(' → ')
      : (parsed?.displayName || 'shell-command');
    const argsPreview = parsed?.argsPreview || '';
    const displayCommand = parsed?.displayCommand || rawCommand || displayName;
    return {
      isShell: true,
      parsed,
      displayName,
      argsPreview,
      displayCommand,
      rawCommand,
    };
  }
  return {
    isShell: false,
    parsed: null,
    displayName: rawName,
    argsPreview: '',
    displayCommand: rawName,
    rawCommand: '',
  };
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
