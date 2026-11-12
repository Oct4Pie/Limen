#!/usr/bin/env python3
"""Find bottlenecks in a running Limen session from the host.

Subcommands: status, sample, gpu-trace, guest, compare, capture, report.
See docs/PROFILING_GUIDE.md ("Profiling Limen") for the workflow.

Every subcommand only reads the session: the session log, process tables,
ioreg and (for `guest`) the guest's /proc over developer SSH. None of them
starts, stops or signals a VM, game or app. `capture` writes one trigger file
into the renderer's Metal cache, and `gpu-trace`/`capture` write their own
output directory under the checkout's results directory.
"""
from __future__ import annotations

import argparse
import ctypes
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
sys.path.insert(0, str(TOOLS))
from gpu_clients import busy_clients, sample as gpu_client_sample  # noqa: E402

DEFAULT_APP_STATE = Path.home() / 'Library/Application Support/Limen'
LOG_PARTS = ('output.3.log', 'output.2.log', 'output.1.log', 'output.log')  # oldest first
JSON_EVENTS = ('LIMEN_DISPLAY_REPORT', 'LIMEN_KK_ENCODERS', 'LIMEN_SHADER_COMPILE',
               'LIMEN_PIPELINE_FUTURE', 'LIMEN_KK_MSC_ADDRESS_TOTAL')
EVENT_RE = re.compile(r'(' + '|'.join(JSON_EVENTS) + r'):(\{.*\})\s*$')
CAPTURE_MARK = 'LIMEN_GPU_CAPTURE:'
COMPILERS = ('MTLCompilerService', 'limen-msc-compile-worker')
COMPILE_BUSY_PERCENT = 20.0
DRIVER_LIBRARIES = re.compile(
    r'^(libvulkan_kosmickrisp|libMoltenVK|libvulkan(\.\d+)*|libmetalirconverter|libSPIRV-Tools[.\d]*)\.dylib$')
ENCODER_RATES = ('cmd_buffers', 'render_encoders', 'compute_encoders', 'compute_interrupts',
                 'render_one_draw', 'render_empty', 'draws', 'dispatches', 'draw_tess',
                 'tess_batches', 'tess_batched_draws', 'count_vertex', 'pass_load_all',
                 'pass_clear', 'barriers_in_compute')
# Per-session values (sockets, ids, descriptors) that differ on every launch.
VOLATILE_ENV = re.compile(r'SOCKET|SESSION|_PID$|_FD$|RELAY_SLOT|CONFIGURATION$')
COUNTER_WRAP = 2 ** 32
GAP_MS = 1500
RETENTION_NOTE = ('Recordings are large. Keep the JSON results, summaries and report.md as evidence, '
                  'and delete the .trace/.gputrace when you no longer need it.')
if (ROOT / 'tools/results_retention.py').is_file():  # checkouts that prune their results directory
    RETENTION_NOTE += (' tools/results_retention.py deletes unclaimed recordings; claim one in '
                       'retention.json (path, until <= 7 days, reason) to keep it.')


# ---------------------------------------------------------------- utilities

def run(command, timeout=30, check=False):
    """Run a host command and return stdout ('' on failure unless check)."""
    try:
        result = subprocess.run(command, capture_output=True, text=True, timeout=timeout)
    except (OSError, subprocess.TimeoutExpired):
        if check:
            raise
        return ''
    if check and result.returncode:
        raise subprocess.CalledProcessError(result.returncode, command, result.stdout, result.stderr)
    return result.stdout


def union(intervals: list) -> int:
    """Total length covered by (begin, end) intervals; overlaps count once."""
    end = total = 0
    for begin, stop in sorted(intervals):
        total += max(0, stop - max(begin, end))
        end = max(end, stop)
    return total


def write_json(path: Path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + '\n')


def now_stamp():
    return time.strftime('%Y%m%d-%H%M%S')


def free_gib(path='/System/Volumes/Data'):
    usage = shutil.disk_usage(path)
    return usage.free / 1024 ** 3


def cpu_seconds(text: str) -> float:
    """ps TIME: [[dd-]hh:]mm:ss.cc, minutes may exceed 59."""
    days = 0
    if '-' in text:
        head, text = text.split('-', 1)
        days = int(head)
    total = 0.0
    for part in text.split(':'):
        total = total * 60 + float(part)
    return days * 86400 + total


def processes() -> dict:
    """pid -> {pid, ppid, nice, cpu_s, rss_kb, comm, name} from one ps call."""
    table = {}
    for line in run(['/bin/ps', '-axo', 'pid=,ppid=,nice=,time=,rss=,comm=']).splitlines():
        fields = line.split(None, 5)
        if len(fields) < 6:
            continue
        try:
            pid, ppid, nice = int(fields[0]), int(fields[1]), int(fields[2])
            cpu, rss = cpu_seconds(fields[3]), int(fields[4])
        except ValueError:
            continue
        table[pid] = dict(pid=pid, ppid=ppid, nice=nice, cpu_s=cpu, rss_kb=rss,
                          comm=fields[5], name=os.path.basename(fields[5]))
    return table


def cpu_percent(before: dict, after: dict, elapsed: float) -> dict:
    """pid -> CPU % over the interval (100 = one core); only processes seen twice."""
    result = {}
    for pid, row in after.items():
        old = before.get(pid)
        if old and old['comm'] == row['comm'] and elapsed > 0:
            result[pid] = max(0.0, (row['cpu_s'] - old['cpu_s']) / elapsed * 100.0)
    return result


def compile_percent(table: dict, percent: dict) -> float:
    return sum(value for pid, value in percent.items()
               if pid in table and table[pid]['name'] in COMPILERS)


def descendants(table: dict, root: int) -> list:
    children = {}
    for row in table.values():
        children.setdefault(row['ppid'], []).append(row['pid'])
    found, stack = [], [root]
    while stack:
        for child in children.get(stack.pop(), []):
            found.append(child)
            stack.append(child)
    return found


def proc_args_env(pid: int):
    """argv and environment of a same-user process (sysctl KERN_PROCARGS2).

    ps prints argv joined by spaces, which breaks paths such as
    "Application Support"; the kernel copy keeps each argument separate.
    """
    libc = ctypes.CDLL(None, use_errno=True)
    mib = (ctypes.c_int * 3)(1, 49, pid)  # CTL_KERN, KERN_PROCARGS2
    size = ctypes.c_size_t(0)
    if libc.sysctl(mib, 3, None, ctypes.byref(size), None, 0) != 0 or not size.value:
        raise OSError(ctypes.get_errno(), f'cannot read arguments of pid {pid}')
    buffer = ctypes.create_string_buffer(size.value)
    if libc.sysctl(mib, 3, buffer, ctypes.byref(size), None, 0) != 0:
        raise OSError(ctypes.get_errno(), f'cannot read arguments of pid {pid}')
    return parse_procargs(buffer.raw[:size.value])


def parse_procargs(data: bytes):
    argc = struct.unpack_from('i', data, 0)[0]
    rest = data[4:]
    position = rest.index(b'\0')  # end of exec path
    while position < len(rest) and rest[position] == 0:
        position += 1
    strings = rest[position:].split(b'\0')
    argv = [s.decode(errors='replace') for s in strings[:argc]]
    env = {}
    for raw in strings[argc:]:
        if not raw:
            break
        key, _, value = raw.decode(errors='replace').partition('=')
        env[key] = value
    return argv, env


def option(argv: list, name: str):
    for index, value in enumerate(argv):
        if value == name and index + 1 < len(argv):
            return argv[index + 1]
        if value.startswith(name + '='):
            return value.split('=', 1)[1]
    return None


def loaded_driver_libraries(pids: list) -> dict:
    """pid -> sorted loaded Vulkan/Metal driver dylib paths, from lsof (the loader's view)."""
    result = {pid: [] for pid in pids}
    if not pids:
        return result
    current = None
    for line in run(['/usr/sbin/lsof', '-n', '-P', '-p', ','.join(map(str, pids)), '-Fpn'], timeout=30).splitlines():
        if line.startswith('p'):
            current = int(line[1:])
        elif line.startswith('n') and current in result:
            path = line[1:]
            if DRIVER_LIBRARIES.match(os.path.basename(path)) and path not in result[current]:
                result[current].append(path)
    return {pid: sorted(paths) for pid, paths in result.items()}


def frontmost():
    """(pid, name) of the frontmost host app, or (None, None)."""
    asn = run(['lsappinfo', 'front']).strip()
    if not asn:
        return None, None
    name = re.search(r'"([^"]*)"', run(['lsappinfo', 'info', '-only', 'name', asn]))
    pid = re.search(r'pid\s*=\s*(\d+)', run(['lsappinfo', 'info', '-only', 'pid', asn]))
    return (int(pid.group(1)) if pid else None), (name.group(1) if name else None)


def gpu_utilization():
    text = run(['ioreg', '-r', '-d', '1', '-c', 'IOAccelerator'])
    values = [int(v) for v in re.findall(r'"Device Utilization %"\s*=\s*(\d+)', text)]
    return max(values) if values else None


def power_state():
    batt = run(['pmset', '-g', 'batt'])
    source = re.search(r"drawing from '([^']+)'", batt)
    settings = run(['pmset', '-g'])
    low = re.findall(r'lowpowermode\s+(\d)', settings)
    mode = re.findall(r'powermode\s+(\d)', settings)  # 0 automatic, 1 low power, 2 high power
    low_power = (any(v == '1' for v in low) or any(v == '1' for v in mode)) if (low or mode) else None
    return dict(source=source.group(1) if source else None, powermode=mode[0] if mode else None,
                low_power_mode=low_power)


def host_identity():
    return dict(model=run(['sysctl', '-n', 'hw.model']).strip(),
                chip=run(['sysctl', '-n', 'machdep.cpu.brand_string']).strip(),
                macos=run(['sw_vers', '-productVersion']).strip(),
                macos_build=run(['sw_vers', '-buildVersion']).strip())


# ---------------------------------------------------------------- session log

def parse_event(line: str):
    """(kind, payload) for a LIMEN_* JSON event line, else None. Tolerates prefixes."""
    match = EVENT_RE.search(line)
    if not match:
        return None
    try:
        return match.group(1), json.loads(match.group(2))
    except json.JSONDecodeError:
        return None


