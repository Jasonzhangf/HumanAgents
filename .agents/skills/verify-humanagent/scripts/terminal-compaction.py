#!/usr/bin/env python3
"""Run against a built humanagent-rs, with an isolated HOME and loopback Responses provider."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from threading import Event, Thread
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import time
from urllib.request import Request, urlopen

seed = dict(action='save', compact=False, title='Previous', conclusion='previous state',
            verifiedFacts=['obsolete-a-241', 'obsolete-b-241', 'obsolete-c-241'], artifacts=['obsolete-241.md'])
summary = dict(title='Current', conclusion='final state', verifiedFacts=['fresh-proof-241'], artifacts=['fresh-241.md'], nextGoal='continue')


staged = dict(action='save', compact=True, title='Current', conclusion='final state',
              artifacts=['durable-241.md'])
user_summary = 'Stopped after recording progress 241.'
cases = {
    'end': ('turn.end', False, user_summary),
    'end-save': ('turn.end', True, user_summary),
    'close-save': ('task.close', True, user_summary),
    'close-identical': ('task.close', True, staged['conclusion']),
    'ui': (None, False, None),
    'ui-race': (None, False, None),
}


def call(name, args, ident):
    item = dict(type='function_call', call_id=ident, name=name, arguments=json.dumps(args))
    return 'response.output_item.done', dict(item=item)


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        before_release = not semantic_release.is_set()
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        model = bool(body.get('tools'))
        # Sample the projection at request arrival, BEFORE releasing a model response.
        if model and len(requests) >= 3 and before_release:
            premature.set()
        arrival = snapshot() if model and len(requests) >= 3 else None
        requests.append((model, body, arrival))
        idx = len(requests)
        if not model:
            if name == 'ui-race' and not semantic_release.wait(35):
                return
            events = [('response.output_text.delta', dict(delta=json.dumps(summary)))]
        elif idx == 1:
            events = [call('checkpoint.op', seed, 'seed')]
        elif idx == 2 and tool:
            args = dict(outcome='stopped', summary='internal-241', userSummary=text,
                        deliveryOutcome='investigated_only', stopReason='cancelled', nextStep='resume')
            if tool == 'task.close':
                args = dict(outcome='stopped', summary=text, userReply=text,
                            stopReason='cancelled', nextStep='resume')
            events = [call('checkpoint.op', staged, 'stage')] if save else []
            events.append(call(tool, args, 'finish'))
        else:
            release.wait(35)
            return
        events.append(('response.completed', dict(response=dict(id=f'probe{idx}', status='completed', usage=dict(input_tokens=int(self.headers['Content-Length'])//4, output_tokens=42)))))
        data = ''.join(f'event: {event}\ndata: {json.dumps(dict(type=event, **payload))}\n\n' for event, payload in events).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def wait_for(predicate):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline and proc.poll() is None:
        result = predicate()
        if result:
            return result
        time.sleep(.1)
    raise RuntimeError(f'probe timed out; exit={proc.poll()}, requests={len(requests)}, log={log.read_text()[-1000:]}')


def api(path, payload=None):
    req = Request(base + '/api/' + path, None if payload is None else json.dumps(payload).encode(), {'Content-Type':'application/json'})
    with urlopen(req, timeout=10) as response:
        return json.load(response)


def chat(text):
    resp = api('chat', dict(input=text, agentKey=agent, sessionId='main'))
    return resp['task']['taskId']


def snapshot():
    return api('tasks/' + tid)['task']


def settled():
    task = snapshot()
    cp = task['checkpoint']
    return (task['status'] == 'stopped' and cp['outcome'] == 'stopped'
            and cp['compactionStatus'] == 'compacted' and task)


def delivered(root):
    # Tool input in the task journal is NOT evidence of a persisted assistant reply.
    for path in (root / 'data/chat').glob('*.jsonl'):
        for line in path.read_text().splitlines():
            row = json.loads(line)
            msg = row['data']
            if (row['kind'] == 'chat.message' and msg.get('taskId') == tid
                    and msg.get('role') == 'assistant' and msg.get('content') == text):
                return True


def reopen():
    reopened = api('op/task/' + tid, dict(op='reopen'))['task']
    assert reopened['taskId'] == tid


def first_call(start=3):
    model, payload, resumed = wait_for(lambda: next((r for r in requests[start:] if r[0]), None))
    assert model and resumed['sessionId'] == 'main' and resumed['taskId'] == tid
    return payload, resumed


def verify(root):
    route = [r[0] for r in requests]
    if name != 'ui-race':
        assert route == [True, True, False], (name, route)
        assert 'verifiedFacts' in str(requests[2][1]['input'])
    if name == 'ui-race':
        held = snapshot()['checkpoint']
        assert held['compactionStatus'] == 'pending' and held['outcome'] == 'stopped', held
        reopen()
        premature.wait(1)
        mark = len(requests)
        semantic_release.set()
        payload, task = first_call(mark)
        print(name, tid, 'tools before release:', premature.is_set(), 'first tip:',
              task['activeCheckpointId'], task['checkpoint']['compactionStatus'], flush=True)
        assert not premature.is_set(), 'tools request before UI stop semantic release'
        assert task['checkpoint']['compactionStatus'] == 'compacted'
        assert task['checkpoint']['parentCheckpointId'] == held['checkpointId']
    else:
        task = wait_for(settled)
    assert task['sessionId'] == 'main' and task['taskId'] == tid
    old = task['checkpoints'][0]['compressed']
    assert old['keyFacts'] == seed['verifiedFacts'] and old['artifacts'] == seed['artifacts'], old
    cp = task['checkpoint']
    active = cp['checkpointId']
    assert active == task['activeCheckpointId']
    fresh = cp['compressed']
    facts = fresh['keyFacts']
    artifacts = fresh['artifacts']
    assert fresh['summary'] == summary['conclusion'], fresh
    assert 'obsolete-' not in str(fresh), fresh
    assert 'fresh-proof-241' in facts and len(set(facts)) == len(facts) < len(old['keyFacts']), fresh
    assert all(not fact.lstrip().startswith(('{', '[', '```')) and 'verifiedFacts' not in fact
               for fact in facts), fresh
    expected = summary['artifacts'] + (staged['artifacts'] if save else [])
    assert sorted(artifacts) == sorted(expected), fresh
    if tool == 'turn.end':
        wait_for(lambda: delivered(root))
    print(name, tid, 'compacted', active, facts, artifacts,
          'assistant userSummary persisted' if tool == 'turn.end' else '', flush=True)
    if tool == 'task.close':
        return
    if name == 'ui':
        pending = next(c for c in task['checkpoints'] if c['checkpointId'] == cp['parentCheckpointId'])
        assert pending['compactionStatus'] == 'pending' and pending['outcome'] == 'stopped'
    if name == 'ui-race':
        resumed = task
    else:
        assert [r[0] for r in requests] == [True, True, False], 'unexpected request before reopen'
        reopen()
        payload, resumed = first_call()
    assert resumed['activeCheckpointId'] == resumed['checkpoint']['checkpointId'] == active
    assert resumed['checkpoint']['compactionStatus'] == 'compacted'
    body = json.dumps(payload['input'])
    missing = [m for m in facts + artifacts + [fresh['summary']] if m not in body]
    assert not missing, f'{name} first reopened model input missing: {missing!r}'
    stale = [m for m in old['keyFacts'] + old['artifacts'] if m in body]
    print('reopen main', tid, active, 'compacted before model; stale:', stale, flush=True)
    assert not stale, stale


def run():
    global proc, log, base, agent, tid, requests, release, semantic_release, premature
    requests, release, semantic_release, premature = [], Event(), Event(), Event()
    with tempfile.TemporaryDirectory(dir='/Volumes/extension/tmp/humanagent') as tmp, ThreadingHTTPServer(('127.0.0.1', 0), Provider) as mock:
        root = Path(tmp)
        binary = str(Path(sys.argv[1]).resolve(strict=True))
        for folder in ['home','data','ws']:
            (root/folder).mkdir()
        env = dict(PATH=os.environ['PATH'], HOME=str(root/'home'), HUMANAGENT_DATA_ROOT=str(root/'data'), ZTERM_DAEMON_RUNTIME_FILE='disabled', HUMANAGENT_DISABLE_CLUSTER_DISCOVERY='1', APPSDK_SEALED_CHIPS_DIR=str(Path.home()/'.local/share/appsdk/chips/sealed'))
        (root/'data/node.json').write_text(json.dumps(dict(nodeId='local-node', role='active_ceo', leaseEpoch=1)))
        log = root/'server.log'
        Thread(target=mock.serve_forever, daemon=True).start()
        with log.open('w') as sink, subprocess.Popen([binary, 'serve', '--provider', 'rcc', '--model', 'gpt-5.4', '--rcc-url', f'http://127.0.0.1:{mock.server_port}', '--data-root', str(root/'data'), '--workspace', str(root/'ws'), '--ui-root', str(Path('docs/ui').resolve()), '--port', '0'], cwd=tmp, env=env, stdout=sink, stderr=subprocess.STDOUT) as proc:
            try:
                base = wait_for(lambda: re.search(r'http://127\.0\.0\.1:\d+', log.read_text())).group()
                api('health')
                subprocess.run([binary, 'workspace', 'create', '--cwd', str(root/'project'), '--name', 'StopProbe', '--mkdir', '--url', base, '--json'], cwd=tmp, env=env, check=True, stdout=subprocess.DEVNULL)
                ws = next(w for w in api('workspaces')['workspaces'] if Path(w['cwd']) == root/'project')
                agent = ws['projects'][0]['id'] + ':explicit'
                tid = chat('First turn; record probe 241')
                wait_for(lambda: len(requests) >= 2)
                if not tool:
                    stop = api('op/runtime/'+agent, dict(op='stop_agent', agentKey=agent, reason='ui-v2-stop'))
                    assert stop['stoppedTaskIds'] == [tid], stop
                wait_for(lambda: len(requests) >= 3)
                verify(root)
            finally:
                semantic_release.set()
                release.set()
                proc.terminate()
                mock.shutdown()


if not __debug__ or len(sys.argv) < 2:
    sys.exit('Usage: python3 terminal-compaction.py /path/to/humanagent-rs [case ...] (no -O)')
print('binary:', Path(sys.argv[1]).resolve(strict=True), flush=True)
failed = []
for name in sys.argv[2:] or cases:
    tool, save, text = cases[name]
    try:
        run()
    except Exception:
        import traceback
        traceback.print_exc()
        failed.append(name)
if failed:
    sys.exit('Failed: ' + ', '.join(failed))
