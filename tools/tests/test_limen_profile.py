"""Live-session profiling toolkit: log parsing, fps, worker choice, traces, A/B rules."""
import argparse
from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import limen_profile as lp

FIXTURES = Path(__file__).resolve().parent / 'fixtures/limen_profile'


def display(ms, commits, app='steam_app_1', compositor=578, **extra):
    return dict(compositor_pid=compositor, sample_ms=ms, buffer_commits=commits, app_name=app,
                refresh_millihz=120002, width=1280, height=720, **extra)


class LogParsing(unittest.TestCase):
    def setUp(self):
        self.lines = (FIXTURES / 'session.log').read_text().splitlines()

    def test_real_lines_parse_with_stderr_prefix(self):
        found = lp.events(self.lines)
        self.assertEqual(len(found['LIMEN_DISPLAY_REPORT']), 3)  # the truncated report is skipped
        first = found['LIMEN_DISPLAY_REPORT'][0]
        self.assertEqual((first['sample_ms'], first['buffer_commits'], first['app_name']),
                         (1157768, 40092, 'steam_app_480'))
        workers = [e['worker'] for e in found['LIMEN_KK_ENCODERS']]
        self.assertEqual(workers, [4242, 4243])
        self.assertIn('sites', found['LIMEN_KK_ENCODERS'][0])
        self.assertEqual(found['LIMEN_SHADER_COMPILE'][0]['path'], 'msc')
        self.assertEqual(lp.parse_event('not a limen line'), None)

    def test_fixture_fps_and_worker(self):
        found = lp.events(self.lines)
        fps = lp.fps_from_reports(found['LIMEN_DISPLAY_REPORT'])
        self.assertEqual((fps['frames'], fps['measured_ms'], fps['fps']), (37, 1000, 37.0))
        self.assertEqual(lp.select_game_worker(found['LIMEN_KK_ENCODERS']), 4242)
        summary = lp.encoder_summary(found['LIMEN_KK_ENCODERS'], 4242)
        self.assertAlmostEqual(summary['per_second']['draws'], 316489 / 5.0, places=0)
        self.assertEqual(summary['per_second']['cmd_buffers'], round(3953 / 5.0, 1))

    def test_compile_events(self):
        result = lp.compile_events(self.lines, 4242)
        self.assertEqual(result['shader_compiles'], 1)
        self.assertEqual(result['by_path'], {'msc': 1})
        self.assertEqual(result['pipeline_futures_ended'], 1)

    def test_capture_lines(self):
        started = lp.parse_capture('[stderr] LIMEN_GPU_CAPTURE:worker=42:started=1:path=/a/b:c/w.gputrace')
        self.assertEqual(started, dict(worker=42, started=1, path='/a/b:c/w.gputrace'))
        stopped = lp.parse_capture('LIMEN_GPU_CAPTURE:worker=42:stopped=1:buffers=256:seconds=1.204')
        self.assertEqual((stopped['stopped'], stopped['buffers'], stopped['seconds']), (1, 256, '1.204'))
        trigger = lp.parse_capture('LIMEN_GPU_CAPTURE:worker=7:trigger=/x/gpu-capture/capture-next-7')
        self.assertEqual(trigger['trigger'], '/x/gpu-capture/capture-next-7')
        self.assertIsNone(lp.parse_capture('LIMEN_DISPLAY_REPORT:{}'))