def parse_capture(line: str):
    """LIMEN_GPU_CAPTURE:worker=N:started=1:path=/x -> dict; path keeps any ':'."""
    index = line.find(CAPTURE_MARK)
    if index < 0:
        return None
    rest, result = line[index + len(CAPTURE_MARK):].strip(), {}
    while rest:
        key, _, rest = rest.partition('=')
        if key == 'path' or key == 'trigger':
            result[key] = rest
            break
        value, _, rest = rest.partition(':')
        result[key] = int(value) if value.isdigit() else value
    return result


def events(lines, kinds=JSON_EVENTS):
    out = {kind: [] for kind in kinds}
    for line in lines:
        parsed = parse_event(line)
        if parsed and parsed[0] in out:
            out[parsed[0]].append(parsed[1])
    return out


def recent_lines(session: Path, max_bytes=6 * 1024 ** 2) -> list:
    """Tail of the rotated session log, oldest line first."""
    chunks, budget = [], max_bytes
    for name in reversed(LOG_PARTS):
        path = session / name
        if not path.is_file() or budget <= 0:
            continue
        size = path.stat().st_size
        with path.open('rb') as handle:
            if size > budget:
                handle.seek(size - budget)
                data = handle.read()
                data = data[data.find(b'\n') + 1:]
            else:
                data = handle.read()
        budget -= size
        chunks.append(data)
    return b''.join(reversed(chunks)).decode(errors='replace').splitlines()


class LogCursor:
    """Read exactly the lines written after construction, across log rotation.

    The app renames output.log to output.1.log (and so on) when it rotates, so
    the inode recorded at start still identifies where reading must resume.
    """

    def __init__(self, session: Path):
        self.session = session
        stat = (session / 'output.log').stat()
        self.inode, self.offset = stat.st_ino, stat.st_size
        self.truncated = False

    def read_new(self) -> list:
        chunks, found = [], False
        for name in LOG_PARTS:
            path = self.session / name
            if not path.is_file():
                continue
            stat = path.stat()
            if not found and stat.st_ino == self.inode:
                found = True
                with path.open('rb') as handle:
                    handle.seek(self.offset)
                    chunks.append(handle.read())
            elif found:
                chunks.append(path.read_bytes())
        if not found:  # rotated out of all parts: return what is left, flagged
            self.truncated = True
            chunks = [(self.session / n).read_bytes() for n in LOG_PARTS if (self.session / n).is_file()]
        text = b''.join(chunks).decode(errors='replace')
        last = (self.session / 'output.log').stat()
        self.inode, self.offset = last.st_ino, last.st_size
        return text.splitlines()


def window_reports(baseline: list, new: list, gap_ms=GAP_MS) -> list:
    """Reports for one window, keeping the carried-over baseline only if recent.

    The baseline is the last report seen before the window. After a settle
    wait or a long pause it can be minutes old, and its interval would mix
    loading or menu frames into the window.
    """
    if baseline and new:
        first = next((r for r in new if isinstance(r.get('sample_ms'), (int, float))), None)
        last = baseline[-1].get('sample_ms')
        if first is not None and isinstance(last, (int, float)) and first['sample_ms'] - last > 2 * gap_ms:
            return list(new)
    return list(baseline) + list(new)


def fps_from_reports(reports: list, wrap=COUNTER_WRAP, gap_ms=GAP_MS) -> dict:
    """Frames per second from consecutive LIMEN_DISPLAY_REPORT samples.

    buffer_commits is cumulative, so a missing report only lengthens one
    interval. A decrease is a wrap when the old value was in the top half of
    the counter range; otherwise (compositor restart, new guest clock) the
    interval is dropped and counted as a reset.
    """
    commits = elapsed = 0
    intervals = gaps = resets = wraps = malformed = app_changes = 0
    apps, refresh, sizes = [], set(), set()
    previous = None
    for report in reports:
        c, ms = report.get('buffer_commits'), report.get('sample_ms')
        if not isinstance(c, int) or not isinstance(ms, (int, float)):
            malformed += 1
            continue
        name = report.get('app_name')
        if name not in apps:
            apps.append(name)
        if report.get('refresh_millihz') is not None:
            refresh.add(report['refresh_millihz'])
        if report.get('width') is not None:
            sizes.add(f"{report['width']}x{report.get('height')}")
        if previous is not None:
            if report.get('compositor_pid') != previous.get('compositor_pid'):
                resets += 1
            else:
                dms, dc = ms - previous['sample_ms'], c - previous['buffer_commits']
                if dms <= 0:
                    resets += 1
                elif dc < 0 and previous['buffer_commits'] >= wrap // 2 and c < wrap // 2:
                    dc += wrap
                    wraps += 1
                elif dc < 0:
                    resets += 1
                    dms = 0
                if dms > 0:
                    if dms > gap_ms:
                        gaps += 1
                    if name != previous.get('app_name'):
                        app_changes += 1
                    commits += dc
                    elapsed += dms
                    intervals += 1
        previous = report
    return dict(fps=round(commits * 1000.0 / elapsed, 2) if elapsed else None,
                frames=commits, measured_ms=elapsed, intervals=intervals, gaps=gaps,
                resets=resets, wraps=wraps, malformed=malformed, app_changes=app_changes,
                app_names=apps, refresh_millihz=sorted(refresh), sizes=sorted(sizes))


def latest_per_worker(reports: list) -> dict:
    latest = {}
    for report in reports:
        if isinstance(report.get('worker'), int):
            latest[report['worker']] = report
    return latest


def select_game_worker(reports: list, alive=None):
    """The game's renderer worker: the one whose latest ENCODERS report has the most draws."""
    candidates = [r for pid, r in latest_per_worker(reports).items() if alive is None or pid in alive]
    if not candidates:
        return None
    best = max(candidates, key=lambda r: (r.get('draws', 0), r.get('cmd_buffers', 0)))
    return best['worker'] if best.get('draws', 0) or best.get('cmd_buffers', 0) else None


def encoder_summary(reports: list, worker) -> dict | None:
    """Per-second rates over the window's ENCODERS reports for one worker."""
    mine = [r for r in reports if r.get('worker') == worker]
    if not mine:
        return None
    seconds = sum(float(r.get('seconds', 0) or 0) for r in mine)
    rates = {key: round(sum(r.get(key, 0) for r in mine) / seconds, 1) if seconds else None
             for key in ENCODER_RATES}
    latest = mine[-1]
    sites = sorted((latest.get('sites') or {}).items(), key=lambda kv: -sum(kv[1]) if isinstance(kv[1], list) else 0)

    def per_cb(key):
        if rates.get('cmd_buffers') and rates.get(key) is not None:
            return round(rates[key] / rates['cmd_buffers'], 2)
        return None
    return dict(worker=worker, reports=len(mine), seconds=round(seconds, 2), per_second=rates,
                draws_per_render_encoder=round(rates['draws'] / rates['render_encoders'], 1)
                if rates.get('render_encoders') else None,
                render_encoders_per_cmd_buffer=per_cb('render_encoders'),
                heap_peak_kb=max(r.get('heap_peak_kb', 0) for r in mine),
                top_sites=sites[:6], latest={k: v for k, v in latest.items() if k != 'sites'})


def compile_events(lines: list, worker=None) -> dict:
    found = events(lines, ('LIMEN_SHADER_COMPILE', 'LIMEN_PIPELINE_FUTURE'))
    compiles = [e for e in found['LIMEN_SHADER_COMPILE'] if worker is None or e.get('worker') == worker]
    futures = [e for e in found['LIMEN_PIPELINE_FUTURE']
               if (worker is None or e.get('worker') == worker) and e.get('phase') == 'end']
    paths = {}
    for event in compiles:
        paths[event.get('path')] = paths.get(event.get('path'), 0) + 1
    elapsed = [e.get('elapsed_ns', 0) / 1e6 for e in futures]
    return dict(shader_compiles=len(compiles), by_path=paths, pipeline_futures_ended=len(futures),
                pipeline_future_ms_max=round(max(elapsed), 2) if elapsed else None)


def session_stack(session: Path) -> dict:
    """Selected stack and renderer options from session.txt (identity for A/B)."""
    result = {}
    path = session / 'session.txt'
    if not path.is_file():
        return result
    for line in path.read_text(errors='replace').splitlines():
        if ': ' in line and not line.startswith(('VIRGL_', 'RENDER_')):
            key, value = line.split(': ', 1)
            if key in ('Desktop', 'Selected stack') or key.startswith(('D3d', 'Vulkan', 'OpenGl')):
                result[key] = value
        elif line.startswith('LIMEN_') and '=' in line:
            key, value = line.split('=', 1)
            result[key] = value
    return result


# ---------------------------------------------------------------- discovery

def find_vmm():
    out = run(['pgrep', '-f', 'limen-vmm hvf-boot']).split()
    pids = [int(p) for p in out if p.isdigit() and int(p) != os.getpid()]
    return pids


def app_state_from(vmm_argv, app_argv):
    disk = option(vmm_argv, '--disk')
    if disk and '/machines/' in disk:
        return Path(disk.split('/machines/', 1)[0])
    root = option(app_argv, '--application-support-root')
    return Path(root) if root else DEFAULT_APP_STATE


def newest_session(app_state: Path, app_pid=None):
    logs = app_state / 'Logs'
    sessions = [p for p in logs.glob('session-*') if p.is_dir()]
    if app_pid is not None:
        mine = [p for p in sessions if p.name.endswith(f'-{app_pid}')]
        sessions = mine or sessions

    def key(path):
        files = [path / n for n in LOG_PARTS if (path / n).is_file()]
        size = sum(f.stat().st_size for f in files)
        return (size > 0, max((f.stat().st_mtime for f in files), default=0))
    return max(sessions, key=key) if sessions else None


