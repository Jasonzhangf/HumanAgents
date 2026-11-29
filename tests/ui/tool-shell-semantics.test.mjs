import test from 'node:test'
import assert from 'node:assert/strict'
import { shellSemantics } from '../../docs/ui/tool-shell-semantics.js'

// Goal: readable bash previews on the existing truth → semantic → present DAG.
// Risk: shell syntax or empty redirected stdout can fabricate search/write success.
// These cheap public-function checks use the production bash report shape. No execution.
const report = (stdout = '', extra = {}) => ({ exitCode: 0, signal: null, timedOut: false, aborted: false,
  stdout: { text: stdout, truncated: false }, stderr: { text: '', truncated: false }, ...extra })
const card = (command, result) => shellSemantics('bash', { command }, result)
const text = (value) => JSON.stringify(value)

// Audit receipt: loop keywords and array entries became fictitious commands.
// Impact: misleading primary action. Cheap exact-shape tests execute no shell.
test('compound scripts show executed command alongside optional description and workdir', () => {
  const description = 'Collect git metadata (branch, last commit, worktrees, branches) per repo'
  for (const command of [
    'cd "$HOME/github" && for repo in *; do if [ -d "$repo/.git" ]; then git -C "$repo" status; fi; done',
    'echo paths; paths=(\n/repo/one\n/repo/two\n); for p in "${paths[@]}"; do ls "$p"; done',
    'repos="one two"; for p in $repos; do git -C "$p" log -1; done',
    'branch=$(git branch --show-current); printf "%s" "$branch"',
    'branch=`git branch --show-current`; echo "$branch"',
    '$(cat command.txt)',
    'git status; while read -r p; do echo "$p"; done',
    'export GIT_OPTIONAL_LOCKS=0\ncd /workspace/repos\nfind . -name .git | head -60',
  ]) {
    const args = { command, description, workdir: '/workspace/repos' }
    const before = JSON.stringify(args)
    const view = shellSemantics('bash', args)
    assert.ok(view.title.startsWith('执行了命令 '), command)
    assert.equal(view.workSummary, description)
    assert.equal(view.workdir, '/workspace/repos')
    assert.deepEqual(view.lines, [])
    assert.equal(JSON.stringify(args), before)
  }
})

test('historical unparsed scripts keep executed command, workdir, exit code and actual output', () => {
  const args = { command: 'paths=(\n/repo/one\n/repo/two\n); for p in "${paths[@]}"; do cat "$p"; done', workdir: '/actual/root' }
  assert.deepEqual(shellSemantics('bash', args, report('actual output', { exitCode: 7 })), {
    title: '执行了命令 paths=(\n/repo/one\n/repo/two\n); for p in "${paths[@]}"; do cat "$p"; done',
    workdir: '/actual/root',
    summary: '退出码：7',
    lines: [{ kind: 'text', text: 'actual output' }],
  })
  const quoted = shellSemantics('bash', { command: 'python -c "print(\'a  b\')"' })
  assert.equal(quoted.title, '执行了命令 python -c "print(\'a  b\')"')
  const quotedNewline = shellSemantics('bash', { command: 'python -c "print(\'a\nb\')"' })
  assert.equal(quotedNewline.title, '执行了命令 python -c "print(\'a\nb\')"')
  const trailingEscaped = shellSemantics('bash', { command: 'eval echo hello\\ ' })
  assert.equal(trailingEscaped.title, '执行了命令 eval echo hello\\ ')
  assert.equal(shellSemantics('bash', { command: 'eval echo hello\\\t' }).title, '执行了命令 eval echo hello\\\t')
  assert.equal(shellSemantics('bash', { command: 'eval echo hello\\\n  ' }).title, '执行了命令 eval echo hello\\\n')
  assert.equal(shellSemantics('bash', { command: 'eval echo hello\u00a0' }).title, '执行了命令 eval echo hello\u00a0')
  const long = shellSemantics('bash', { ...args, description: 'x'.repeat(1000), workdir: 'p'.repeat(1000) })
  assert.ok(long.title.startsWith('执行了命令 '))
  assert.equal(long.workSummary, 'x'.repeat(240) + '…')
  assert.equal(long.workdir, 'p'.repeat(240) + '…')
  assert.equal(shellSemantics('bash', { ...args, description: '  ' }).workSummary, undefined)
})

