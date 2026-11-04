#!/usr/bin/env python3
"""Native ABI/filter control, run in the pinned AArch64 SDK or guest.

Use LD_DEBUG=libs,versions as well: this probe reports /proc/self/maps, but
the loader trace independently establishes which dependency was selected.
"""
import ctypes
import json
from pathlib import Path


def probe():
    codec = ctypes.CDLL("libavcodec.so.58")
    util = ctypes.CDLL("libavutil.so.56")
    container = ctypes.CDLL("libavformat.so.58")
    codec.avcodec_version.restype = ctypes.c_uint
    util.avutil_version.restype = ctypes.c_uint
    assert codec.avcodec_version() >> 16 == 58
    assert util.avutil_version() >> 16 == 56
    codec.avcodec_configuration.restype = ctypes.c_char_p
    config = codec.avcodec_configuration().decode()
    assert "--enable-gpl" not in config and "--enable-nonfree" not in config
    result = {"configuration": config, "filters": {}, "decoders": {}, "parsers": {}, "demuxers": {}}
    container.av_find_input_format.restype = ctypes.c_void_p
    for name in ("mp4", "avi", "wav", "asf", "mpeg", "mp3", "matroska"):
        found = bool(container.av_find_input_format(name.encode()))
        result["demuxers"][name] = found
        assert found, name
    for name in ("h264_mp4toannexb", "hevc_mp4toannexb", "null"):
        codec.av_bsf_get_by_name.restype = ctypes.c_void_p
        found = bool(codec.av_bsf_get_by_name(name.encode()))
        result["filters"][name] = found
        assert found, name
    for name, identifier in (("h264", 27), ("hevc", 173), ("wmv3", None), ("mp3", 0x15001), ("aac", 0x15002)):
        codec.avcodec_find_decoder_by_name.restype = ctypes.c_void_p
        found = bool(codec.avcodec_find_decoder_by_name(name.encode()))
        result["decoders"][name] = found
        assert found, name
        if identifier is None:
            continue
        codec.av_parser_init.restype = ctypes.c_void_p
        codec.av_parser_close.argtypes = [ctypes.c_void_p]
        parser = codec.av_parser_init(identifier)
        result["parsers"][name] = bool(parser)
        assert parser, name
        codec.av_parser_close(parser)
    result["maps"] = [line for line in Path("/proc/self/maps").read_text().splitlines()
                      if any(lib in line for lib in ("libavcodec", "libavutil", "libavformat", "libswresample"))]
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    probe()