class FramesPerSecond(unittest.TestCase):
    def test_steady(self):
        reports = [display(1000 + 500 * i, 100 + 30 * i) for i in range(5)]
        result = lp.fps_from_reports(reports)
        self.assertEqual((result['fps'], result['intervals'], result['gaps']), (60.0, 4, 0))

    def test_missing_sample_lengthens_one_interval(self):
        reports = [display(0, 0), display(500, 30), display(2500, 150), display(3000, 180)]
        result = lp.fps_from_reports(reports)
        self.assertEqual((result['fps'], result['gaps'], result['measured_ms']), (60.0, 1, 3000))

    def test_stale_baseline_is_dropped(self):
        baseline = [display(0, 0)]
        new = [display(132000 + 500 * i, 9000 + 60 * i) for i in range(5)]
        result = lp.fps_from_reports(lp.window_reports(baseline, new))
        self.assertEqual((result['fps'], result['measured_ms']), (120.0, 2000))
        recent = [display(131500, 8940)]
        self.assertEqual(lp.window_reports(recent, new), recent + new)

    def test_counter_wrap(self):
        top = 2 ** 32 - 10
        result = lp.fps_from_reports([display(0, top), display(1000, 50)])
        self.assertEqual((result['frames'], result['wraps'], result['resets']), (60, 1, 0))

    def test_reset_drops_interval(self):
        reports = [display(0, 5000), display(1000, 5060), display(2000, 3),  # compositor counter reset
                   display(3000, 63), display(100, 70),                     # guest clock went back
                   display(600, 100, compositor=999)]                      # new compositor
        result = lp.fps_from_reports(reports)
        self.assertEqual((result['frames'], result['measured_ms'], result['resets']), (120, 2000, 3))

    def test_malformed_and_empty(self):
        result = lp.fps_from_reports([{'sample_ms': 1}, display(0, 0)])
        self.assertEqual((result['fps'], result['malformed']), (None, 1))
        self.assertIsNone(lp.fps_from_reports([])['fps'])

    def test_app_change_is_flagged(self):
        result = lp.fps_from_reports([display(0, 0, app='a'), display(1000, 60, app='b')])
        self.assertEqual((result['app_changes'], result['app_names']), (1, ['a', 'b']))


class WorkerSelection(unittest.TestCase):
    def test_latest_report_with_most_draws(self):
        reports = [dict(worker=1, draws=900000, cmd_buffers=10), dict(worker=2, draws=5000),
                   dict(worker=1, draws=10), dict(worker=3, draws=40000)]
        self.assertEqual(lp.select_game_worker(reports), 3)
        self.assertEqual(lp.select_game_worker(reports, alive={1, 2}), 2)
        self.assertIsNone(lp.select_game_worker([dict(worker=4, draws=0, cmd_buffers=0)]))
        self.assertIsNone(lp.select_game_worker([]))

    def test_descendants(self):
        table = {1: dict(pid=1, ppid=0), 2: dict(pid=2, ppid=1), 3: dict(pid=3, ppid=2), 4: dict(pid=4, ppid=9)}
        self.assertEqual(sorted(lp.descendants(table, 1)), [2, 3])


class HostHelpers(unittest.TestCase):
    def test_cpu_seconds(self):
        self.assertAlmostEqual(lp.cpu_seconds('25:44.28'), 1544.28)
        self.assertAlmostEqual(lp.cpu_seconds('1:02:03.50'), 3723.5)
        self.assertAlmostEqual(lp.cpu_seconds('2-00:00:01.00'), 172801.0)

    def test_cpu_percent_ignores_reused_pid(self):
        before = {1: dict(cpu_s=10.0, comm='a'), 2: dict(cpu_s=5.0, comm='b')}
        after = {1: dict(cpu_s=12.0, comm='a'), 2: dict(cpu_s=6.0, comm='other'), 3: dict(cpu_s=1, comm='c')}
        self.assertEqual(lp.cpu_percent(before, after, 2.0), {1: 100.0})

    def test_procargs_keeps_spaces(self):
        strings = [b'/x/limen-vmm', b'', b'', b'/x/limen-vmm', b'--disk',
                   b'/Users/limen/Library/Application Support/Limen/machines/default/runtime.ext4',
                   b'A=1', b'LIMEN_KK_METAL_CACHE_DIR=/c', b'']
        argv, env = lp.parse_procargs(struct.pack('i', 3) + b'\0'.join(strings))
        self.assertEqual(argv[1:], ['--disk', '/Users/limen/Library/Application Support/Limen/machines/default/runtime.ext4'])
        self.assertEqual(env, {'A': '1', 'LIMEN_KK_METAL_CACHE_DIR': '/c'})
        self.assertEqual(lp.app_state_from(argv, []), Path('/Users/limen/Library/Application Support/Limen'))
        self.assertEqual(lp.app_state_from([], ['--application-support-root', '/s']), Path('/s'))


