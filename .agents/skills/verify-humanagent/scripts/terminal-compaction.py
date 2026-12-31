#!/usr/bin/env python3
"""Run against a built humanagent-rs, with an isolated HOME and loopback Responses provider."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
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


def assert_no_raw_replay(value):
    """Reject this probe's control/semantic JSON, not ordinary JSON content."""
    if isinstance(value, dict):
        for label, fixture in [('checkpoint control', seed), ('checkpoint control', staged),
                               ('turn.end control', dict(outcome='stopped', summary='internal-241',
                                   userSummary=user_summary, deliveryOutcome='investigated_only',
                                   stopReason='cancelled', nextStep='resume')),
                               ('raw semantic output', summary)]:
            assert not all(value.get(key) == expected for key, expected in fixture.items()), label
        for child in value.values():
            assert_no_raw_replay(child)
    elif isinstance(value, list):
        for child in value:
            assert_no_raw_replay(child)
    elif isinstance(value, str):
        # Decode embedded/fenced objects as well as function-call arguments strings.
        for match in re.finditer(r'[\[{]', value):
            try:
                decoded, _ = json.JSONDecoder().raw_decode(value[match.start():])
            except json.JSONDecodeError:
                continue
            assert_no_raw_replay(decoded)


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        before_release = not semantic_release.is_set()
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        kind = request_kind(body)
        model = kind == 'exec'
        # Sample the projection at request arrival, BEFORE releasing a model response.
        if model and any(item[0] == 'semantic' for item in requests) and before_release:
            premature.set()
        arrival = snapshot() if model else None
        requests.append((kind, body, arrival))
        idx = sum(1 for item in requests if item[0] == 'exec')
        if kind == 'intake':
            decision = dict(kind='dispatch', title='Probe 241 terminal compaction',
                            directive='Record terminal compaction probe 241',
                            sessionTitle='Probe 241')
            events = [('response.output_text.delta', dict(delta=json.dumps(decision)))]
        elif kind == 'semantic':
            if name == 'ui-race' and not semantic_release.wait(35):
                return
            events = [('response.output_text.delta', dict(delta=json.dumps(summary)))]
        elif kind == 'liveness':
            events = [('response.output_text.delta', dict(delta=json.dumps(dict(issue=None))))]
        elif kind == 'audit':
            events = [('response.output_text.delta', dict(delta=json.dumps(dict(
                summary='No drift detected; nothing to submit.', drift=False, submitted=[]))))]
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


def intake_request(body):
    return request_kind(body) == 'intake'


def request_kind(body):
    key = str(body.get('prompt_cache_key', ''))
    prompt = '\n'.join(str(item.get('content', '')) for item in body.get('input', []) if isinstance(item, dict))
    if '-intake-' in key or 'OUTPUT FORMATS (choose single-decision' in prompt:
        return 'intake'
    if 'Post-Boot Project Graph Liveness Check' in prompt:
        return 'liveness'
    if key.startswith('ha-slot-global-memory') or '[每日定时触发' in prompt:
        return 'audit'
    if '[语义压缩指令]' in prompt:
        return 'semantic'
    return 'exec'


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
    model, payload, resumed = wait_for(lambda: next((r for r in requests[start:] if r[0] == 'exec'), None))
    assert model and resumed['sessionId'] == 'main' and resumed['taskId'] == tid
    return payload, resumed


def verify(root):
    expected_routes = (['exec', 'semantic'], ['exec', 'exec', 'semantic']) if name == 'ui' else (['exec', 'exec', 'semantic'],)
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
        route = [r[0] for r in requests if r[0] in ('exec', 'semantic')]
        assert route in expected_routes, (name, route)
        assert 'verifiedFacts' in str(next(r[1] for r in requests if r[0] == 'semantic')['input'])
    assert task['sessionId'] == 'main' and task['taskId'] == tid
    old = task['checkpoints'][0]['compressed']
    assert old['keyFacts'] == seed['verifiedFacts'] and old['artifacts'] == seed['artifacts'], old
    (root/'settled-task.json').write_text(json.dumps(task, indent=2))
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
        assert [r[0] for r in requests if r[0] in ('exec', 'semantic')] in expected_routes, 'unexpected request before reopen'
        reopen()
        payload, resumed = first_call()
    assert resumed['activeCheckpointId'] == resumed['checkpoint']['checkpointId'] == active
    assert resumed['checkpoint']['compactionStatus'] == 'compacted'
    assert_no_raw_replay(payload['input'])
    active_msgs = [
        item for item in payload['input']
        if isinstance(item, dict) and (
            f'<checkpoint-entry id="{active}"' in str(item.get('content', ''))
            or f'<checkpoint-pointer active="{active}"' in str(item.get('content', ''))
        )
    ]
    assert active_msgs, f'{name} missing active checkpoint {active} in reopened input'
    active_body = json.dumps(active_msgs)
    missing = [m for m in facts + artifacts + [fresh['summary']] if m not in active_body]
    assert not missing, f'{name} first reopened model input missing: {missing!r}'
    input_body = json.dumps(payload['input'])
    stale = [m for m in old['keyFacts'] + old['artifacts'] if m in input_body]
    print('reopen main', tid, active, 'compacted before model; stale:', stale, flush=True)
    assert not stale, f'{name} first reopened model input contains stale markers: {stale!r}'