class Session:
    """Everything `status` reports; other subcommands build on it."""

    def __init__(self, args, table=None):
        self.errors, self.warnings = [], []
        self.table = table or processes()
        vmms = find_vmm()
        if len(vmms) > 1:
            self.warnings.append(f'several VMMs running ({vmms}); using the newest; pass --vmm-pid')
        self.vmm = getattr(args, 'vmm_pid', None) or (max(vmms) if vmms else None)
        if self.vmm is None or self.vmm not in self.table:
            raise SystemExit('No running Limen VMM (limen-vmm hvf-boot). Start a session in the app first.')
        self.vmm_argv, self.vmm_env = self._args(self.vmm)
        self.app = self.table[self.vmm]['ppid']
        self.app_argv, _ = self._args(self.app)
        self.app_state = Path(args.application_support_root) if args.application_support_root \
            else app_state_from(self.vmm_argv, self.app_argv)
        self.session = Path(args.session) if getattr(args, 'session', None) else newest_session(self.app_state, self.app)
        if self.session is None or not (self.session / 'output.log').is_file():
            raise SystemExit(f'No session log under {self.app_state}/Logs')
        self.ssh_port = option(self.vmm_argv, '--ssh-port')
        running = self.app_state / 'DeveloperAccess/running.json'
        try:
            data = json.loads(running.read_text())
            if data.get('pid') == self.vmm and data.get('port'):
                self.ssh_port = str(data['port'])
        except (OSError, ValueError):
            pass
        self.workers = [pid for pid in descendants(self.table, self.vmm)
                        if self.table[pid]['name'] == 'virgl_render_server'
                        and self.table.get(self.table[pid]['ppid'], {}).get('name') == 'virgl_render_server']
        self.lines = recent_lines(self.session)
        found = events(self.lines, ('LIMEN_DISPLAY_REPORT', 'LIMEN_KK_ENCODERS'))
        self.display = found['LIMEN_DISPLAY_REPORT']
        self.encoders = found['LIMEN_KK_ENCODERS']
        self.game_worker = getattr(args, 'worker', None) or select_game_worker(self.encoders, set(self.workers))
        self.libraries = loaded_driver_libraries(self.workers)
        self.stack = session_stack(self.session)

    def _args(self, pid):
        try:
            return proc_args_env(pid)
        except (OSError, ValueError):
            return run(['/bin/ps', '-ww', '-o', 'args=', '-p', str(pid)]).split(), {}

    def worker_env(self, pid) -> dict:
        """Renderer options of a worker from its real environment (not the app's settings)."""
        if pid is None:
            return {}
        try:
            _, env = proc_args_env(pid)
        except (OSError, ValueError):
            return {}
        return {k: v for k, v in sorted(env.items())
                if k.startswith(('LIMEN_', 'VK_', 'MTL_', 'MVK_', 'VIRGL_', 'VN_', 'DYLD_'))
                and not VOLATILE_ENV.search(k)}

    def nice(self) -> dict:
        pids = {'app': [self.app], 'vmm': [self.vmm], 'workers': self.workers}
        return {role: {str(pid): self.table[pid]['nice'] for pid in group if pid in self.table}
                for role, group in pids.items()}

    def identity(self, front_fraction=None) -> dict:
        nice = self.nice()
        latest = self.display[-1] if self.display else {}
        game_libs = self.libraries.get(self.game_worker, [])
        return dict(host=host_identity(), power=power_state(),
                    app_bundle=str(Path(self.table[self.app]['comm']).parents[2]) if self.app in self.table else None,
                    runtime=os.path.basename(str(Path(option(self.vmm_argv, '--kernel') or '').parents[1]))
                    if option(self.vmm_argv, '--kernel') else None,
                    guest_app=latest.get('app_name'), refresh_millihz=latest.get('refresh_millihz'),
                    display_size=f"{latest.get('width')}x{latest.get('height')}" if latest else None,
                    game_worker=self.game_worker, game_worker_driver=game_libs,
                    game_worker_driver_sha256=content_identity(game_libs),
                    app_binary_sha256=file_sha256(self.table[self.app]['comm']) if self.app in self.table else None,
                    game_worker_env=self.worker_env(self.game_worker),
                    nice=nice, nice_all_zero=all(v == 0 for group in nice.values() for v in group.values()),
                    frontmost_fraction=front_fraction, stack=self.stack)

    def problems(self, identity) -> list:
        issues = list(self.warnings)
        for role, group in identity['nice'].items():
            for pid, value in group.items():
                if value:
                    issues.append(f'{role} {pid} runs at nice {value}: timings are invalid '
                                  '(zsh `cmd &` gives nice 5; launch from the app or `setopt no_bg_nice`)')
        for pid, paths in self.libraries.items():
            if any(p.startswith('/opt/homebrew') for p in paths):
                issues.append(f'worker {pid} loaded a Homebrew driver library: {paths}')
        if self.game_worker is None:
            issues.append('no renderer worker with draws in LIMEN_KK_ENCODERS yet (pass --worker PID)')
        elif not any('kosmickrisp' in p or 'MoltenVK' in p for p in identity['game_worker_driver']):
            issues.append(f'game worker {self.game_worker} has no Vulkan driver dylib mapped')
        if identity['power'].get('source') not in (None, 'AC Power') or identity['power'].get('low_power_mode'):
            issues.append(f"power: {identity['power']} (battery/Low Power Mode results are exploratory)")
        if free_gib() < 100:
            issues.append(f'only {free_gib():.0f} GiB free on /System/Volumes/Data')
        return issues


# ---------------------------------------------------------------- status

def cmd_status(args):
    session = Session(args)
    front_pid, front_name = frontmost()
    identity = session.identity(1.0 if front_pid == session.app else 0.0)
    latest_encoders = latest_per_worker(session.encoders)
    workers = []
    for pid in session.workers:
        row = session.table[pid]
        enc = latest_encoders.get(pid, {})
        workers.append(dict(pid=pid, nice=row['nice'], rss_mib=round(row['rss_kb'] / 1024),
                            draws=enc.get('draws'), cmd_buffers=enc.get('cmd_buffers'),
                            seconds=enc.get('seconds'), game=pid == session.game_worker,
                            libraries=session.libraries.get(pid, [])))
    log = session.session / 'output.log'
    result = dict(kind='status', time=time.strftime('%Y-%m-%dT%H:%M:%S%z'), app_pid=session.app,
                  vmm_pid=session.vmm, app_state=str(session.app_state), session=str(session.session),
                  log_age_s=round(time.time() - log.stat().st_mtime, 1), ssh_port=session.ssh_port,
                  frontmost=dict(pid=front_pid, name=front_name, limen=front_pid == session.app),
                  free_gib=round(free_gib(), 1), workers=workers, identity=identity,
                  problems=session.problems(identity))
    if not result['frontmost']['limen']:
        result['problems'].append(f'Limen is not frontmost ({front_name}); occluded or background '
                                  'windows change frame pacing and GPU load')
    if args.json:
        write_json(Path(args.json), result)
    print_status(result)
    return 0


def print_status(r):
    i = r['identity']
    print(f"Limen session  (app {r['app_pid']}, VMM {r['vmm_pid']})")
    print(f"  app-state   {r['app_state']}")
    print(f"  session log {r['session']}  (written {r['log_age_s']} s ago)")
    print(f"  bundle      {i['app_bundle']}")
    print(f"  runtime     {i['runtime']}")
    stack = i['stack']
    print(f"  stack       {stack.get('Selected stack')} (desktop {stack.get('Desktop')}); "
          + ' '.join(f'{k}={v}' for k, v in stack.items() if k.startswith('LIMEN_')))
    hz = i['refresh_millihz'] / 1000 if i['refresh_millihz'] else None
    print(f"  guest app   {i['guest_app']}  {i['display_size']} @ {hz} Hz")
    print(f"  frontmost   {r['frontmost']['name']} (pid {r['frontmost']['pid']})"
          + ('' if r['frontmost']['limen'] else '  <- Limen is NOT frontmost'))
    print("  nice        " + ', '.join(f'{role} ' + '/'.join(f'{v}' for v in g.values()) for role, g in i['nice'].items()))
    print(f"  power       {i['power']}")
    print(f"  ssh port    {r['ssh_port']}")
    print(f"  free disk   {r['free_gib']} GiB")
    print('  renderer workers (draws/cmd buffers in the latest 5 s report):')
    for w in r['workers']:
        drivers = [p for p in w['libraries'] if 'kosmickrisp' in p or 'MoltenVK' in p]
        libs = ', '.join(drivers if w['game'] else [os.path.basename(p) for p in drivers]) or 'no driver mapped'
        mark = '  <- game' if w['game'] else ''
        print(f"    {w['pid']:>6} nice {w['nice']} rss {w['rss_mib']:>5} MiB draws {w['draws']} "
              f"cb {w['cmd_buffers']}  {libs}{mark}")
    for problem in r['problems']:
        print(f'  ! {problem}')


# ---------------------------------------------------------------- sample

def wait_settled(cap_s: float, quiet_s=20.0, step=2.0) -> dict:
    """Wait until compiler processes stay under 20% CPU for quiet_s seconds."""
    start = time.monotonic()
    calm_since = None
    before, t0 = processes(), time.monotonic()
    while True:
        time.sleep(step)
        after, t1 = processes(), time.monotonic()
        busy = compile_percent(after, cpu_percent(before, after, t1 - t0))
        before, t0 = after, t1
        if busy < COMPILE_BUSY_PERCENT:
            calm_since = calm_since or t1
            if t1 - calm_since >= quiet_s:
                return dict(settled=True, waited_s=round(t1 - start, 1))
        else:
            calm_since = None
        if t1 - start >= cap_s:
            return dict(settled=False, waited_s=round(t1 - start, 1), last_compile_cpu=round(busy, 1))
        print(f'  waiting for shader compiles to settle: compiler CPU {busy:.0f}%', file=sys.stderr)


