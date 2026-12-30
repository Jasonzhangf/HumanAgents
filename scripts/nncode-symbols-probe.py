"""macOS: python3 scripts/nncode-symbols-probe.py --live-post
or: python3 scripts/nncode-symbols-probe.py PRE POST

For paired runs build each executable with this same test harness on old/new
sources (cargo test -p ha-operators --test nncode_p4zero_blackbox --no-run).
Cold means first call in a fresh home; hot means repeat, not OS cache state.
WAL sizes are observations (1 ms polling can miss peaks), not write traffic.
"""
import collections
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile


def live_post():
    target = 'nncode_p4zero_blackbox'
    build = subprocess.run(['cargo', 'test', '-p', 'ha-operators', '--test', target,
                            '--no-run', '--message-format=json'],
                           cwd=Path(__file__).resolve().parents[1], stdout=subprocess.PIPE,
                           text=True)
    messages = list(map(json.loads, build.stdout.splitlines()))
    for msg in messages:
        if msg['reason'] == 'compiler-message':
            print(msg['message']['rendered'], file=sys.stderr)
    build.check_returncode()
    binary, = [msg['executable'] for msg in messages
               if msg['reason'] == 'compiler-artifact' and msg['target']['name'] == target
               and 'test' in msg['target']['kind'] and msg['executable']]
    return binary


def probe(binary, baseline):
    samples = []
    for query in ('*', '?', 'alpha'):
        with tempfile.TemporaryDirectory(dir='/Volumes/extension/tmp/humanagent') as home:
            node = Path(home) / '.nn-node'
            node.mkdir()
            env = dict(os.environ, HOME=home, NN_NODE_HOME=str(node), SYMBOLS_QUERY=query,
                       NN_CODE_BIN=str(Path.home() / '.nn-node/bin/nn-code'))
            env.pop('SYMBOLS_BASELINE', None)
            if baseline:
                env['SYMBOLS_BASELINE'] = '1'
            result = subprocess.run([binary, '--ignored', '--exact', 'macos::symbols_probe',
                                     '--nocapture'], text=True, capture_output=True,
                                    env=env, timeout=110)
            if result.returncode:
                sys.exit(f'{query}: {result.stdout}{result.stderr}')
            rows = [json.loads(line[6:]) for line in result.stdout.splitlines()
                    if line.startswith('probe ')]
            if [(row['query'], row['sample']) for row in rows] != [(query, i) for i in range(10)]:
                sys.exit(f'Unexpected samples for {query}: {result.stdout}')
            samples.extend(rows)
    return samples


def run(arms):
    data = collections.defaultdict(list)
    for interval in range(1, 6):
        for label, binary in arms:
            for row in probe(binary, label == 'pre'):
                phase = 'cold' if row['sample'] == 0 else 'hot'
                print(json.dumps(dict(row, arm=label, interval=interval, phase=phase)), flush=True)
                data[label, row['query'], phase].append(row)
    for (arm, query, phase), rows in data.items():
        times = sorted(row['elapsed_us'] for row in rows)
        print(json.dumps(dict(summary=True, arm=arm, query=query, phase=phase, n=len(times),
                              median_us=statistics.median(times), max_us=times[-1],
                              p95_us=times[(95 * len(times) - 1) // 100],
                              total_output_bytes=sum(row['output_bytes'] for row in rows))))


pre, post = (None, live_post()) if sys.argv[1:] == ['--live-post'] else sys.argv[1:]
run([('post', post)] if pre is None else [('pre', pre), ('post', post)])
