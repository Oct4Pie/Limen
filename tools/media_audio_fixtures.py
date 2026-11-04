"""Wrap original FFmpeg audio in RIFF xWMA and documented XACT wave banks.

The bank layout follows Wine's pinned xact3wb.h and FAudio's seek-table reader;
no Microsoft XACT authoring tool, downloaded sound bank or CDM is required.
"""
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import tempfile

FFPROBE_SHA256 = 'bfe676bfc3a889bebe63af07c71a926a6167f568c7a932a79c2f1fe51ae6d5a1'


def chunks(data):
    if data[:4] != b'RIFF' or data[8:12] not in (b'WAVE', b'XWMA'):
        raise ValueError('expected an original RIFF audio fixture')
    result = {}
    at = 12
    while at + 8 <= len(data):
        size = struct.unpack_from('<I', data, at + 4)[0]
        if at + 8 + size > len(data):
            raise ValueError('truncated RIFF chunk')
        result[data[at:at + 4]] = data[at + 8:at + 8 + size]
        at += 8 + size + size % 2
    return result


def wavebank(audio, mini, samples, dpds=None):
    seek = struct.pack('<II', 0, len(dpds)) + struct.pack('<' + 'I' * len(dpds), *dpds) if dpds else b''
    data_offset = (52 + 96 + 24 + len(seek) + 15) & ~15
    segments = (52, 96, 148, 24, 172 if seek else 0, len(seek), 0, 0, data_offset, len(audio))
    header = struct.pack('<13I', 0x444e4257, 46, 44, *segments)
    bank = struct.pack('<II64s6I', 0x80000 if seek else 0, 1, b'Limen media check', 24, 0, 16, 0, 0, 0)
    entry = struct.pack('<6I', samples << 4, mini, 0, len(audio), 0, 0)
    assert len(header) == 52 and len(bank) == 96 and len(entry) == 24
    return (header + bank + entry + seek).ljust(data_offset, b'\0') + audio


def generate(output, ffmpeg, manifest):
    ffprobe = ffmpeg.with_name('ffprobe')
    if hashlib.sha256(ffprobe.read_bytes()).hexdigest() != FFPROBE_SHA256:
        raise ValueError('audio packet metadata tool differs from pinned FFprobe')
    command = ['-hide_banner', '-loglevel', 'error', '-y', '-fflags', '+bitexact', '-f', 'lavfi',
               '-i', 'sine=frequency=1000:sample_rate=44100:duration=2', '-c:a', 'adpcm_ms',
               '-block_size', '256', '-threads:a', '1', '-flags:a', '+bitexact', '-fflags', '+bitexact']
    subprocess.run([str(ffmpeg), *command, str(output / 'adpcm-xact.wav')], check=True)
    wma_command = ['-hide_banner', '-loglevel', 'error', '-y', '-fflags', '+bitexact', '-f', 'lavfi',
                   '-i', 'sine=frequency=1000:sample_rate=32000:duration=2', '-c:a', 'wmav2',
                   '-b:a', '160k', '-threads:a', '1', '-flags:a', '+bitexact', '-fflags', '+bitexact']
    with tempfile.TemporaryDirectory(prefix='original-wma-', dir=output) as directory:
        source = Path(directory) / 'source.asf'
        subprocess.run([str(ffmpeg), *wma_command, str(source)], check=True)
        metadata = json.loads(subprocess.check_output([str(ffprobe), '-v', 'error', '-select_streams', 'a',
            '-show_streams', '-show_packets', '-show_data', '-of', 'json', str(source)]))
    def unhex(value):
        return bytes.fromhex(''.join(line.split(':', 1)[1].split('  ', 1)[0]
                                    for line in value.splitlines() if ':' in line))
    stream = metadata['streams'][0]
    packets = [unhex(packet['data']) for packet in metadata['packets']]
    assert all(len(packet) == 1280 for packet in packets)
    assert stream['codec_name'] == 'wmav2' and int(stream['sample_rate']) == 32000 and stream['channels'] == 1
    extra = unhex(stream['extradata'])
    audio = b''.join(packets)
    dpds = [(i + 1) * 2048 * 2 for i in range(len(packets))]
    fmt = struct.pack('<HHIIHHH', 0x161, 1, 32000, 20000, 1280, 16, len(extra)) + extra
    def chunk(tag, data):
        return tag + struct.pack('<I', len(data)) + data + b'\0' * (len(data) % 2)
    payload = b'XWMA' + chunk(b'fmt ', fmt) + chunk(b'dpds', struct.pack('<' + 'I' * len(dpds), *dpds)) + chunk(b'data', audio)
    (output / 'xwma.wav').write_bytes(b'RIFF' + struct.pack('<I', len(payload)) + payload)
    for source, target in (('pcm.wav', 'pcm.xwb'), ('adpcm-xact.wav', 'adpcm.xwb')):
        riff = chunks((output / source).read_bytes())
        tag, channels, rate, unused, align, bits = struct.unpack_from('<HHIIHH', riff[b'fmt '])
        if tag == 1:
            mini = (channels << 2) | (rate << 5) | (align << 23) | (1 << 31)
            samples = len(riff[b'data']) // align
        else:
            assert tag == 2 and align == 256 and channels == 1
            mini = 2 | (channels << 2) | (rate << 5) | ((align // channels - 22) << 23)
            samples = struct.unpack_from('<I', riff[b'fact'])[0]
        (output / target).write_bytes(wavebank(riff[b'data'], mini, samples))
    # FAudio's documented WMA mini-format tables: 20000 bytes/s and 1280-byte blocks.
    mini = 3 | (1 << 2) | (32000 << 5) | (((5 << 5) | 2) << 23)
    (output / 'wma.xwb').write_bytes(wavebank(audio, mini, dpds[-1] // 2, dpds))
    manifest['audio_apis'] = [dict(api=api, file=name, sha256=hashlib.sha256((output / name).read_bytes()).hexdigest())
        for api, names in [('xaudio', ['pcm.wav', 'adpcm-ms.wav', 'adpcm-xact.wav', 'xwma.wav']),
                           ('xact', ['pcm.xwb', 'adpcm.xwb', 'wma.xwb'])] for name in names]
    manifest['audio_generation'] = dict(ffprobe_sha256=FFPROBE_SHA256, adpcm_command=command,
        wma_command=wma_command, xwma_packet_count=len(packets), samples_per_wma_packet=2048,
        wavebank_format_source='Wine dc26e61847081a1b5cb0733dc30feba6ee575482 include/xact3wb.h; FAudio FACT_internal.c')