test('a description does not replace understood simple command and pipeline details', () => {
  const args = { command: 'rg -n TODO src | head -20', description: 'Review outstanding work', workdir: '/workspace/project' }
  assert.deepEqual(shellSemantics('bash', args, report('src/a.ts:1:TODO')), {
    title: 'Review outstanding work',
    subject: '在 src 搜索 TODO → 取前 20 行',
    workdir: '/workspace/project',
    lines: [{ kind: 'text', text: 'src/a.ts:1:TODO' }],
  })
})

test('search shows actual hits; reading distinguishes whole file and excerpts', () => {
  const hits = card('rg -n TODO src', report('src/a.ts:12:TODO fix\n'))
  assert.match(hits.title, /搜索/)
  assert.equal(hits.subject, '在 src 搜索 TODO')
  assert.equal(hits.summary, undefined)
  assert.equal(hits.lines[0].text, 'src/a.ts:12:TODO fix')
  assert.match(card('grep -n TODO src/a.ts', report('', { exitCode: 1 })).summary, /无命中/)
  assert.match(card('rg TODO missing', report('', { exitCode: 2 })).summary, /退出码：2/)
  assert.match(card('cat README.md', report('hello')).title, /读取文件/)
  assert.match(card('head -n 20 README.md', report('hello')).title, /文件开头节选/)
  assert.match(card('tail -20 app.log', report('last')).title, /文件末尾节选/)
})