def measure_window(session: Session, seconds: float) -> dict:
    """One measurement window: fps, GPU, host CPU, encoders, frontmost."""
    baseline = session.display[-1:] if session.display else []
    cursor = LogCursor(session.session)
    before, gpu_before = processes(), gpu_client_sample()
    t0 = time.monotonic()
    util, front = [], []
    deadline = t0 + seconds
    while True:
        pid, name = frontmost()
        front.append(pid == session.app)
        value = gpu_utilization()
        if value is not None:
            util.append(value)
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        time.sleep(min(1.0, remaining))
    after, gpu_after = processes(), gpu_client_sample()
    elapsed = time.monotonic() - t0
    lines = cursor.read_new()
    found = events(lines, ('LIMEN_DISPLAY_REPORT', 'LIMEN_KK_ENCODERS'))
    session.display.extend(found['LIMEN_DISPLAY_REPORT'])
    session.encoders.extend(found['LIMEN_KK_ENCODERS'])
    fps = fps_from_reports(window_reports(baseline, found['LIMEN_DISPLAY_REPORT']))
    worker = session.game_worker or select_game_worker(found['LIMEN_KK_ENCODERS'], set(session.workers))
    percent = cpu_percent(before, after, elapsed)
    top = sorted(percent.items(), key=lambda kv: -kv[1])[:12]
    limen_pids = {session.app, session.vmm, *session.workers}
    clients = busy_clients(gpu_before[0], gpu_after[0], gpu_after[1] - gpu_before[1])
    contention = [c for c in clients if c['pid'] not in limen_pids and c['name'] != 'WindowServer'
                  and c['gpu_percent'] >= 2.0]
    compile_cpu = compile_percent(after, percent)
    return dict(seconds=round(elapsed, 2), fps=fps,
                gpu_util=dict(mean=round(statistics.mean(util), 1) if util else None,
                              min=min(util, default=None), max=max(util, default=None), samples=len(util)),
                gpu_clients=clients, gpu_contention=contention,
                frontmost_fraction=round(sum(front) / len(front), 2) if front else None,
                cpu=dict(app=round(percent.get(session.app, 0), 1), vmm=round(percent.get(session.vmm, 0), 1),
                         game_worker=round(percent.get(worker, 0), 1) if worker else None,
                         compilers=round(compile_cpu, 1),
                         top=[dict(pid=p, name=after[p]['name'], nice=after[p]['nice'], cpu=round(v, 1))
                              for p, v in top]),
                compile_active=compile_cpu > COMPILE_BUSY_PERCENT,
                compile_log=compile_events(lines, worker),
                game_worker=worker, encoders=encoder_summary(found['LIMEN_KK_ENCODERS'], worker),
                log_truncated=cursor.truncated)


def cmd_sample(args):
    session = Session(args)
    settle = wait_settled(args.settle_cap) if args.wait_settled else None
    windows = []
    for index in range(args.repeat):
        window = measure_window(session, args.seconds)
        windows.append(window)
        print_window(window, index + 1, args.repeat)
    fronts = [w['frontmost_fraction'] for w in windows if w['frontmost_fraction'] is not None]
    identity = session.identity(round(statistics.mean(fronts), 2) if fronts else None)
    session.game_worker = session.game_worker or next((w['game_worker'] for w in windows if w['game_worker']), None)
    identity['game_worker'] = session.game_worker
    identity['game_worker_driver'] = session.libraries.get(session.game_worker, [])
    identity['game_worker_driver_sha256'] = content_identity(identity['game_worker_driver'])
    identity['game_worker_env'] = session.worker_env(session.game_worker)
    fps_values = [w['fps']['fps'] for w in windows if w['fps']['fps'] is not None]
    result = dict(kind='sample', label=args.label, time=time.strftime('%Y-%m-%dT%H:%M:%S%z'),
                  session=str(session.session), settle=settle, identity=identity, windows=windows,
                  aggregate=dict(fps_median=round(statistics.median(fps_values), 2) if fps_values else None,
                                 fps_min=min(fps_values, default=None), fps_max=max(fps_values, default=None),
                                 gpu_util_mean=round(statistics.mean([w['gpu_util']['mean'] for w in windows
                                                                      if w['gpu_util']['mean'] is not None]), 1)
                                 if any(w['gpu_util']['mean'] is not None for w in windows) else None,
                                 compile_active_windows=sum(w['compile_active'] for w in windows)),
                  problems=session.problems(identity))
    if identity['frontmost_fraction'] is not None and identity['frontmost_fraction'] < 1.0:
        result['problems'].append(f"Limen was frontmost for {identity['frontmost_fraction']:.0%} of the samples")
    if result['aggregate']['compile_active_windows']:
        result['problems'].append('shader compilation was active (compiler CPU > 20%); use --wait-settled')
    if settle and not settle['settled']:
        result['problems'].append(f"compiles did not settle within {args.settle_cap:.0f} s")
    for window in windows:
        for client in window['gpu_contention']:
            result['problems'].append(f"GPU contention: {client['name']} ({client['pid']}) used "
                                      f"{client['gpu_percent']}% of the GPU")
    result['problems'] = list(dict.fromkeys(result['problems']))
    if args.repeat > 1:
        a = result['aggregate']
        print(f"fps median {a['fps_median']} (min {a['fps_min']}, max {a['fps_max']}), "
              f"GPU util mean {a['gpu_util_mean']}%")
    for problem in result['problems']:
        print(f'  ! {problem}')
    if args.json:
        write_json(Path(args.json), result)
        print(f'wrote {args.json}')
    return 0


def print_window(w, index, count):
    f, g, c = w['fps'], w['gpu_util'], w['cpu']
    head = f'[{index}/{count}] ' if count > 1 else ''
    front = f"{w['frontmost_fraction']:.0%}" if w['frontmost_fraction'] is not None else '?'
    print(f"{head}{w['seconds']} s: {f['fps']} fps ({f['frames']} frames over {f['measured_ms']} ms; "
          f"{f['app_names']}), GPU util {g['mean']}% (min {g['min']}, max {g['max']}), "
          f"Limen frontmost {front}")
    print(f"  host CPU: VMM {c['vmm']}%, game worker {c['game_worker']}%, app {c['app']}%, "
          f"compilers {c['compilers']}%{'  <- compiling' if w['compile_active'] else ''}")
    print('  top: ' + ', '.join(f"{t['name']}({t['pid']}) {t['cpu']}%" for t in c['top'][:6]))
    e = w['encoders']
    if e:
        r = e['per_second']
        print(f"  worker {e['worker']} per s: draws {r['draws']}, cmd buffers {r['cmd_buffers']}, "
              f"render enc {r['render_encoders']}, compute interrupts {r['compute_interrupts']}, "
              f"one-draw passes {r['render_one_draw']}, dispatches {r['dispatches']}, "
              f"tess batches {r['tess_batches']}; heap peak {e['heap_peak_kb']} KiB")
    else:
        print('  no LIMEN_KK_ENCODERS report for the game worker in this window (reports come every 5 s)')
    if f['gaps'] or f['resets'] or f['app_changes']:
        print(f"  display reports: {f['gaps']} gaps, {f['resets']} resets, {f['app_changes']} app changes")


# ---------------------------------------------------------------- GPU intervals

def iter_xctrace_rows(path: Path):
    """Yield {column: (fmt, text) | None} rows from an xctrace table export.

    xctrace writes each distinct value once with an id and refers back to it
    with ref=, so values are remembered by id while the file streams past.
    """
    columns, ids = None, {}
    with open(path, 'rb') as source:
        yield from _xctrace_rows(source, columns, ids)


def _xctrace_rows(source, columns, ids):
    for _, element in ET.iterparse(source, events=('end',)):
        if element.tag == 'schema':
            columns = [c.findtext('mnemonic') for c in element.findall('col')]
        elif element.tag == 'row' and columns:
            for node in element.iter():
                if node.get('id'):
                    ids[node.get('id')] = (node.get('fmt'), node.text)
            row = {}
            for column, child in zip(columns, list(element)):
                if child.tag == 'sentinel':
                    row[column] = None
                elif child.get('ref'):
                    row[column] = ids.get(child.get('ref'))
                else:
                    row[column] = (child.get('fmt'), child.text)
            element.clear()
            yield row


def _number(value):
    text = value[1] if value else None
    return int(text) if text and text.lstrip('-').isdigit() else 0


def _fmt(value):
    return value[0] if value else None


BUCKETS = ((20e3, '<20us'), (100e3, '<100us'), (1e6, '<1ms'), (5e6, '<5ms'), (float('inf'), '>=5ms'))


def summarize_intervals(path: Path, worker=None, fps=None, top=10) -> dict:
    """Per-channel GPU time for the game worker from a metal-gpu-intervals export.

    Only depth-0 rows count (nested rows overlap their parent). Rows without a
    process are mostly the attached worker's but are not attributed by
    Instruments, so they are counted with it and reported separately.
    """
    owners, others = {'worker': 0, 'unattributed': 0}, {}
    intervals, longest = {}, []
    first, last, rows, nested = None, None, 0, 0
    for row in iter_xctrace_rows(path):
        rows += 1
        depth = _fmt(row.get('event-depth'))
        if depth not in (None, '0'):
            nested += 1
            continue
        start, duration = _number(row.get('start')), _number(row.get('duration'))
        first = start if first is None else min(first, start)
        last = start + duration if last is None else max(last, start + duration)
        process = _fmt(row.get('process'))
        match = re.search(r'\((\d+)\)\s*$', process or '')
        if process is None:
            owner = 'unattributed'
        elif worker is None or (match and int(match.group(1)) == worker):
            owner = 'worker'
        else:
            others[process] = others.get(process, 0) + duration
            continue
        owners[owner] += 1
        channel = _fmt(row.get('channel-name')) or '?'
        intervals.setdefault(channel, []).append((start, start + duration))
        longest.append((duration, start, channel, _fmt(row.get('encoder-id')),
                        _fmt(row.get('cmdbuffer-id')), owner, (_fmt(row.get('event-label')) or '')[:60]))
        if len(longest) > top * 20:
            longest = sorted(longest, reverse=True)[:top]
    window_ms = (last - first) / 1e6 if first is not None else 0
    frames = fps * window_ms / 1000 if fps and window_ms else None
    channels = {}
    for channel, spans in sorted(intervals.items()):
        accumulated = sum(b - a for a, b in spans)
        buckets = {}
        for a, b in spans:
            label = next(name for limit, name in BUCKETS if b - a < limit)
            count, total = buckets.get(label, (0, 0.0))
            buckets[label] = (count + 1, total + (b - a) / 1e6)
        channels[channel] = dict(count=len(spans), accumulated_ms=round(accumulated / 1e6, 2),
                                 union_ms=round(union(spans) / 1e6, 2),
                                 avg_us=round(accumulated / len(spans) / 1e3, 1),
                                 ms_per_frame=round(accumulated / 1e6 / frames, 3) if frames else None,
                                 buckets={name: [buckets[name][0], round(buckets[name][1], 2)]
                                          for _, name in BUCKETS if name in buckets})
    busy = union([s for spans in intervals.values() for s in spans]) / 1e6
    busy_percent = round(100 * busy / window_ms, 1) if window_ms else None
    hint = None
    if busy_percent is not None:
        if busy_percent >= 90:
            hint = 'GPU busy >= 90% of the window: likely GPU-bound; look at the longest channel and passes'
        elif busy_percent < 60:
            hint = ('GPU idle for much of the window: likely CPU/submission-bound (guest, transport or '
                    'driver encoding); sample host/guest CPU next')
    return dict(rows=rows, nested_rows=nested, owners=owners,
                other_processes_ms={k: round(v / 1e6, 2) for k, v in sorted(others.items(), key=lambda kv: -kv[1])},
                window_ms=round(window_ms, 2), fps=fps, frames=round(frames, 1) if frames else None,
                channels=channels, busy_union_ms=round(busy, 2), busy_percent=busy_percent,
                busy_ms_per_frame=round(busy / frames, 3) if frames else None,
                longest=[dict(duration_ms=round(d / 1e6, 3), at_ms=round((s - first) / 1e6, 2), channel=c,
                              encoder=e, cmdbuffer=cb, owner=o, label=lbl)
                         for d, s, c, e, cb, o, lbl in sorted(longest, reverse=True)[:top]],
                hint=hint,
                semantics='depth-0 metal-gpu-intervals of the attached worker plus unattributed rows; '
                          'channels overlap, so per-channel union can exceed busy share')


