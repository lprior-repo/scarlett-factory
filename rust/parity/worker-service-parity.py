#!/usr/bin/env python3
"""Private-process checks for the shipped feeder and merge service loops."""
import hashlib
import http.server
import json
import os
import pathlib
import signal
import subprocess
import sys
import threading
import time

MODE, FLAVOR = sys.argv[1:3]
IS_FEEDER = MODE in ('feeder', 'feeder-default')
HOME = pathlib.Path(os.environ['HOME'])
SOURCE = pathlib.Path('/lab/source')
WORK = HOME / 'src/isoloated/vb-automerge'
PROJECT = '25f2524e-439f-4a78-b524-c13801228534'
LEGACY = '21db83eb-7ae8-4284-a973-e454bb48c0ef'
OBSERVE = 2
STARTUP = 15
DEFAULT_FACTORY_PORT = 4111
TICK = 120 if IS_FEEDER else 300


def run(args, cwd, env):
    return subprocess.run(args, cwd=cwd, env=env, check=True, text=True,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE).stdout.strip()


PROCESSES = []

def start(*args, **kwargs):
    proc = subprocess.Popen(*args, **kwargs)
    PROCESSES.append(proc)
    return proc

def children(pid):
    path = pathlib.Path(f'/proc/{pid}/task/{pid}/children')
    return path.read_text().split() if path.exists() else []


def stop(proc, label):
    active_children = children(proc.pid)
    if active_children:
        raise AssertionError(f'{label} had live children before SIGTERM: {active_children}')
    proc.send_signal(signal.SIGTERM)
    try:
        output, _ = proc.communicate(timeout=5)
    except subprocess.TimeoutExpired as error:
        proc.kill()
        proc.communicate()
        PROCESSES.remove(proc)
        raise AssertionError(f'{label} did not stop/reap within 5 seconds') from error
    PROCESSES.remove(proc)
    if proc.returncode is None:
        raise AssertionError(f'{label} communicate did not reap the worker process')
    if proc.returncode != -signal.SIGTERM:
        raise AssertionError(f'{label} SIGTERM status={proc.returncode}: {output[-400:]}')
    if children(proc.pid):
        raise AssertionError(f'{label} left child processes: {children(proc.pid)}')
    return output


def environment():
    return {
        'HOME': str(HOME), 'PATH': f'{HOME}/bin:/usr/bin:/bin', 'LC_ALL': 'C',
        'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': '/dev/null',
        'GIT_ALLOW_PROTOCOL': 'file', 'GIT_AUTHOR_NAME': 'Parity Fixture',
        'GIT_AUTHOR_EMAIL': 'fixture@example.test', 'GIT_COMMITTER_NAME': 'Parity Fixture',
        'GIT_COMMITTER_EMAIL': 'fixture@example.test', 'GIT_AUTHOR_DATE': '2025-01-01T00:00:00Z',
        'GIT_COMMITTER_DATE': '2025-01-01T00:00:00Z', 'FIXTURE_ROOT': str(HOME),
        'RUST_BACKTRACE': '0',
    }


