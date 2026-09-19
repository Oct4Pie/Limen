#!/usr/bin/env python3
"""Run a validation command in its own process group, retaining its real status and log."""

import argparse
from contextlib import nullcontext
import math
import os
from pathlib import Path
import signal
import subprocess
import sys


def signal_group(process, sig):
    try:
        os.killpg(process.pid, sig)
    except ProcessLookupError:
        pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--timeout", type=float, required=True)
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--pid-file", type=Path)
    parser.add_argument("--stderr-log", type=Path)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not math.isfinite(args.timeout) or args.timeout <= 0 or not command:
        parser.error("a positive finite timeout and command are required")
    args.log.parent.mkdir(parents=True, exist_ok=True)
    if args.stderr_log:
        args.stderr_log.parent.mkdir(parents=True, exist_ok=True)
    stderr_context = (
        args.stderr_log.open("wb")
        if args.stderr_log
        else nullcontext(subprocess.STDOUT)
    )
    with args.log.open("wb") as log, stderr_context as stderr:
        process = subprocess.Popen(
            command, stdout=log, stderr=stderr, start_new_session=True
        )
        print(f"validation pid={process.pid} log={args.log}", flush=True)

        def interrupted(signum, _frame):
            raise InterruptedError(signum)

        old_handlers = {
            sig: signal.signal(sig, interrupted)
            for sig in (signal.SIGTERM, signal.SIGHUP)
        }
        try:
            if args.pid_file:
                args.pid_file.write_text(f"{process.pid}\n")
            status = process.wait(timeout=args.timeout)
        except subprocess.TimeoutExpired:
            print(
                f"validation timed out after {args.timeout:g}s",
                file=sys.stderr,
                flush=True,
            )
            signal_group(process, signal.SIGTERM)
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                signal_group(process, signal.SIGKILL)
                process.wait()
            status = 124
        except (KeyboardInterrupt, InterruptedError) as error:
            signal_group(process, signal.SIGTERM)
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                signal_group(process, signal.SIGKILL)
                process.wait()
            status = (
                130
                if isinstance(error, KeyboardInterrupt)
                else 128 + int(error.args[0])
            )
        finally:
            # This process group belongs exclusively to this validation run.
            signal_group(process, signal.SIGKILL)
            process.wait()
            for sig, handler in old_handlers.items():
                signal.signal(sig, handler)
    print(f"validation exit={status}", flush=True)
    return 128 - status if status < 0 else status


if __name__ == "__main__":
    sys.exit(main())