def format_intervals(s: dict) -> str:
    lines = [f"window {s['window_ms']} ms, fps {s['fps']}, frames {s['frames']}; "
             f"busy union {s['busy_union_ms']} ms = {s['busy_percent']}% "
             f"({s['busy_ms_per_frame']} ms/frame)",
             f"rows {s['rows']} (nested {s['nested_rows']}); worker {s['owners']['worker']}, "
             f"unattributed {s['owners']['unattributed']}"]
    for channel, c in s['channels'].items():
        buckets = ', '.join(f'{name} {c["buckets"][name][0]}/{c["buckets"][name][1]}ms'
                            for _, name in BUCKETS if name in c['buckets'])
        lines.append(f"  {channel:<9} n {c['count']:>6}  sum {c['accumulated_ms']:>8} ms  union {c['union_ms']:>8} ms"
                     f"  {c['ms_per_frame']} ms/frame  avg {c['avg_us']} us  [{buckets}]")
    if s['other_processes_ms']:
        others = sorted(s['other_processes_ms'].items(), key=lambda kv: -kv[1])
        lines.append('  other processes: ' + ', '.join(f'{k} {v} ms' for k, v in others))
    lines.append('  longest intervals:')
    for item in s['longest']:
        lines.append(f"    {item['duration_ms']:>8} ms at {item['at_ms']:>8} ms  {item['channel']:<9} "
                     f"enc {item['encoder']} cb {item['cmdbuffer']} {item['owner']} {item['label']}")
    if s['hint']:
        lines.append(f"  hint: {s['hint']}")
    return '\n'.join(lines)


def temp_dirs():
    dirs = {Path(tempfile.gettempdir()).resolve()}
    user = run(['getconf', 'DARWIN_USER_TEMP_DIR']).strip()
    if user:
        dirs.add(Path(user).resolve())
    return dirs


def spill_entries() -> set:
    """xctrace spill files (instruments*, *.ktrace) in the per-user temporary directories."""
    found = set()
    for directory in temp_dirs():
        for pattern in ('instruments*', '*.ktrace', '*/*.ktrace'):
            found.update(directory.glob(pattern))
    return found


def path_size(path: Path) -> int:
    if path.is_dir() and not path.is_symlink():
        return sum(p.stat().st_size for p in path.rglob('*') if p.is_file() and not p.is_symlink())
    return path.lstat().st_size if path.exists() else 0


def remove_new_spill(before: set) -> dict:
    """Delete spill files created since `before` that no process holds open."""
    removed, kept, freed = [], [], 0
    for path in sorted(spill_entries() - before):
        if run(['/usr/sbin/lsof', '-t', '+D' if path.is_dir() else '--', str(path)]).strip():
            kept.append(str(path))
            continue
        size = path_size(path)
        try:
            shutil.rmtree(path) if path.is_dir() and not path.is_symlink() else path.unlink()
            removed.append(str(path))
            freed += size
        except OSError:
            kept.append(str(path))
    return dict(removed=removed, kept_open=kept, freed_gib=round(freed / 1024 ** 3, 2))


def export_intervals(trace: Path, output: Path) -> int:
    with output.with_suffix('.export.log').open('w') as log:
        return subprocess.run(['xcrun', 'xctrace', 'export', '--input', str(trace), '--xpath',
                               '/trace-toc/run[@number="1"]/data/table[@schema="metal-gpu-intervals"]',
                               '--output', str(output)], stdout=log, stderr=subprocess.STDOUT,
                              timeout=600).returncode


def results_dir(args, prefix) -> Path:
    if args.out:
        return Path(args.out)
    return ROOT / 'build/results' / (args.name or f'{prefix}-{now_stamp()}')


def cmd_gpu_trace(args):
    if args.from_xml:
        summary = summarize_intervals(Path(args.from_xml), args.worker, args.fps, args.top)
        print(format_intervals(summary))
        if args.json:
            write_json(Path(args.json), dict(kind='gpu-trace', source=args.from_xml, summary=summary))
        return 0
    session = Session(args)
    worker = session.game_worker
    if worker is None:
        raise SystemExit('No game worker found; pass --worker PID')
    if free_gib() < args.min_free_gib:
        raise SystemExit(f'Only {free_gib():.0f} GiB free; xctrace spills several GiB. Need {args.min_free_gib}.')
    out = results_dir(args, 'live-gpu-trace')
    out.mkdir(parents=True, exist_ok=True)
    trace = out / 'gpu.trace'
    if trace.exists():
        raise SystemExit(f'{trace} exists; choose another --out/--name')
    front_pid, _ = frontmost()
    spill_before = spill_entries()
    cursor = LogCursor(session.session)
    baseline = session.display[-1:]
    print(f'recording {args.seconds} s of Metal Application + GPU on worker {worker} ...')
    result = dict(kind='gpu-trace', label=args.label, time=time.strftime('%Y-%m-%dT%H:%M:%S%z'),
                  worker=worker, seconds=args.seconds, trace=str(trace),
                  frontmost_at_start=front_pid == session.app,
                  identity=session.identity(1.0 if front_pid == session.app else 0.0))
    xml = out / 'metal-gpu-intervals.xml'
    fps = dict(fps=None)
    try:  # spill files are removed even when recording fails or is interrupted
        try:
            with (out / 'record.log').open('w') as log:
                code = subprocess.run(['xcrun', 'xctrace', 'record', '--instrument', 'Metal Application',
                                       '--instrument', 'GPU', '--attach', str(worker),
                                       '--time-limit', f'{args.seconds:g}s', '--output', str(trace)],
                                      stdout=log, stderr=subprocess.STDOUT,
                                      timeout=args.seconds + 180).returncode
        except subprocess.TimeoutExpired:
            code = 'timeout'
        lines = cursor.read_new()
        fps = fps_from_reports(window_reports(baseline, events(lines, ('LIMEN_DISPLAY_REPORT',))['LIMEN_DISPLAY_REPORT']))
        result.update(record_exit=code, fps_during_record=fps)
        if code or not trace.exists():
            result['error'] = f'xctrace record failed ({code}); see {out / "record.log"}'
        elif export_intervals(trace, xml):
            result['error'] = f'xctrace export failed; see {xml.with_suffix(".export.log")}'
        else:
            result['summary'] = summarize_intervals(xml, worker, fps['fps'], args.top)
    finally:
        result['spill_cleanup'] = remove_new_spill(spill_before)
        if not args.keep_xml and xml.exists():
            xml.unlink()
        if args.delete_trace and trace.exists():
            shutil.rmtree(trace)
            result['trace'] = None
        write_json(out / 'gpu-trace.json', result)
    if 'summary' in result:
        text = format_intervals(result['summary'])
        (out / 'gpu-trace-summary.txt').write_text(text + '\n')
        print(text)
    print(f"fps during the record command (includes attach/stop): {fps['fps']}")
    print(f"spill cleanup: removed {len(result['spill_cleanup']['removed'])} "
          f"({result['spill_cleanup']['freed_gib']} GiB), still open {result['spill_cleanup']['kept_open']}")
    if result.get('error'):
        print(f"! {result['error']}")
    print(f'wrote {out}')
    if result['trace']:
        print(RETENTION_NOTE)
    return 1 if result.get('error') else 0


# ---------------------------------------------------------------- guest

GUEST_SCRIPT = r'''
snap() { for d in /proc/[0-9]*; do read -r line 2>/dev/null < "$d/stat" && printf '%s\n' "$line"; done; }
echo "@@meta"; getconf CLK_TCK 2>/dev/null || echo 100; getconf _NPROCESSORS_ONLN 2>/dev/null || echo 0
cat /proc/loadavg; grep -E '^(MemTotal|MemAvailable|SwapTotal|SwapFree):' /proc/meminfo
echo "@@up0"; cat /proc/uptime; echo "@@stat0"; snap
sleep 2
echo "@@up1"; cat /proc/uptime; echo "@@stat1"; snap
echo "@@cmd"
for d in /proc/[0-9]*; do c=$(tr '\000' ' ' < "$d/cmdline" 2>/dev/null | cut -c1-240); [ -n "$c" ] && printf '%s %s\n' "${d#/proc/}" "$c"; done
echo "@@env"
for d in /proc/[0-9]*; do
  e=$(tr '\000' '\n' < "$d/environ" 2>/dev/null | grep -E '^(SteamAppId|STEAM_COMPAT_APP_ID|SteamGameId)=') || continue
  printf '@pid %s\n' "${d#/proc/}"
  tr '\000' '\n' < "$d/environ" 2>/dev/null | grep -E '^(SteamAppId|STEAM_COMPAT_APP_ID|SteamGameId|VKD3D_[A-Z_]*|PROTON_[A-Z_]*|WINEDEBUG|WINEDLLOVERRIDES|DXVK_[A-Z_]*|VK_[A-Z_]*|MESA_[A-Z_]*|ZINK_[A-Z_]*|VN_[A-Z_]*|GALLIUM_[A-Z_]*|LIBGL_[A-Z_]*|LD_PRELOAD|FEX_[A-Z_]*|NPT_[A-Z_]*|LIMEN_[A-Z_]*)=' | cut -c1-300
done
echo "@@vdf"
for f in "$HOME"/.local/share/Steam/userdata/*/config/localconfig.vdf; do
  [ -f "$f" ] || continue; printf '@file %s\n' "$f"
  grep -E '^[[:space:]]*"[0-9]+"[[:space:]]*$|"LaunchOptions"' "$f"
done
echo "@@end"
'''