def merge_repo(env):
    coord = HOME / 'src/velvet-ballistics'
    remote = HOME / 'origin.git'
    (HOME / 'bin').mkdir(parents=True)
    coord.mkdir(parents=True)
    WORK.mkdir(parents=True)
    run(['/usr/bin/git', 'init', '--bare', '--initial-branch=main', str(remote)], HOME, env)
    run(['/usr/bin/git', 'init', '--initial-branch=main'], coord, env)
    run(['/usr/bin/git', 'remote', 'add', 'origin', str(remote)], coord, env)
    (coord / 'base').write_text('base\n')
    run(['/usr/bin/git', 'add', '.'], coord, env)
    run(['/usr/bin/git', 'commit', '-m', 'base'], coord, env)
    run(['/usr/bin/git', 'push', 'origin', 'main'], coord, env)
    run(['/usr/bin/git', 'checkout', '-b', 'lane-1'], coord, env)
    (coord / 'pr-1').write_text('fixture pull request\n')
    run(['/usr/bin/git', 'add', 'pr-1'], coord, env)
    run(['/usr/bin/git', 'commit', '-m', 'pr-1'], coord, env)
    head = run(['/usr/bin/git', 'rev-parse', 'HEAD'], coord, env)
    run(['/usr/bin/git', 'push', 'origin', 'HEAD:refs/pull/1/head'], coord, env)
    run(['/usr/bin/git', 'checkout', 'main'], coord, env)
    (HOME / 'effects').write_text('')
    gh = HOME / 'bin/gh'
    gh.write_text('#!/bin/sh\nset -eu\nprintf "view %s\\n" "$3" >> "$FIXTURE_ROOT/effects"\nprintf \'{"state":"OPEN","headRefOid":"%s","headRefName":"lane-1","baseRefName":"main"}\\n\' "$FIXTURE_HEAD"\n')
    gh.chmod(0o700)
    moon = HOME / 'bin/moon'
    script = '#!/bin/sh\nset -eu\nprintf "gate start\\n" >> "$FIXTURE_ROOT/effects"\n'
    if MODE in ('merge-active', 'merge-group-active'):
        script += (
            'sleep 60 &\n'
            'child=$!\n'
            'printf "gate stdout marker\\n"\n'
            'printf "gate stderr marker\\n" >&2\n'
            'printf "%s %s\\n" "$$" "$child" > "$FIXTURE_ROOT/gate.pids.tmp"\n'
            'mv "$FIXTURE_ROOT/gate.pids.tmp" "$FIXTURE_ROOT/gate.pids"\n'
            'wait "$child"\n'
        )
    else:
        script += 'sleep 1\nprintf "gate end\\n" >> "$FIXTURE_ROOT/effects"\necho "fixture gate failed" >&2\nexit 1\n'
    moon.write_text(script)
    moon.chmod(0o700)
    return coord, head


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.server.events.append((time.monotonic(), self.path))
        if MODE == 'feeder-default' and self.path == '/web/config/models':
            self.send_error(503)
            return
        if self.path not in (f'/web/factory/projects/{PROJECT}/work-items',
                             f'/web/factory/projects/{LEGACY}/work-items'):
            self.send_error(404)
            return
        card = {'id': 'fixture-1', 'title': 'Fixture', 'stages': ['review'], 'metadata': {
            'openPullRequestNumber': 1, 'pullRequestHeadSha': self.server.head,
            'reviewedPullRequestNumber': 1, 'reviewedHeadSha': self.server.head.upper(),
            'reviewVerdict': 'approve'}}
        body = json.dumps({'workItems': [card]}).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


