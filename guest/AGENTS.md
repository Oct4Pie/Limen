# guest

Files that run inside the ARM64 Linux guest. `runtime/` holds the desktop
session (labwc, Xwayland, dock and tray), the Steam and Proton launchers,
graphics route selection, shader preparation, gamepads, audio and the
helpers behind the app's controls. `scripts/build-runtime-guest` installs
them into the runtime image, mostly as `/usr/local/bin/limen-*`. The other
directories are probes and smoke programs that exercise one component;
they are not part of the product.

- Scripts are POSIX `sh` or the guest's `/usr/bin/python3` (add `-I` when a
  script reads untrusted paths or environment). Use only the standard library
  and the packages the runtime image installs.
- Existing disks receive a guest file only if its path is under one of the
  `ROOTS` in `crates/limen-app/src/runtime_migration.rs`. A fresh disk hides a
  missing root, so check a fix on a refreshed existing disk as well.
- Graphics routes come from the shared route files written at launch, which
  override the kernel command line. Keep each process on one coherent family
  of graphics DLLs, and log the route that actually loaded.
- Games, Wine and Steam write to the guest; treat everything they produce
  (window titles, paths, logs) as untrusted input.
- Restart desktop helpers such as the dock or bars with labwc's full session
  environment, or Xwayland apps lose their display.

Live diagnosis in a running guest:

- `/tmp` is a small tmpfs that Wine and Steam also use. Write diagnostics to a
  directory in the home folder instead.
- `pkill -f` or `pgrep -f` sent over `ssh` matches the remote shell's own
  command line and can kill it. Match the exact command name with
  `ps -eo pid,comm`.
- The Steam game route loads its own copy of the Venus Vulkan driver under
  `/opt/limen/steam-compat/`. Replace both copies when swapping it.
- DXVK reads `dxvk.conf` from the process's working directory; check
  `/proc/<pid>/cwd`.
- In an offline image, remove files with `debugfs rm`, not `unlink`, which
  leaves an orphaned inode.

Checks: the `tools/tests` modules that cover the file you changed (search
them for its name), run with `python3 -m unittest`. Changes to the session,
launchers or routes also need a booted guest and a running game.