class SpillCleanup(unittest.TestCase):
    def test_removes_only_new_unopened_spill(self):
        with tempfile.TemporaryDirectory() as raw:
            temp = Path(raw)
            old = temp / 'instruments_old.ktrace'
            old.write_bytes(b'x')
            with patch.object(lp, 'temp_dirs', return_value={temp}), patch.object(lp, 'run', return_value=''):
                before = lp.spill_entries()
                new_file = temp / 'instrumentsABC.ktrace'
                new_file.write_bytes(b'y' * 10)
                new_dir = temp / 'instruments-spill'
                (new_dir / 'sub').mkdir(parents=True)
                (new_dir / 'sub/a.ktrace').write_bytes(b'z')
                unrelated = temp / 'other.txt'
                unrelated.write_text('keep')
                result = lp.remove_new_spill(before)
            self.assertTrue(old.exists() and unrelated.exists())
            self.assertFalse(new_file.exists() or new_dir.exists())
            self.assertEqual(len(result['removed']), 2)

    def test_keeps_spill_still_open(self):
        with tempfile.TemporaryDirectory() as raw:
            temp = Path(raw)
            with patch.object(lp, 'temp_dirs', return_value={temp}), patch.object(lp, 'run', return_value='123\n'):
                (temp / 'instruments1.ktrace').write_bytes(b'x')
                result = lp.remove_new_spill(set())
            self.assertTrue((temp / 'instruments1.ktrace').exists())
            self.assertEqual(len(result['kept_open']), 1)


class LogCursorRotation(unittest.TestCase):
    def test_reads_only_new_lines_across_rotation(self):
        with tempfile.TemporaryDirectory() as raw:
            session = Path(raw)
            (session / 'output.log').write_text('old 1\nold 2\n')
            cursor = lp.LogCursor(session)
            with (session / 'output.log').open('a') as log:
                log.write('new 1\n')
            (session / 'output.log').rename(session / 'output.1.log')  # app rotation
            (session / 'output.log').write_text('new 2\n')
            self.assertEqual(cursor.read_new(), ['new 1', 'new 2'])
            with (session / 'output.log').open('a') as log:
                log.write('new 3\n')
            self.assertEqual(cursor.read_new(), ['new 3'])
            self.assertFalse(cursor.truncated)
            self.assertEqual(lp.recent_lines(session), ['old 1', 'old 2', 'new 1', 'new 2', 'new 3'])


INTERVALS_XML = '''<?xml version="1.0"?>
<trace-query-result><node><schema name="metal-gpu-intervals">
<col><mnemonic>start</mnemonic></col><col><mnemonic>duration</mnemonic></col>
<col><mnemonic>channel-name</mnemonic></col><col><mnemonic>event-depth</mnemonic></col>
<col><mnemonic>event-label</mnemonic></col><col><mnemonic>process</mnemonic></col>
<col><mnemonic>cmdbuffer-id</mnemonic></col><col><mnemonic>encoder-id</mnemonic></col></schema>
<row><start-time id="1" fmt="0">0</start-time><duration id="2" fmt="2 ms">2000000</duration>
<gpu-channel-name id="3" fmt="Vertex">Vertex</gpu-channel-name><metal-nesting-level id="4" fmt="0">0</metal-nesting-level>
<formatted-label id="5" fmt="GPU Execution"><string id="6" fmt="x">x</string></formatted-label>
<process id="7" fmt="virgl_render_server (42)">42</process>
<metal-command-buffer-id id="8" fmt="0xa">10</metal-command-buffer-id><metal-command-buffer-id id="9" fmt="0xb">11</metal-command-buffer-id></row>
<row><start-time id="10" fmt="1">1000000</start-time><duration ref="2"/><gpu-channel-name id="11" fmt="Fragment">Fragment</gpu-channel-name>
<metal-nesting-level ref="4"/><formatted-label ref="5"/><sentinel/><metal-command-buffer-id ref="8"/><metal-command-buffer-id ref="9"/></row>
<row><start-time ref="10"/><duration id="12" fmt="10 us">10000</duration><gpu-channel-name ref="11"/>
<metal-nesting-level id="13" fmt="1">1</metal-nesting-level><formatted-label ref="5"/><process ref="7"/><sentinel/><sentinel/></row>
<row><start-time id="14" fmt="5">5000000</start-time><duration id="15" fmt="5 ms">5000000</duration><gpu-channel-name id="16" fmt="Compute">Compute</gpu-channel-name>
<metal-nesting-level ref="4"/><formatted-label ref="5"/><process id="17" fmt="WindowServer (417)">417</process><sentinel/><sentinel/></row>
<row><start-time id="18" fmt="8">8000000</start-time><duration ref="2"/><gpu-channel-name id="19" fmt="Compute">Compute</gpu-channel-name>
<metal-nesting-level ref="4"/><formatted-label ref="5"/><process ref="7"/><sentinel/><sentinel/></row>
</node></trace-query-result>
'''


