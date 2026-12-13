"""Isolated native and installed Desktop runs for RT-04."""
import json
import socket
import winreg
import os
import time
import subprocess
from pathlib import Path

from desktop_job import measure

here = Path(__file__).resolve().parent
out = here.parents[1] / 'target'
native = out / 'debug/dshr.exe'
official = Path(os.environ['DSHR_DESKTOP_DSH'])
node = dict(os.environ, ELECTRON_RUN_AS_NODE='1')


def run(root, scenario, engine, interact_native, *, after_input=None, after_quit=None, classify=False):
    home = root / engine
    env = dict(os.environ, DSH_HOME=str(home), DSH_AGENTS_HOME=str(home / 'agents'))
    for key in ('DSHR_DESKTOP_SCRIPT', 'DSHR_RENDER_PROBE_CONFIG', 'ELECTRON_RUN_AS_NODE', 'DSHR_FORCE_MOCK'):
        env.pop(key, None)
    workspace = root / 'history workspace'
    workspace.mkdir(exist_ok=True)
    if engine == 'native':
        env['DSHR_DESKTOP_HOME'] = str(home)
        result = measure([native], env, workspace, interact_native, classify=classify)
        if result['created'] != 1 or len(result['events']) != 2 or result['events'][1][1] != 'exit':
            raise RuntimeError(result)
        return result

    profile = root / 'electron'
    profile.mkdir(exist_ok=True)
    (profile / 'DevToolsActivePort').unlink(missing_ok=True)
    with socket.socket() as listener:
        listener.bind(('127.0.0.1', 0))
        port = str(listener.getsockname()[1])

    launch = [official, f'--user-data-dir={profile}', '--disable-background-networking',
              '--proxy-server=http://127.0.0.1:9']

    def interact(pid, started):
        probe = ['node', here / 'desktop-input-probe.mjs', profile]
        if scenario == 'history':
            probe.append('desktop-history-benchmark')
        if scenario in ('menus', 'switch', 'manage', 'schedule', 'delivery', 'delivery-restart', 'delivery-missing', 'delivery-model'):
            probe[1] = here / f'desktop-{scenario}-probe.mjs'
            if scenario.startswith('delivery-'):
                probe[1] = here / 'desktop-delivery-probe.mjs'
                probe.append(scenario.removeprefix('delivery-'))
            ready = json.loads(subprocess.check_output(probe, timeout=90))
        else:
            subprocess.run(probe, timeout=90, check=True)
            ready = round(1000 * (time.monotonic() - started))
        if after_input:
            ready = after_input(pid, launch, env, workspace)
        time.sleep(1)
        subprocess.run([official, fixture, '--quit', port, str(pid)], env=node, check=True, timeout=10)
        if after_quit:
            ready['quitConfirmation'] = after_quit(pid)
        return ready

    return measure([*launch, f'--inspect=127.0.0.1:{port}', '--remote-debugging-port=0'],
                   env, workspace, interact, classify=classify)


fixture = here / 'desktop-startup-fixture.mjs'
with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r'Software\Classes\dsh\shell\open\command') as key:
    if winreg.QueryValue(key, '') != f'"{official}" "%1"':
        raise RuntimeError('unexpected protocol handler')