WINE_SYSTEM = {'wineserver', 'services.exe', 'winedevice.exe', 'explorer.exe', 'plugplay.exe',
               'svchost.exe', 'rpcss.exe', 'tabtip.exe', 'conhost.exe', 'steam.exe', 'rundll32.exe',
               'wineboot.exe', 'start.exe', 'steamwebhelper.exe', 'winedbg.exe', 'cmd.exe',
               'crashpad_handler.exe', 'steamerrorreporter.exe', 'iexplore.exe'}

# Limen's own launch environment sets PROTON_LOG=-fex (Proton log without FEX's
# per-exception log), WINEDEBUG with +loaddll (one line per DLL load) and the
# fossilize/MSC capture layers. Those are product behaviour, not debug runs.
WINE_BENIGN_CHANNELS = {'loaddll', 'timestamp', 'pid', 'tid', 'threadname', 'fex'}
PRODUCT_LAYERS = {'VK_LAYER_fossilize', 'VK_LAYER_LIMEN_msc_device_capture'}


def wine_debug_active(value: str) -> bool:
    """True when WINEDEBUG enables trace/warn/fixme output beyond Limen's defaults."""
    for token in value.split(','):
        if '+' not in token:
            continue
        cls, _, channel = token.partition('+')
        if cls in ('', 'trace', 'warn', 'fixme') and channel not in WINE_BENIGN_CHANNELS:
            return True
    return False


# Variable -> predicate saying whether the value turns on costly logging/overlays.
DEBUG_RULES = {
    'WINEDEBUG': wine_debug_active,
    'PROTON_LOG': lambda v: v not in ('', '0', '-fex'),
    'VKD3D_DEBUG': lambda v: v.lower() not in ('', 'none', 'err', 'error', 'fixme', 'warn'),
    'VKD3D_SHADER_DEBUG': lambda v: v.lower() not in ('', 'none', 'err', 'error', 'fixme', 'warn'),
    'DXVK_LOG_LEVEL': lambda v: v.lower() in ('debug', 'trace'),
    'DXVK_HUD': lambda v: v not in ('', '0'),
    'DXVK_NVAPI_LOG_LEVEL': lambda v: v.lower() in ('trace', 'debug'),
    'GALLIUM_HUD': lambda v: v not in ('', '0'),
    'MESA_DEBUG': lambda v: v not in ('', '0', 'silent'),
    'VK_LOADER_DEBUG': lambda v: v not in ('', '0', 'none'),
    'VK_INSTANCE_LAYERS': lambda v: any(layer and layer not in PRODUCT_LAYERS for layer in v.split(':')),
    'VK_LOADER_LAYERS_ENABLE': lambda v: bool(v),
    'ZINK_DEBUG': lambda v: v not in ('', '0'),
    'VN_DEBUG': lambda v: v not in ('', '0'),
    'MESA_VK_TRACE': lambda v: bool(v),
    'FEX_SILENTLOG': lambda v: v == '0',
    'NPT_DEBUG': lambda v: v not in ('', '0'),
    'LD_PRELOAD': lambda v: bool(v.strip()),
}


def debug_findings(env: dict) -> list:
    return [f'{key}={env[key]}' for key, active in DEBUG_RULES.items() if key in env and active(env[key])]


def launch_option_findings(options: str) -> list:
    """Debug variables assigned in a Steam LaunchOptions string (VAR=value ... %command%)."""
    assigned = dict(m.groups() for m in re.finditer(r'(?:^|\s)([A-Z][A-Z0-9_]*)=(\S*)', options))
    return debug_findings(assigned)


def launch_options(text: str) -> dict:
    """appid -> non-empty LaunchOptions from grep output of localconfig.vdf."""
    result, app = {}, None
    for line in text.splitlines():
        key = re.fullmatch(r'\s*"(\d+)"\s*', line)
        if key:
            app = key.group(1)
            continue
        value = re.search(r'"LaunchOptions"\s+"((?:[^"\\]|\\.)*)"', line)
        if value and value.group(1).strip() and app:
            result[app] = value.group(1).replace('\\"', '"').replace('\\\\', '\\')
    return result


def parse_stat(line: str):
    """pid, comm, utime+stime ticks from /proc/<pid>/stat (comm may contain ')' or spaces)."""
    head, _, tail = line.rpartition(')')
    pid, _, comm = head.partition(' (')
    fields = tail.split()
    return int(pid), comm, int(fields[11]) + int(fields[12])


def parse_guest_output(text: str) -> dict:
    sections, current = {}, None
    for line in text.splitlines():
        if line.startswith('@@'):
            current = line[2:].strip()
            sections[current] = []
        elif current:
            sections[current].append(line)
    meta = sections.get('meta', [])
    hz = int(meta[0]) if meta and meta[0].isdigit() else 100
    cpus = int(meta[1]) if len(meta) > 1 and meta[1].isdigit() else None
    memory = {m.group(1): int(m.group(2)) // 1024 for m in
              (re.match(r'(\w+):\s+(\d+)', line) for line in meta[3:]) if m}
    up0 = float(sections.get('up0', ['0'])[0].split()[0])
    up1 = float(sections.get('up1', ['0'])[0].split()[0])
    elapsed = max(up1 - up0, 1e-6)
    t0 = {}
    for line in sections.get('stat0', []):
        try:
            pid, comm, ticks = parse_stat(line)
            t0[pid] = ticks
        except (ValueError, IndexError):
            pass
    names, cpu = {}, {}
    for line in sections.get('stat1', []):
        try:
            pid, comm, ticks = parse_stat(line)
        except (ValueError, IndexError):
            continue
        names[pid] = comm
        if pid in t0:
            cpu[pid] = round((ticks - t0[pid]) / hz / elapsed * 100, 1)
    commands = {}
    for line in sections.get('cmd', []):
        pid, _, command = line.partition(' ')
        if pid.isdigit():
            commands[int(pid)] = command.strip()
    envs, pid = {}, None
    for line in sections.get('env', []):
        if line.startswith('@pid '):
            pid = int(line.split()[1])
            envs[pid] = {}
        elif pid is not None and '=' in line:
            key, value = line.split('=', 1)
            envs[pid][key] = value
    vdf = '\n'.join(line for line in sections.get('vdf', []) if not line.startswith('@file '))
    return dict(hz=hz, cpus=cpus, loadavg=meta[2] if len(meta) > 2 else None, memory_mib=memory,
                elapsed_s=round(elapsed, 2), cpu=cpu, names=names, commands=commands, envs=envs,
                launch_options=launch_options(vdf), complete='end' in sections)


def exe_name(command: str):
    match = re.search(r'([^\\/ ]+\.exe)\b', command, re.I)
    return match.group(1) if match else None


def select_game_process(parsed: dict, app_id=None):
    """Highest-CPU non-system .exe whose environment names the running Steam app."""
    candidates = []
    for pid, env in parsed['envs'].items():
        name = exe_name(parsed['commands'].get(pid, '')) or parsed['names'].get(pid, '')
        if not name or name.lower() in WINE_SYSTEM or not name.lower().endswith('.exe'):
            continue
        ids = {env.get('SteamAppId'), env.get('STEAM_COMPAT_APP_ID'), env.get('SteamGameId')}
        if app_id and app_id not in ids:
            continue
        candidates.append((parsed['cpu'].get(pid, 0), pid))
    return max(candidates)[1] if candidates else None


def cmd_guest(args):
    session = Session(args)
    if not session.ssh_port:
        raise SystemExit('Developer SSH is off for this session (no --ssh-port); enable it in Advanced.')
    key = session.app_state / 'DeveloperAccess/id_ed25519'
    if not key.is_file():
        raise SystemExit(f'No developer key at {key}')
    latest = session.display[-1] if session.display else {}
    app_id = (latest.get('app_name') or '').removeprefix('steam_app_') or None
    command = ['/usr/bin/ssh', '-p', session.ssh_port, '-i', str(key), '-o', 'IdentitiesOnly=yes',
               '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', '-o', 'StrictHostKeyChecking=no',
               '-o', 'UserKnownHostsFile=/dev/null', '-o', 'LogLevel=ERROR', 'limen@127.0.0.1', 'sh', '-s']
    completed = subprocess.run(command, input=GUEST_SCRIPT, capture_output=True, text=True, timeout=60)
    if completed.returncode:
        raise SystemExit(f'ssh failed ({completed.returncode}): {completed.stderr.strip()}')
    parsed = parse_guest_output(completed.stdout)
    game = select_game_process(parsed, app_id) or select_game_process(parsed)
    env = parsed['envs'].get(game, {})
    top = sorted(parsed['cpu'].items(), key=lambda kv: -kv[1])[:15]
    wineserver = [dict(pid=p, cpu=parsed['cpu'].get(p, 0)) for p, n in parsed['names'].items() if n == 'wineserver']
    findings = debug_findings(env)
    result = dict(kind='guest', label=args.label, time=time.strftime('%Y-%m-%dT%H:%M:%S%z'),
                  guest_app=latest.get('app_name'), cpus=parsed['cpus'], loadavg=parsed['loadavg'],
                  memory_mib=parsed['memory_mib'], window_s=parsed['elapsed_s'],
                  top=[dict(pid=p, name=parsed['names'].get(p), cpu=c,
                            command=parsed['commands'].get(p, '')[:120]) for p, c in top],
                  wineserver=wineserver,
                  game=dict(pid=game, name=exe_name(parsed['commands'].get(game, '')) if game else None,
                            cpu=parsed['cpu'].get(game)) if game else None,
                  game_env=env, debug_active=findings, launch_options=parsed['launch_options'],
                  complete=parsed['complete'])
    for app, options in parsed['launch_options'].items():
        hits = launch_option_findings(options)
        if hits:
            where = 'the running game' if app == app_id else f'app {app}'
            findings.append(f'Steam LaunchOptions for {where} set {", ".join(hits)}')
    print_guest(result)
    if args.json:
        write_json(Path(args.json), result)
    return 0