class Fixture(http.server.ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True


def wait_for(predicate, label):
    deadline = time.monotonic() + STARTUP
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(.025)
    raise AssertionError(f'timed out waiting for {label}')


def active_merge(command, coord, env, state):
    remote = ['/usr/bin/git', '--git-dir', str(HOME / 'origin.git'), 'rev-parse', 'main']
    remote_refs = ['/usr/bin/git', '--git-dir', str(HOME / 'origin.git'), 'for-each-ref',
                   '--format=%(refname) %(objectname)']
    before = run(remote, HOME, env)
    refs_before = run(remote_refs, HOME, env)
    proc = start(command, cwd=coord, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                 text=True, start_new_session=True)
    pid_file = HOME / 'gate.pids'
    gate_pids = []
    try:
        wait_for(pid_file.exists, f'{FLAVOR} active merge gate')
        gate_pids = [int(pid) for pid in pid_file.read_text().split()]
        if len(gate_pids) != 2 or proc.poll() is not None:
            raise AssertionError(f'{FLAVOR} worker not running with the expected gate tree')
        if MODE == 'merge-group-active' and any(os.getpgid(pid) != proc.pid for pid in gate_pids):
            raise AssertionError(f'{FLAVOR} active gate is outside the worker process group')
        if MODE == 'merge-group-active':
            os.killpg(proc.pid, signal.SIGTERM)
        else:
            proc.send_signal(signal.SIGTERM)
        if proc.wait(timeout=5) != -signal.SIGTERM:
            raise AssertionError(f'{FLAVOR} SIGTERM status={proc.returncode}')
        if MODE == 'merge-group-active':
            wait_for(lambda: all(not pathlib.Path(f'/proc/{pid}').exists() for pid in gate_pids),
                     f'{FLAVOR} gate group termination and reaping')
        gate_alive, child_alive = (pathlib.Path(f'/proc/{pid}').exists() for pid in gate_pids)
        effects = (HOME / 'effects').read_text().splitlines()
        if (effects != ['view 1', 'gate start'] or state.exists()
                or run(remote, HOME, env) != before or run(remote_refs, HOME, env) != refs_before):
            raise AssertionError(f'{FLAVOR} active gate changed remote/state or ran extra work: {effects}')
        parents = run(['/usr/bin/git', 'rev-list', '--parents', '-n', '1', 'HEAD'], WORK, env).split()
        if len(parents) != 3 or parents[1:] != [before, env['FIXTURE_HEAD']]:
            raise AssertionError(f'{FLAVOR} gate did not see the unpushed merge: {parents}')
    finally:
        # Only the fixture group started above; never leave its children running.
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        output, _ = proc.communicate(timeout=5)
        PROCESSES.remove(proc)
        wait_for(lambda: all(not pathlib.Path(f'/proc/{pid}').exists() for pid in gate_pids),
                 f'{FLAVOR} gate fixture cleanup')
    result = {'gateAliveAfterSignal': gate_alive, 'childAliveAfterSignal': child_alive,
              'stdoutReachedWorkerOutput': 'gate stdout marker' in output,
              'stderrReachedWorkerOutput': 'gate stderr marker' in output}
    if FLAVOR == 'typescript':
        expected_alive = MODE != 'merge-group-active'
        expected = {'gateAliveAfterSignal': expected_alive, 'childAliveAfterSignal': expected_alive,
                    'stdoutReachedWorkerOutput': False, 'stderrReachedWorkerOutput': False}
        if result != expected:
            raise AssertionError(f'shipped active-gate behavior changed: {result}')
    (HOME / 'active-gate.json').write_text(json.dumps(result, sort_keys=True) + '\n')
    print(f'{FLAVOR} {MODE}: SIGTERM=reaped remote_refs_unchanged=yes no_state_write=yes '
          f'no_spurious_completion=yes {result}')


def merge(env):
    coord, head = merge_repo(env)
    port = DEFAULT_FACTORY_PORT if MODE == 'merge-default' else 0
    fixture = Fixture(('127.0.0.1', port), Handler)
    fixture.events = []
    fixture.head = head
    threading.Thread(target=fixture.serve_forever, daemon=True).start()
    env.update(FIXTURE_HEAD=head, TMPDIR=str(WORK / 'target/t'))
    if MODE != 'merge-default':
        env['FACTORY_URL'] = f'http://127.0.0.1:{fixture.server_port}'
    command = (['/runtime/node', '/lab/source/scripts/velvet-merge.ts', 'merge']
               if FLAVOR == 'typescript' else ['/runtime/worker', 'merge'])
    state = HOME / '.local/state/scarlett/velvet-merge.json'
    try:
        if MODE in ('merge-active', 'merge-group-active'):
            active_merge(command, coord, env, state)
            return
        started = time.monotonic()
        proc = start(command, cwd=coord, env=env, stdout=subprocess.PIPE,
                     stderr=subprocess.STDOUT, text=True, bufsize=1)
        effects = HOME / 'effects'
        gate_count = lambda: effects.read_text().count('gate end')
        wait_for(lambda: gate_count() >= 2, f'{FLAVOR} first merge pass')
        effect_lines = effects.read_text().splitlines()
        if sum(line == 'view 1' for line in effect_lines) != 1 or gate_count() != 2:
            raise AssertionError(f'{FLAVOR} expected exactly one merge and its two gates: {effect_lines}')
        elapsed = time.monotonic() - started
        if elapsed >= TICK:
            raise AssertionError(f'{FLAVOR} initial pass was not immediate: {elapsed:.2f}s')
        key = f'#1@{head.lower()}'
        wait_for(lambda: state.exists(), f'{FLAVOR} merge state write')
        saved = json.loads(state.read_text())
        if not saved.get('deferred', {}).get(key):
            raise AssertionError(f'{FLAVOR} missing deferred key {key}: {saved}')
        stop(proc, f'{FLAVOR} first start')
        effects_before = effects.read_text()
        restarted = start(command, cwd=coord, env=env, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, text=True, bufsize=1)
        try:
            wait_for(lambda: len(fixture.events) >= 4, f'{FLAVOR} deferred-skip restart pass')
            time.sleep(OBSERVE)
            if restarted.poll() is not None:
                raise AssertionError(f'{FLAVOR} restart exited: {restarted.returncode}')
            if effects.read_text() != effects_before:
                raise AssertionError(f'{FLAVOR} restart repeated merge or gate effects')
            if len(fixture.events) != 4:
                raise AssertionError(f'{FLAVOR} expected exactly one deferred-skip restart pass, got {len(fixture.events)} fixture reads')
            stop(restarted, f'{FLAVOR} restart')
        finally:
            if restarted.poll() is None:
                restarted.kill()
                restarted.communicate()
        print(f'{FLAVOR} {MODE}: immediate_pass={elapsed:.3f}s deferred_key={key} restart_no_repeat=yes observe={OBSERVE}s SIGTERM=reaped')
    finally:
        fixture.shutdown()
        fixture.server_close()


def feeder(env):
    (HOME / 'bin').mkdir(parents=True)
    (HOME / 'src/velvet-ballistics').mkdir(parents=True)
    state = HOME / '.local/state/scarlett/velvet-feeder.json'
    state.parent.mkdir(parents=True)
    expected = {'settled': {'fixture-card': 'closed'},
                'retried': {'fixture-retry': 'fixture-value'},
                'reported': {'fixture-report': 'fixture-value'}}
    state.write_text(json.dumps(expected, indent=2) + '\n')
    command = (['/runtime/node', '/lab/source/scripts/velvet-factory.ts', 'feed']
               if FLAVOR == 'typescript' else ['/runtime/worker', 'feed'])
    fixture = None
    if MODE == 'feeder-default':
        fixture = Fixture(('127.0.0.1', DEFAULT_FACTORY_PORT), Handler)
        fixture.events = []
        threading.Thread(target=fixture.serve_forever, daemon=True).start()
    else:
        env['FACTORY_URL'] = 'http://127.0.0.1:9'
    env['TMPDIR'] = str(WORK / 'target/t')
    proc = None
    try:
        for turn in ('first start', 'restart'):
            before = state.stat().st_mtime_ns
            started = time.monotonic()
            proc = start(command, cwd=HOME / 'src/velvet-ballistics', env=env,
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                         text=True, bufsize=1)
            deadline = started + STARTUP
            lines = []
            while time.monotonic() < deadline:
                if proc.poll() is not None:
                    raise AssertionError(f'{FLAVOR} feeder exited early: {proc.returncode}; {lines}')
                import select
                ready, _, _ = select.select([proc.stdout], [], [], max(0, deadline-time.monotonic()))
                if not ready:
                    break
                line = proc.stdout.readline()
                if line:
                    lines.append(line.rstrip())
                    if 'pass failed:' in line or line.rstrip().endswith('pass completed'):
                        break
            else:
                raise AssertionError(f'{FLAVOR} feeder produced no immediate pass: {lines}')
            if time.monotonic() - started >= TICK:
                raise AssertionError(f'{FLAVOR} feeder first pass was not immediate')
            state_after_pass = state.stat().st_mtime_ns
            time.sleep(OBSERVE)
            if proc.poll() is not None:
                raise AssertionError(f'{FLAVOR} feeder exited before tick: {proc.returncode}')
            if state.stat().st_mtime_ns != state_after_pass:
                raise AssertionError(f'{FLAVOR} feeder wrote state again during bounded no-second-pass observation')
            if state_after_pass <= before:
                raise AssertionError(f'{FLAVOR} feeder did not persist state on {turn}')
            stop(proc, f'{FLAVOR} feeder {turn}')
            if fixture is not None:
                paths = [path for _, path in fixture.events]
                expected_paths = ['/web/config/models'] * (1 if turn == 'first start' else 2)
                if paths != expected_paths:
                    raise AssertionError(f'{FLAVOR} {MODE} expected {expected_paths}, got {paths}')
            actual = json.loads(state.read_text())
            for key, value in expected.items():
                if actual.get(key) != value:
                    raise AssertionError(f'{FLAVOR} feeder lost {key}: {actual}')
            print(f'{FLAVOR} {MODE} {turn}: immediate_pass=yes no_second_pass_observed={OBSERVE}s state_preserved=yes SIGTERM=reaped; full cadence not verified')
    finally:
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.communicate()
        if fixture is not None:
            fixture.shutdown()
            fixture.server_close()


def main():
    source_name = 'scripts/velvet-factory.ts' if IS_FEEDER else 'scripts/velvet-merge.ts'
    digest = hashlib.sha256((SOURCE / source_name).read_bytes()).hexdigest()
    print(f'{FLAVOR} {MODE}: staged_source_sha256={digest}', flush=True)
    try:
        env = environment()
        if MODE in ('merge', 'merge-default', 'merge-active', 'merge-group-active'):
            merge(env)
        elif IS_FEEDER:
            feeder(env)
        else:
            raise ValueError(f'unknown worker mode: {MODE}')
    finally:
        for proc in PROCESSES:
            if proc.poll() is None:
                proc.kill()
                proc.communicate()


if __name__ == '__main__':
    main()