test('quoted metacharacters stay literal and complex syntax keeps a safe executable fallback', () => {
  for (const value of ['a|b', 'a>b', 'a;b', 'a&&b', '$(date)', '`date`']) {
    const view = card(`rg -n '${value}' 'src file'`, report('literal'))
    assert.match(view.title, /搜索/)
    assert.ok(view.subject.includes(value))
    assert.doesNotMatch(text(view), /管道|重定向/)
  }
  assert.match(card('cat "a|b.txt"').title, /读取文件/)
  const quoted = card('rg -n "a|b > c; d" "src file"', report('literal'))
  assert.match(quoted.title, /搜索/)
  assert.ok(quoted.subject.includes('a|b > c; d'))
  assert.doesNotMatch(text(quoted), /管道|重定向/)
  for (const [command, title] of [
    ['rg "$PATTERN" src', /^执行了命令 rg "\$PATTERN" src/],
    ['cat $(find .)', /^执行了命令 cat \$\(find \.\)/],
    ['cat `pwd`', /^执行了命令 cat `pwd`/],
    ['cat *.txt', /^执行了命令 cat \*\.txt/],
    ['cat <(echo hi)', /^执行了命令 cat <\(echo hi\)/],
    ["cat 'unclosed", /^执行了命令 cat 'unclosed/],
  ]) {
    const view = card(command)
    assert.match(view.title, title, command)
  }
  const sequence = card('cat a; rm b')
  assert.match(sequence.title, /读取文件/)
  assert.match(sequence.subject, /读取 a.*删除 b/)
  assert.equal(sequence.summary, undefined)
})

test('pipeline and output redirection describe intent without verified writes or per-action success', () => {
  const view = card('rg -n TODO src | head -20 > todo.txt', report())
  assert.match(view.title, /搜索/)
  assert.equal(view.subject, '在 src 搜索 TODO → 取前 20 行 → 输出到 todo.txt')
  assert.doesNotMatch(text(view), /退出码：0|写入成功|已写入|未找到匹配|搜索命中|各步骤/)
  assert.equal(card('cat input | wc -l', report('42')).summary, undefined)
  assert.equal(card('cat input | wc -l', report('42')).lines[0].text, '42')
})

// Red observed before the fix: "-n TODO src" omitted head; "--files src"
// masqueraded as a subject; the oversized subject exceeded the preview bound.
// Impact: wrong action/result attribution. These public consumer checks are
// cheap and execute no shell; the truth → semantic → present DAG is unchanged.
test('static options describe search intent, lists, input and writes without argv stacking', () => {
  for (const [command, subject] of [
    ['rg --files src', '列出 src 的文件名'],
    ['rg --files -g "*.ts" src', '列出 src 的文件名（匹配 *.ts）'],
    ['rg -n -g "*.ts" TODO src', '在 src 搜索 TODO（文件匹配 *.ts）'],
    ['grep -n -e TODO src/a.ts', '在 src/a.ts 搜索 TODO'],
    ['grep -e "-literal | > &&" "src file"', '在 src file 搜索 -literal | > &&'],
    ['cat < input', '读取 input'],
    ['printf "%s\\n" "hello > world" > f', '格式化输出文本 → 输出到 f'],
    ['printf x >> f', '格式化输出文本 → 追加到 f'],
    ['git status && pnpm test', '查看工作区状态 → 成功后运行测试'],
    ['rg TODO src | head -n 20 >> f', '在 src 搜索 TODO → 取前 20 行 → 追加到 f'],
  ]) assert.equal(card(command, report()).subject, subject, command)
  assert.match(card('rg --files src', report('src/a.ts')).title, /文件名/)
  assert.doesNotMatch(card('rg --files src', report('src/a.ts')).summary ?? '', /搜索命中/)
  for (const [command, expectedTitle] of [
    ['rg --unknown value TODO src', /^执行了命令 rg --unknown value TODO src$/],
    ['grep -f patterns src', /^执行了命令 grep -f patterns src$/],
    ['cat a || cat b', /读取文件/],
    ['git status &&', /^执行了命令 git status &&$/],
  ]) {
    const view = card(command)
    assert.match(view.title, expectedTitle, command)
  }
  assert.match(card('cat a 2> err').subject, /读取 a/)
  assert.doesNotMatch(JSON.stringify(card('cat a 2> err')), /输出到 err/)
  const sequence = card('git status && pnpm test', report('actual only', { exitCode: 7 }))
  assert.match(sequence.summary, /退出码：7/)
  assert.equal(sequence.lines[0].text, 'actual only')
  assert.doesNotMatch(text(sequence), /测试通过|状态检查成功/)
  assert.equal(shellSemantics('not-bash', { command: 'rg TODO src' }, report('x')).title, '执行工具')
  const written = card('printf "command text" >> f', report('actual stdout'))
  assert.equal(written.lines[0].text, 'actual stdout')
  assert.doesNotMatch(text(written), /command text|已写入|追加成功/)
})

test('all main-face parameters and both streams are bounded; stderr survives a full stdout', () => {
  const output = report('out\n'.repeat(1000), { exitCode: 2, stderr: { text: 'failure reason ' + 'e'.repeat(10000) + '\n' + 'err\n'.repeat(1000), truncated: false } })
  const before = JSON.stringify(output)
  const view = card(`rg '${'x'.repeat(20000)}' '${'p'.repeat(20000)}' > '${'f'.repeat(20000)}'`, output)
  assert.ok(view.subject.length <= 481)
  assert.ok((view.summary?.length ?? 0) < 1000)
  assert.ok(view.lines.length <= 12)
  assert.ok(view.lines.every((line) => line.text.length <= 241))
  assert.ok(view.lines.some((line) => line.text.includes('failure reason')))
  assert.ok(view.lines.some((line) => line.text === 'out'))
  assert.equal(JSON.stringify(output), before)
})

test('classifies common list, git, build and test commands without treating arguments as commands', () => {
  for (const [command, title] of [['ls -la src', /列出/], ['find src -name "*.ts"', /列出/], ['git diff -- src/a.ts', /差异/], ['git status --short', /状态/], ['pnpm build', /构建/], ['npm run test', /测试/], ['node --test test.mjs', /测试/]]) {
    assert.match(card(command).title, title)
  }
  assert.equal(card('echo git diff').title, '输出文本')
  assert.equal(card('echo git diff').subject, '输出文本')
  assert.equal(shellSemantics('other', { command: 'cat a' }).title, '执行工具')
})

test('pending, missing, empty, failed and interrupted reports retain their real meaning without zero-info noise', () => {
  assert.equal(card('cat a').summary, undefined)
  assert.match(card('cat a', {}).summary, /退出码未提供/)
  assert.equal(card('cat a', report()).summary, undefined)
  const failed = card('cat a', report('partial', { exitCode: 7, stderr: { text: 'denied', truncated: false } }))
  assert.match(failed.summary, /退出码：7/)
  assert.ok(failed.lines.some((line) => line.text.includes('denied')))
  assert.match(card('cat a', report('', { exitCode: null, timedOut: true, aborted: true, signal: 'SIGTERM' })).summary, /超时.*取消.*SIGTERM/)
})

test('unparsed commands show executed command args and output preview without mechanical placeholder spam', () => {
  const command = 'pwd; ls -a "$(pwd)" | head -50; echo \'---\'; ls -a /Users/fanzhang/.humanagent 2>/dev/null | head -30'
  const view = shellSemantics('bash', {
    command,
    description: '确认工作区根目录与 .humanagent 目录',
    workdir: '/workspace/project',
  }, report('recv receive_id=123\n{\n  "count": 1\n}'))
  assert.equal(view.title, `执行了命令 ${command}`)
  assert.equal(view.workSummary, '确认工作区根目录与 .humanagent 目录')
  assert.equal(view.subject, undefined)
  assert.equal(view.workdir, '/workspace/project')
  assert.equal(view.summary, undefined)
  assert.equal(view.lines[0].text, 'recv receive_id=123')
  assert.doesNotMatch(JSON.stringify(view), /无法完整解析|未展开|整体退出码|不能由整体退出码确认|输出为空/)

  const uncategorized = shellSemantics('bash', {
    command: 'collab recv --timeout 0; zterm exec 2 --timeout 5000',
  }, report('count: 1'))
  assert.equal(uncategorized.title, '执行了命令 collab recv --timeout 0; zterm exec 2 --timeout 5000')
  assert.equal(uncategorized.lines[0].text, 'count: 1')
})

test('newlines and safe descriptor redirection omit mechanical disclaimers', () => {
  const command = 'ls -la /tmp/ha-accept-root.md 2>/dev/null\necho "---"\nls -la /tmp | head -50'
  const view = card(command, report())
  assert.match(view.title, /列出/)
  assert.match(view.subject, /\/tmp\/ha-accept-root\.md/)
  assert.match(view.subject, /输出文本/)
  assert.match(view.subject, /\/tmp.*前 50 行/)
  assert.equal(view.summary, undefined)
  assert.doesNotMatch(view.subject, /2>\/dev\/null/)
})

test('preview is bounded, literal, and leaves full report untouched', () => {
  const result = report('<img src=x onerror=bad>\n' + 'x'.repeat(10000) + '\nline\n'.repeat(100))
  const before = JSON.stringify(result)
  const view = card('cat a', result)
  assert.equal(view.lines[0].text, '<img src=x onerror=bad>')
  assert.ok(view.lines.length <= 12)
  assert.ok(view.lines.every((line) => line.text.length <= 241 && line.kind === 'text'))
  assert.equal(view.summary, undefined)
  assert.equal(JSON.stringify(result), before)
  assert.match(card('head a', report('hi', { stdout: { text: 'hi', truncated: true } })).summary, /输出已截断/)
})