def print_guest(r):
    print(f"guest: {r['cpus']} CPUs, load {r['loadavg']}, memory {r['memory_mib']} MiB, window {r['window_s']} s")
    print('  top CPU (100% = one guest core):')
    for row in r['top']:
        print(f"    {row['cpu']:>6}%  {row['pid']:>6}  {row['name']:<16} {row['command'][:80]}")
    print(f"  wineserver: {r['wineserver']}")
    print(f"  game: {r['game']}")
    for key, value in sorted(r['game_env'].items()):
        if not key.startswith('LIMEN_'):
            print(f'    {key}={value}')
    if r['launch_options']:
        print('  Steam LaunchOptions (non-empty):')
        for app, value in r['launch_options'].items():
            print(f'    {app}: {value}')
    if r['debug_active']:
        print('  !!! DEBUG LOGGING/OVERLAY ACTIVE - timings are not product behaviour:')
        for item in r['debug_active']:
            print(f'  !!!   {item}')
    if not r['complete']:
        print('  ! guest output was incomplete')


# ---------------------------------------------------------------- compare

FRONT_STATES = ((0.95, 'frontmost'), (0.05, 'mixed'), (-1, 'background'))


def file_sha256(path) -> str | None:
    try:
        digest = hashlib.sha256()
        with open(path, 'rb') as f:
            for chunk in iter(lambda: f.read(1 << 20), b''):
                digest.update(chunk)
        return digest.hexdigest()
    except OSError:
        return None


def content_identity(paths) -> dict:
    """{file name: sha256}, so two app copies with the same files compare equal."""
    return {os.path.basename(p): file_sha256(p) for p in paths or []}


def bundle_relative_env(env, bundle) -> dict | None:
    if env is None:
        return None
    env = {k: v for k, v in env.items() if not VOLATILE_ENV.search(k)}
    return {k: v.replace(bundle, '<app>') for k, v in env.items()} if bundle else env


def front_state(fraction):
    if fraction is None:
        return None
    return next(name for limit, name in FRONT_STATES if fraction >= limit)


def compare_rules(a: dict, b: dict, allow=()) -> tuple:
    """(refusals, warnings) for comparing two sample JSONs."""
    refusals, warnings = [], []
    ia, ib = a['identity'], b['identity']
    for name, sample in (('A', a), ('B', b)):
        if not sample['identity'].get('nice_all_zero', False):
            refusals.append(f'{name}: a Limen process ran at non-zero nice {sample["identity"].get("nice")}')
        if front_state(sample['identity'].get('frontmost_fraction')) == 'mixed':
            refusals.append(f'{name}: Limen was frontmost only part of the time')
        if sample.get('aggregate', {}).get('compile_active_windows'):
            warnings.append(f'{name}: shader compilation was active in some windows')
        if sample.get('settle') and not sample['settle'].get('settled'):
            warnings.append(f'{name}: compiles had not settled')
        if any(w.get('gpu_contention') for w in sample.get('windows', [])):
            warnings.append(f'{name}: another process used the GPU (see gpu_contention)')
        if len(sample.get('windows', [])) < 2:
            warnings.append(f'{name}: one window only; use --repeat 3 or more')
    for name, sample in (('A', a), ('B', b)):
        if front_state(sample['identity'].get('frontmost_fraction')) == 'background':
            warnings.append(f'{name}: Limen was not frontmost; fine for A/B if both match, not a baseline')
    hard = dict(frontmost=(front_state(ia.get('frontmost_fraction')), front_state(ib.get('frontmost_fraction'))),
                guest_app=(ia.get('guest_app'), ib.get('guest_app')),
                refresh_millihz=(ia.get('refresh_millihz'), ib.get('refresh_millihz')),
                display_size=(ia.get('display_size'), ib.get('display_size')),
                host=(ia.get('host'), ib.get('host')), power=(ia.get('power'), ib.get('power')))
    for key, (va, vb) in hard.items():
        if va != vb:
            (warnings if key in allow else refusals).append(f'{key} differs: {va} vs {vb}')
    # Two app copies differ by path; compare file contents when both results have them.
    hashed = all(i.get('game_worker_driver_sha256') for i in (ia, ib))
    soft = dict(driver=tuple(i.get('game_worker_driver_sha256' if hashed else 'game_worker_driver') for i in (ia, ib)),
                worker_env=tuple(bundle_relative_env(i.get('game_worker_env'), i.get('app_bundle') if hashed else None)
                                 for i in (ia, ib)),
                stack=(ia.get('stack'), ib.get('stack')), runtime=(ia.get('runtime'), ib.get('runtime')),
                app_bundle=tuple(i.get('app_binary_sha256' if hashed else 'app_bundle') for i in (ia, ib)))
    for key, (va, vb) in soft.items():
        if va is None or vb is None:  # older result without this field
            continue
        if va != vb:
            message = f'{key} differs: {describe_difference(va, vb)}'
            (warnings if key in allow else refusals).append(
                message + ('' if key in allow else f' (pass --allow {key} if this is the variable under test)'))
    return refusals, warnings


def describe_difference(a, b) -> str:
    if isinstance(a, dict) and isinstance(b, dict):
        keys = sorted(k for k in set(a) | set(b) if a.get(k) != b.get(k))
        return '; '.join(f'{k}: {a.get(k)!r} -> {b.get(k)!r}' for k in keys)
    return f'{a} vs {b}'


def metric_rows(sample: dict) -> dict:
    windows = sample.get('windows', [])
    rows = {'fps (median)': sample.get('aggregate', {}).get('fps_median'),
            'fps min': sample.get('aggregate', {}).get('fps_min'),
            'fps max': sample.get('aggregate', {}).get('fps_max'),
            'GPU util %': sample.get('aggregate', {}).get('gpu_util_mean')}

    def mean(values):
        values = [v for v in values if v is not None]
        return round(statistics.mean(values), 1) if values else None
    rows['VMM CPU %'] = mean(w['cpu']['vmm'] for w in windows)
    rows['worker CPU %'] = mean(w['cpu']['game_worker'] for w in windows)
    rows['compiler CPU %'] = mean(w['cpu']['compilers'] for w in windows)
    for key in ENCODER_RATES:
        rows[f'{key}/s'] = mean((w.get('encoders') or {}).get('per_second', {}).get(key) for w in windows)
    fps = rows['fps (median)']
    for key in ('draws', 'cmd_buffers', 'render_encoders', 'compute_interrupts', 'dispatches'):
        rate = rows.get(f'{key}/s')
        rows[f'{key}/frame'] = round(rate / fps, 1) if rate is not None and fps else None
    rows['heap_peak_kb'] = max(((w.get('encoders') or {}).get('heap_peak_kb') or 0 for w in windows), default=None)
    return rows


def cmd_compare(args):
    a, b = (json.loads(Path(p).read_text()) for p in (args.a, args.b))
    for name, sample in (('A', a), ('B', b)):
        if sample.get('kind') != 'sample':
            raise SystemExit(f'{name} is not a `sample --json` result')
    refusals, warnings = compare_rules(a, b, set(args.allow or ()))
    for item in warnings:
        print(f'  warning: {item}')
    if refusals:
        for item in refusals:
            print(f'  REFUSED: {item}')
        if not args.force:
            print('Not comparable. Fix the setup and re-measure, or pass --force to print anyway.')
            return 2
    ra, rb = metric_rows(a), metric_rows(b)
    print(f"{'metric':<26}{'A: ' + (a.get('label') or Path(args.a).stem):>22}"
          f"{'B: ' + (b.get('label') or Path(args.b).stem):>22}"
          f"{'delta':>12}{'delta %':>10}")
    for key in ra:
        va, vb = ra[key], rb.get(key)
        delta = round(vb - va, 2) if isinstance(va, (int, float)) and isinstance(vb, (int, float)) else None
        percent = f'{100 * delta / va:+.1f}' if delta is not None and va else ''
        print(f'{key:<26}{str(va):>22}{str(vb):>22}{str(delta) if delta is not None else "":>12}{percent:>10}')
    return 0 if not refusals else 2


# ---------------------------------------------------------------- capture

CAPTURE_WARNINGS = (
    'Frame capture needs a private KosmicKrisp build with LIMEN_KOSMICKRISP_TEST_GPU_TRIGGER=1.',
    'Capture builds use tessellation batch size 1: their counters and timings are not product behaviour.',
    "Apple's capture can crash the renderer worker in stopCapture on large (multi-GB) captures. "
    'Save the game first; a crashed worker loses the game\'s device.',
    'Each worker captures at most once; it stops after 2 s or 256 command buffers.')