def run():
    global proc, log, base, agent, tid, requests, release, semantic_release, premature
    requests, release, semantic_release, premature = [], Event(), Event(), Event()
    with tempfile.TemporaryDirectory(dir='/Volumes/extension/tmp/humanagent') as tmp, ThreadingHTTPServer(('127.0.0.1', 0), Provider) as mock:
        root = Path(tmp)
        binary = str(Path(options.binary).resolve(strict=True))
        for folder in ['home','data','ws']:
            (root/folder).mkdir()
        env = dict(PATH=os.environ['PATH'], HOME=str(root/'home'), HUMANAGENT_DATA_ROOT=str(root/'data'), ZTERM_DAEMON_RUNTIME_FILE='disabled', HUMANAGENT_DISABLE_CLUSTER_DISCOVERY='1', APPSDK_SEALED_CHIPS_DIR=str(Path.home()/'.local/share/appsdk/chips/sealed'))
        (root/'data/node.json').write_text(json.dumps(dict(nodeId='local-node', role='active_ceo', leaseEpoch=1)))
        log = root/'server.log'
        Thread(target=mock.serve_forever, daemon=True).start()
        binary_version = None
        with log.open('w') as sink, subprocess.Popen([binary, 'serve', '--provider', 'rcc', '--model', 'gpt-5.4', '--rcc-url', f'http://127.0.0.1:{mock.server_port}', '--data-root', str(root/'data'), '--workspace', str(root/'ws'), '--ui-root', str(Path('docs/ui').resolve()), '--port', '0'], cwd=tmp, env=env, stdout=sink, stderr=subprocess.STDOUT) as proc:
            try:
                base = wait_for(lambda: re.search(r'http://127\.0\.0\.1:\d+', log.read_text())).group()
                with urlopen(base + '/api/health', timeout=10) as response:
                    health_headers = dict(response.headers.items())
                    (root/'health.json').write_text(json.dumps(dict(
                        status=response.status, headers=health_headers, body=json.load(response),
                    ), indent=2))
                    binary_version = response.headers['X-HA-Daemon-Version']
                assert binary_version, 'health response missing X-HA-Daemon-Version'
                print('daemon version:', binary_version, flush=True)
                subprocess.run([binary, 'workspace', 'create', '--cwd', str(root/'project'), '--name', 'StopProbe', '--mkdir', '--url', base, '--json'], cwd=tmp, env=env, check=True, stdout=subprocess.DEVNULL)
                ws = next(w for w in api('workspaces')['workspaces'] if Path(w['cwd']) == root/'project')
                agent = ws['projects'][0]['id'] + ':explicit'
                tid = chat('First turn; record probe 241')
                wait_for(lambda: sum(1 for item in requests if item[0] == 'exec') >= 1)
                if not tool:
                    stop = api('op/runtime/'+agent, dict(op='stop_agent', agentKey=agent, reason='ui-v2-stop'))
                    (root/'http-stop.json').write_text(json.dumps(stop, indent=2))
                    assert stop['stoppedTaskIds'] == [tid], stop
                wait_for(lambda: sum(1 for item in requests if item[0] in ('exec', 'semantic')) >= 2)
                verify(root)
            finally:
                semantic_release.set()
                release.set()
                proc.terminate()
                proc.wait(timeout=10)
                mock.shutdown()
                mock.server_close()
                if options.evidence_dir:
                    (root/'requests.json').write_text(json.dumps([
                        dict(model=model, body=body, arrival=arrival)
                        for model, body, arrival in requests], indent=2))
                    (root/'result.json').write_text(json.dumps(dict(
                        case=name, binary=binary, candidateCommit=options.candidate_commit,
                        binaryVersion=binary_version, passed=sys.exc_info()[0] is None,
                        error=str(sys.exc_info()[1]) if sys.exc_info()[0] else None,
                        stop_surface='HTTP stop_agent; no frontend click' if not tool else tool,
                    ), indent=2))
                    target = options.evidence_dir/name
                    shutil.copytree(root, target)
                    print('evidence:', target, flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', help='absolute candidate humanagent-rs path')
    parser.add_argument('cases', nargs='*', help='case names: ' + ', '.join(cases))
    parser.add_argument('--candidate-commit', help='immutable integrated commit represented by the binary')
    parser.add_argument('--evidence-dir', type=Path,
                        help='new retained evidence directory under /Volumes/extension/tmp/humanagent/')
    options = parser.parse_args()
    if not __debug__:
        parser.error('assertions required; do not use -O')
    if set(options.cases) - cases.keys():
        parser.error('unknown case: ' + ', '.join(sorted(set(options.cases) - cases.keys())))
    binary = Path(options.binary).resolve(strict=True)
    if options.evidence_dir:
        if not options.candidate_commit:
            parser.error('--evidence-dir requires --candidate-commit')
        options.evidence_dir = options.evidence_dir.resolve()
        evidence_root = Path('/Volumes/extension/tmp/humanagent').resolve()
        if evidence_root not in options.evidence_dir.parents:
            parser.error('--evidence-dir must be below /Volumes/extension/tmp/humanagent/')
        options.evidence_dir.mkdir(parents=True, exist_ok=False)
    print('binary:', binary, flush=True)
    failed = []
    for name in options.cases or cases:
        tool, save, text = cases[name]
        try:
            run()
        except Exception:
            import traceback
            traceback.print_exc()
            failed.append(name)
    if failed:
        sys.exit('Failed: ' + ', '.join(failed))
