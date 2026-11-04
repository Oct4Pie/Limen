#!/usr/bin/env python3
"""Decode original files with each explicitly selected Steam FFmpeg ABI.

This is an ABI control, not proof of a native game's loader selection. The
unversioned Steam 61 filenames need an explicit preload to distinguish them
from Debian 61; it is recorded as a diagnostic selection, not a launcher fix.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--fixtures', type=Path, required=True)
    parser.add_argument('--probes', type=Path, required=True)
    parser.add_argument('--libraries', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--major', type=int, choices=(53, 58, 61, 62), required=True)
    parser.add_argument('--steam-baseline', action='store_true',
                        help='gate known Valve coverage; never claim complete coverage')
    parser.add_argument('--emulator', type=Path,
                        help='run the cross-built Linux x86-64 reader through guest FEX')
    parser.add_argument('--inventory-stub', action='store_true',
                        help='verify Scout 53 has no registered codecs; never claims decoded-format support')
    args = parser.parse_args()
    if args.inventory_stub and args.major != 53:
        parser.error('--inventory-stub is only valid for Scout ABI 53')
    args.output.mkdir(parents=True, exist_ok=False)
    rows = []
    for case in json.loads((args.fixtures / 'manifest.json').read_text())['cases']:
        out = args.output / case['file']
        env = dict(os.environ, LD_LIBRARY_PATH=str(args.libraries / 'video') + ':' + str(args.libraries),
                   LD_DEBUG='libs,versions', LD_DEBUG_OUTPUT=str(out) + '-loader')
        env.pop('LD_PRELOAD', None)
        if args.major == 61 and not (args.libraries / 'libavcodec.so.61').exists():
            env['LD_PRELOAD'] = ':'.join(str(args.libraries / ('lib' + name + '.so'))
                                       for name in ('avutil', 'avcodec', 'avformat'))
        command = [str(args.probes / ('native-reader-' + str(args.major)))]
        if args.emulator:
            env.update(FEX_ROOTFS='/opt/limen/x86-rootfs', FEX_DISKCACHE='0')
            reader = 'native-reader-scout-x86_64' if args.major == 53 else 'native-reader-linux-x86_64'
            command = [str(args.emulator), str(args.probes / reader)]
        proc = subprocess.run([*command, str(args.fixtures / case['file'])], env=env, capture_output=True,
                              text=True, timeout=20)
        out.with_suffix(out.suffix + '.stderr').write_text(proc.stderr)
        try:
            result = json.loads(proc.stdout)
        except ValueError:
            result = dict(passed=False, stdout=proc.stdout)
        result['passed'] = bool(result.get('passed') and result.get('avcodec_major') == args.major
                                and (args.steam_baseline or
                                     (result.get('annex_b_h264') and result.get('annex_b_hevc'))))
        # These are existing gaps, not accepted support claims. Requiring every
        # passing file stops an update losing another format silently; failures
        # stay visible in results.json and coverage_complete below.
        baseline = {'hevc.mp4', 'vp8.webm', 'aac.m4a', 'mp3.mp3', 'vorbis.ogg', 'flac.flac', 'pcm.wav'}
        result['regression_passed'] = result['passed'] or (args.steam_baseline and case['file'] not in baseline)
        if args.inventory_stub:
            result['regression_passed'] = bool(result.get('stub') and result.get('avcodec_major') == 53
                and result.get('decoder_count') == 0 and result.get('demuxer_count') == 0)
        rows.append(dict(file=case['file'], exit=proc.returncode, **result))
        (args.output / 'results.json').write_text(json.dumps(rows, indent=2) + '\n')
    print(json.dumps(dict(major=args.major, passed=sum(r['passed'] for r in rows), total=len(rows),
                          coverage_complete=all(r['passed'] for r in rows), steam_baseline=args.steam_baseline,
                          inventory_only=args.inventory_stub)))
    return int(any(not r['regression_passed'] for r in rows))


if __name__ == '__main__':
    raise SystemExit(main())