class GpuIntervals(unittest.TestCase):
    def test_summary(self):
        with tempfile.TemporaryDirectory() as raw:
            path = Path(raw) / 'intervals.xml'
            path.write_text(INTERVALS_XML)
            s = lp.summarize_intervals(path, worker=42, fps=100.0)
        self.assertEqual((s['rows'], s['nested_rows']), (5, 1))
        self.assertEqual(s['owners'], {'worker': 2, 'unattributed': 1})
        self.assertEqual(s['other_processes_ms'], {'WindowServer (417)': 5.0})
        # Window spans all depth-0 rows (0..10 ms); worker+unattributed busy: 0-3 ms and 8-10 ms.
        self.assertEqual((s['window_ms'], s['busy_union_ms'], s['busy_percent']), (10.0, 5.0, 50.0))
        self.assertEqual(s['frames'], 1.0)
        self.assertEqual(s['channels']['Vertex']['accumulated_ms'], 2.0)
        self.assertEqual(s['channels']['Fragment']['buckets'], {'<5ms': [1, 2.0]})
        self.assertEqual(s['channels']['Compute']['ms_per_frame'], 2.0)
        self.assertEqual((s['longest'][0]['at_ms'], s['longest'][0]['channel']), (8.0, 'Compute'))
        vertex = next(item for item in s['longest'] if item['channel'] == 'Vertex')
        self.assertEqual((vertex['owner'], vertex['cmdbuffer'], vertex['encoder']), ('worker', '0xa', '0xb'))
        self.assertIn('CPU', s['hint'])
        self.assertIn('busy union', lp.format_intervals(s))