def cmd_capture(args):
    for warning in CAPTURE_WARNINGS:
        print(f'! {warning}')
    session = Session(args)
    worker = session.game_worker
    if worker is None:
        raise SystemExit('No game worker found; pass --worker PID')
    lines = recent_lines(session.session, max_bytes=64 * 1024 ** 2)  # every rotated part
    marks = [m for m in (parse_capture(line) for line in lines) if m and m.get('worker') == worker]
    trigger = args.trigger or next((m['trigger'] for m in marks if 'trigger' in m), None)
    cache = session.worker_env(worker).get('LIMEN_KK_METAL_CACHE_DIR')
    if not trigger and cache and (Path(cache) / 'gpu-capture').is_dir():
        # The trigger line is printed once at worker start and has often rotated out of the log;
        # only capture builds create gpu-capture/ in the worker's Metal cache.
        trigger = str(Path(cache) / 'gpu-capture' / f'capture-next-{worker}')
    if not trigger:
        raise SystemExit(f'Worker {worker} is not a capture build: no LIMEN_GPU_CAPTURE trigger line and no '
                         'gpu-capture/ directory in its LIMEN_KK_METAL_CACHE_DIR.')
    if Path(trigger).exists():
        raise SystemExit(f'{trigger} already exists: another capture request is pending.')
    if any('stopped' in m or 'started' in m for m in marks):
        raise SystemExit(f'Worker {worker} already captured once this session; it will not capture again.')
    if free_gib() < args.min_free_gib:
        raise SystemExit(f'Only {free_gib():.0f} GiB free; captures reach several GiB. Need {args.min_free_gib}.')
    if not args.yes:
        raise SystemExit('Re-run with --yes after reading the warnings above.')
    out = results_dir(args, 'live-capture')
    out.mkdir(parents=True, exist_ok=True)
    identity = session.identity()  # before the trigger: the worker may not survive the capture
    cursor = LogCursor(session.session)
    Path(trigger).touch()
    print(f'triggered {trigger}; waiting for started=1 ...')
    started = stopped = None
    deadline = time.monotonic() + args.start_timeout
    log = []
    while time.monotonic() < deadline:
        time.sleep(0.5)
        for line in cursor.read_new():
            mark = parse_capture(line)
            if mark and mark.get('worker') == worker:
                log.append(mark)
                if 'started' in mark:
                    started = mark
                    deadline = time.monotonic() + args.stop_timeout
                if 'stopped' in mark:
                    stopped = mark
                if 'failed' in mark or 'disabled' in mark:
                    stopped = mark
        if stopped:
            break
        if worker not in processes():
            break
    result = dict(kind='capture', time=time.strftime('%Y-%m-%dT%H:%M:%S%z'), worker=worker,
                  marks=log, identity=identity, warnings=list(CAPTURE_WARNINGS))
    complete = bool(started and stopped and 'stopped' in stopped)
    source = Path(started['path']) if started and started.get('path') else None
    if not started and Path(trigger).exists():
        Path(trigger).unlink()
        result['error'] = 'the worker did not consume the trigger; removed it so it cannot fire later'
    elif not complete and worker not in processes():
        result['error'] = 'the worker exited during capture (Apple capture crash?); the gputrace is incomplete'
    elif not complete:
        result['error'] = f'no stopped=1 line ({stopped}); not moving the gputrace'
    elif source is None or not source.exists():
        result['error'] = f'stopped=1 was logged but {source} does not exist'
    else:
        size, stable, waited = -1, 0, 0
        while stable < 3 and waited < 120:  # let the bundle stop growing after stopCapture returns
            time.sleep(1)
            waited += 1
            current = path_size(source)
            stable = stable + 1 if current == size else 0
            size = current
        destination = out / source.name
        shutil.move(str(source), str(destination))
        result['gputrace'] = str(destination)
        result['gputrace_gib'] = round(size / 1024 ** 3, 2)
    write_json(out / 'capture.json', result)
    print(json.dumps({k: v for k, v in result.items() if k not in ('identity', 'warnings')}, indent=2))
    print(RETENTION_NOTE)
    return 1 if result.get('error') else 0


# ---------------------------------------------------------------- report

def cmd_report(args):
    directory = Path(args.dir)
    items = []
    for path in sorted(directory.rglob('*.json')):
        try:
            data = json.loads(path.read_text())
        except (OSError, ValueError):
            continue
        if isinstance(data, dict) and data.get('kind') in ('status', 'sample', 'gpu-trace', 'guest', 'capture'):
            items.append((path, data))
    if not items:
        raise SystemExit(f'No limen-profile JSON results under {directory}')
    out = Path(args.out) if args.out else directory / 'report.md'
    out.write_text(render_report(items, directory))
    print(f'wrote {out}')
    return 0


def render_report(items, directory: Path) -> str:
    lines = [f'# Live session profile: {directory.name}', '',
             f'Generated by `scripts/limen-profile report` on {time.strftime("%Y-%m-%d %H:%M %Z")}.', '']
    identity = next((d['identity'] for _, d in items if d.get('identity')), None)
    if identity:
        stack = identity.get('stack', {})
        lines += ['## Setup', '',
                  f"- Host: {identity['host'].get('model')} {identity['host'].get('chip')}, macOS "
                  f"{identity['host'].get('macos')} ({identity['host'].get('macos_build')}); power {identity.get('power')}",
                  f"- App bundle: `{identity.get('app_bundle')}`; runtime `{identity.get('runtime')}`",
                  f"- Stack: {stack.get('Selected stack')} (desktop {stack.get('Desktop')}); "
                  + ', '.join(f'`{k}={v}`' for k, v in stack.items() if k.startswith('LIMEN_')),
                  f"- Guest app {identity.get('guest_app')} at {identity.get('display_size')}, "
                  f"{(identity.get('refresh_millihz') or 0) / 1000} Hz",
                  f"- Game worker {identity.get('game_worker')} loaded: "
                  + ', '.join(f'`{p}`' for p in identity.get('game_worker_driver', [])), '']
    samples = [(p, d) for p, d in items if d['kind'] == 'sample']
    if samples:
        lines += ['## Samples', '',
                  '| file | label | windows | fps median (min-max) | GPU util % | VMM CPU % | worker CPU % '
                  '| draws/s | cmd buffers/s | frontmost | nice 0 | compiling |',
                  '|---|---|---|---|---|---|---|---|---|---|---|---|']
        for path, d in samples:
            rows, a = metric_rows(d), d['aggregate']
            lines.append(f"| `{path.relative_to(directory)}` | {d.get('label') or ''} | {len(d['windows'])} "
                         f"| {a['fps_median']} ({a['fps_min']}-{a['fps_max']}) | {a['gpu_util_mean']} "
                         f"| {rows['VMM CPU %']} | {rows['worker CPU %']} | {rows['draws/s']} "
                         f"| {rows['cmd_buffers/s']} | {d['identity'].get('frontmost_fraction')} "
                         f"| {d['identity'].get('nice_all_zero')} | {a['compile_active_windows']} |")
        lines.append('')
    for path, d in items:
        if d['kind'] == 'gpu-trace' and d.get('summary'):
            lines += [f'## GPU trace `{path.relative_to(directory)}` {d.get("label") or ""}', '',
                      '```', format_intervals(d['summary']), '```', '']
    for path, d in items:
        if d['kind'] == 'guest':
            lines += [f'## Guest `{path.relative_to(directory)}`', '',
                      f"- Game {d.get('game')}; wineserver {d.get('wineserver')}; load {d.get('loadavg')}",
                      f"- Debug logging active: {d.get('debug_active') or 'none'}",
                      f"- Steam LaunchOptions: {d.get('launch_options') or 'none'}", '',
                      '| CPU % | pid | name |', '|---|---|---|']
            lines += [f"| {t['cpu']} | {t['pid']} | {t['name']} |" for t in d['top'][:10]]
            lines.append('')
        if d['kind'] == 'capture':
            lines += [f'## Frame capture `{path.relative_to(directory)}`', '',
                      f"- Worker {d['worker']}: {d.get('gputrace') or d.get('error')}",
                      '- Capture builds use tessellation batch size 1; not product counters.', '']
    problems = sorted({p for _, d in items for p in d.get('problems', [])})
    lines += ['## Problems recorded', ''] + ([f'- {p}' for p in problems] or ['- none']) + ['']
    return '\n'.join(lines)


# ---------------------------------------------------------------- CLI

def main(argv=None):
    parser = argparse.ArgumentParser(prog='limen-profile', description=__doc__.splitlines()[0])
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument('--application-support-root', help='app-state root (default: from the running VMM)')
    common.add_argument('--session', help='session log directory (default: newest for the running app)')
    common.add_argument('--worker', type=int, help='renderer worker pid (default: most draws)')
    common.add_argument('--vmm-pid', type=int, help='VMM pid when several run')
    sub = parser.add_subparsers(dest='command', required=True)

    p = sub.add_parser('status', parents=[common], help='find the session, workers, loaded driver, nice and frontmost app')
    p.add_argument('--json')
    p.set_defaults(func=cmd_status)

    p = sub.add_parser('sample', parents=[common], help='fps, GPU util, host CPU and KK encoder rates over a window')
    p.add_argument('--seconds', type=float, default=10.0)
    p.add_argument('--repeat', type=int, default=1)
    p.add_argument('--wait-settled', action='store_true', help='first wait until compiler CPU < 20%% for 20 s')
    p.add_argument('--settle-cap', type=float, default=300.0, help='maximum settle wait in seconds')
    p.add_argument('--label')
    p.add_argument('--json')
    p.set_defaults(func=cmd_sample)

    p = sub.add_parser('gpu-trace', parents=[common], help='xctrace Metal Application + GPU on the game worker, summarized')
    p.add_argument('--seconds', type=float, default=3.0)
    p.add_argument('--out', help='output directory (default <results>/live-gpu-trace-<time>)')
    p.add_argument('--name', help='directory name in the results directory')
    p.add_argument('--label')
    p.add_argument('--top', type=int, default=10)
    p.add_argument('--keep-xml', action='store_true')
    p.add_argument('--delete-trace', action='store_true', help='delete the .trace after summarizing')
    p.add_argument('--min-free-gib', type=float, default=30.0)
    p.add_argument('--from-xml', help='only summarize an existing metal-gpu-intervals export')
    p.add_argument('--fps', type=float, help='with --from-xml: fps for per-frame figures')
    p.add_argument('--json', help='with --from-xml: write the summary JSON here')
    p.set_defaults(func=cmd_gpu_trace)

    p = sub.add_parser('guest', parents=[common], help='guest CPU, game debug environment and Steam launch options (read-only SSH)')
    p.add_argument('--label')
    p.add_argument('--json')
    p.set_defaults(func=cmd_guest)

    p = sub.add_parser('compare', help='compare two `sample --json` results; refuses unlike setups')
    p.add_argument('a')
    p.add_argument('b')
    p.add_argument('--allow', action='append', choices=('driver', 'worker_env', 'stack', 'runtime', 'app_bundle', 'power',
                                                        'host', 'display_size', 'refresh_millihz', 'guest_app',
                                                        'frontmost'),
                   help='a difference that is the variable under test (repeatable)')
    p.add_argument('--force', action='store_true')
    p.set_defaults(func=cmd_compare)

    p = sub.add_parser('capture', parents=[common], help='triggered Metal frame capture (private capture builds only)')
    p.add_argument('--yes', action='store_true')
    p.add_argument('--trigger', help='trigger file path when the trigger line rotated out of the log')
    p.add_argument('--out')
    p.add_argument('--name')
    p.add_argument('--min-free-gib', type=float, default=60.0)
    p.add_argument('--start-timeout', type=float, default=10.0)
    p.add_argument('--stop-timeout', type=float, default=60.0)
    p.set_defaults(func=cmd_capture)

    p = sub.add_parser('report', help='bundle the JSON results in DIR into report.md')
    p.add_argument('dir')
    p.add_argument('--out')
    p.set_defaults(func=cmd_report)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == '__main__':
    sys.exit(main())