class GpuTraceCommand(unittest.TestCase):
    """The record/export/summary/cleanup flow, with xctrace replaced by fakes."""

    def test_flow_summarizes_and_removes_spill(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            session_dir, temp, out = root / 'session', root / 'tmp', root / 'out'
            session_dir.mkdir()
            temp.mkdir()
            (session_dir / 'output.log').write_text('')

            class FakeSession:
                def __init__(self, args):
                    self.game_worker, self.session, self.app = 42, session_dir, 1
                    self.display = [display(0, 0)]

                def identity(self, front=None):
                    return dict(frontmost_fraction=front)

            def fake_run(command, **kwargs):
                trace = Path(command[command.index('--output') + 1])
                (trace / 'data').mkdir(parents=True)
                (temp / 'instruments123.ktrace').write_bytes(b'spill')
                with (session_dir / 'output.log').open('a') as log:
                    log.write('[stderr] LIMEN_DISPLAY_REPORT:' + json.dumps(display(1000, 100)) + '\n')
                return subprocess.CompletedProcess(command, 0)

            def fake_export(trace, xml):
                xml.write_text(INTERVALS_XML)
                return 0

            args = argparse.Namespace(
                from_xml=None, worker=None, fps=None, top=5, min_free_gib=1, out=str(out), name=None,
                label='t', keep_xml=False, delete_trace=False, seconds=3.0)
            with patch.object(lp, 'Session', FakeSession), patch.object(lp, 'frontmost', return_value=(1, 'Limen')), \
                    patch.object(lp, 'free_gib', return_value=500.0), patch.object(lp, 'temp_dirs', return_value={temp}), \
                    patch.object(lp, 'run', return_value=''), patch.object(lp.subprocess, 'run', fake_run), \
                    patch.object(lp, 'export_intervals', fake_export), redirect_stdout(io.StringIO()):
                self.assertEqual(lp.cmd_gpu_trace(args), 0)
            result = json.loads((out / 'gpu-trace.json').read_text())
            self.assertEqual(result['fps_during_record']['fps'], 100.0)
            self.assertEqual(result['summary']['busy_percent'], 50.0)
            self.assertEqual(result['summary']['frames'], 1.0)
            self.assertEqual(len(result['spill_cleanup']['removed']), 1)
            self.assertFalse((temp / 'instruments123.ktrace').exists())
            self.assertFalse((out / 'metal-gpu-intervals.xml').exists())
            self.assertTrue((out / 'gpu.trace').exists() and (out / 'gpu-trace-summary.txt').exists())


def sample(**identity):
    base = dict(nice_all_zero=True, nice={}, frontmost_fraction=1.0, guest_app='steam_app_1',
                refresh_millihz=120002, display_size='1280x720', host={'model': 'Mac17,7'},
                power={'source': 'AC Power'}, game_worker_driver=['/a/libvulkan_kosmickrisp.dylib'],
                stack={'Selected stack': 'dxvk-kosmickrisp'}, runtime='r', app_bundle='/A.app',
                game_worker_env={})
    base.update(identity)
    window = dict(cpu=dict(vmm=200.0, game_worker=70.0, compilers=0.0), gpu_contention=[],
                  encoders=dict(per_second={'draws': 60000.0, 'cmd_buffers': 700.0}, heap_peak_kb=10))
    return dict(kind='sample', identity=base, windows=[window, window], settle=None,
                aggregate=dict(fps_median=40.0, fps_min=39.0, fps_max=41.0, gpu_util_mean=90.0,
                               compile_active_windows=0))


class CompareRules(unittest.TestCase):
    def test_like_setups_compare(self):
        self.assertEqual(lp.compare_rules(sample(), sample()), ([], []))

    def test_refusals(self):
        cases = {
            'nice': sample(nice_all_zero=False),
            'frontmost differs': sample(frontmost_fraction=0.0),
            'guest_app differs': sample(guest_app='steam_app_2'),
            'refresh_millihz differs': sample(refresh_millihz=60000),
            'driver differs': sample(game_worker_driver=['/b/libvulkan_kosmickrisp.dylib']),
            'worker_env differs': sample(game_worker_env={'LIMEN_KK_TESS_BATCH': '1'}),
            'frontmost only part': sample(frontmost_fraction=0.5),
        }
        for text, other in cases.items():
            refusals, _ = lp.compare_rules(sample(), other)
            self.assertTrue(any(text in r for r in refusals), (text, refusals))

    def test_worker_env_difference_names_keys(self):
        refusals, _ = lp.compare_rules(sample(game_worker_env={'A': '1', 'B': '2'}),
                                       sample(game_worker_env={'A': '1', 'B': '3'}))
        self.assertEqual(refusals, ["worker_env differs: B: '2' -> '3' (pass --allow worker_env if this is "
                                    "the variable under test)"])
        self.assertEqual(lp.compare_rules(sample(game_worker_env=None), sample(game_worker_env={'A': '1'})), ([], []))

    def test_volatile_env_is_ignored(self):
        self.assertTrue(lp.VOLATILE_ENV.search('LIMEN_HOST_WINDOW_CONTROL_SOCKET'))
        self.assertTrue(lp.VOLATILE_ENV.search('LIMEN_VMM_OWNER_PID'))
        self.assertFalse(lp.VOLATILE_ENV.search('LIMEN_KK_DRAW_SKIP'))

    def test_allowed_variable_under_test_is_a_warning(self):
        other = sample(game_worker_driver=['/b/libvulkan_kosmickrisp.dylib'])
        refusals, warnings = lp.compare_rules(sample(), other, allow={'driver'})
        self.assertEqual(refusals, [])
        self.assertTrue(any('driver differs' in w for w in warnings))

    def test_app_copies_compare_by_content(self):
        def copy(root, driver_hash, app_hash='app1'):
            return sample(app_bundle=f'/{root}.app', app_binary_sha256=app_hash,
                          game_worker_driver=[f'/{root}.app/Contents/Frameworks/libvulkan_kosmickrisp.dylib'],
                          game_worker_driver_sha256={'libvulkan_kosmickrisp.dylib': driver_hash},
                          game_worker_env={'VK_DRIVER_FILES': f'/{root}.app/Contents/Resources/icd.json'})
        self.assertEqual(lp.compare_rules(copy('build14', 'k1'), copy('build15', 'k1')), ([], []))
        refusals, _ = lp.compare_rules(copy('build14', 'k1'), copy('build15', 'k2'))
        self.assertEqual(len(refusals), 1)
        self.assertIn('driver differs', refusals[0])
        refusals, _ = lp.compare_rules(copy('build14', 'k1'), copy('build15', 'k1', 'app2'))
        self.assertTrue(any('app_bundle differs' in r for r in refusals))

    def test_warnings(self):
        other = sample()
        other['aggregate']['compile_active_windows'] = 1
        other['windows'] = other['windows'][:1]
        _, warnings = lp.compare_rules(sample(), other)
        self.assertTrue(any('compilation' in w for w in warnings))
        self.assertTrue(any('one window' in w for w in warnings))

    def test_metric_rows_and_report(self):
        rows = lp.metric_rows(sample())
        self.assertEqual((rows['fps (median)'], rows['draws/s'], rows['VMM CPU %']), (40.0, 60000.0, 200.0))
        text = lp.render_report([(Path('/r/a.json'), dict(sample(), label='A'))], Path('/r'))
        self.assertIn('| `a.json` | A | 2 | 40.0 (39.0-41.0)', text)


GUEST_OUTPUT = r'''@@meta
100
8
5.86 5.58 3.67 3/541 24346
MemTotal:       16351232 kB
MemAvailable:   11267072 kB
@@up0
1000.00 7000.00
@@stat0
5765 (game.exe) R 1 2 3 4 5 6 7 8 9 10 1000 500 0 0
5652 (wineserver) S 1 2 3 4 5 6 7 8 9 10 100 100 0 0
77 (odd) name) S 1 2 3 4 5 6 7 8 9 10 0 0 0 0
@@up1
1002.00 7010.00
@@stat1
5765 (game.exe) R 1 2 3 4 5 6 7 8 9 10 1300 600 0 0
5652 (wineserver) S 1 2 3 4 5 6 7 8 9 10 104 104 0 0
77 (odd) name) S 1 2 3 4 5 6 7 8 9 10 10 0 0 0
@@cmd
5765 S:\steamapps\common\Example Game\game.exe
5652 /opt/limen/proton/files/bin-arm64/wineserver
@@env
@pid 5765
SteamAppId=480
VKD3D_DEBUG=trace
PROTON_LOG=1
WINEDEBUG=+loaddll,-fex
@pid 5652
SteamAppId=480
@@vdf
				"apps"
					"570"
						"LaunchOptions"		"-vulkan"
					"480"
						"LaunchOptions"		"PROTON_LOG=1 VKD3D_DEBUG=trace %command%"
					"10"
						"LaunchOptions"		""
@@end
'''


class GuestParsing(unittest.TestCase):
    def test_parse(self):
        parsed = lp.parse_guest_output(GUEST_OUTPUT)
        self.assertTrue(parsed['complete'])
        self.assertEqual(parsed['cpu'], {5765: 200.0, 5652: 4.0, 77: 5.0})
        self.assertEqual(parsed['names'][77], 'odd) name')
        self.assertEqual(parsed['memory_mib']['MemAvailable'], 11003)
        self.assertEqual(lp.select_game_process(parsed, '480'), 5765)
        self.assertEqual(lp.exe_name(parsed['commands'][5765]), 'game.exe')
        self.assertEqual(parsed['launch_options'], {'570': '-vulkan', '480': 'PROTON_LOG=1 VKD3D_DEBUG=trace %command%'})
        self.assertEqual(lp.debug_findings(parsed['envs'][5765]), ['PROTON_LOG=1', 'VKD3D_DEBUG=trace'])

    def test_limen_defaults_are_not_debug(self):
        env = dict(WINEDEBUG='+loaddll,-fex', PROTON_LOG='-fex', VKD3D_DEBUG='warn', VKD3D_SHADER_DEBUG='fixme',
                   DXVK_LOG_LEVEL='info', DXVK_NVAPI_LOG_LEVEL='info', FEX_SILENTLOG='1',
                   VK_INSTANCE_LAYERS='VK_LAYER_fossilize:VK_LAYER_LIMEN_msc_device_capture')
        self.assertEqual(lp.debug_findings(env), [])
        env.update(VK_INSTANCE_LAYERS='VK_LAYER_KHRONOS_validation', DXVK_HUD='fps', WINEDEBUG='warn+seh,err+all')
        self.assertEqual(sorted(lp.debug_findings(env)),
                         ['DXVK_HUD=fps', 'VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation', 'WINEDEBUG=warn+seh,err+all'])
        self.assertEqual(lp.launch_option_findings('-vulkan -dx11'), [])


if __name__ == '__main__':
    unittest.main()
