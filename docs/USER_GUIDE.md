# Limen user guide

Interrupted downloads resume when you reopen Limen. Native Teeworlds and TF2
menus, Update and Remove followed by a Windows menu pass. Windows remains the
default. TF2's native menu doesn't prove VAC support.

Windows games listed in the reviewed online-play catalogue (currently TF2)
receive `-insecure` at launch so practice can start after a refused
secure-server attempt. Your Launch Options stay intact. Linux launches don't
receive the added argument.


A game crash opens a sheet in Limen with **Play Again**, **Show Details** and
**OK**. Details shows its log and a **Copy** button. A normal quit doesn't
open it. TF2's Library detail explains its online-play limitation while
keeping Play available for offline use. Full diagnostics no longer prevent
launch.

Limen supplies a Java startup workaround for Drag Racing 3D: Streets 2 only.
It keeps JIT compilation enabled and respects your explicit Java launch
options. There is no new setting.

After a game exits, Limen automatically closes known publisher helpers
belonging to that launch. It waits ten seconds before asking them to close
and another ten before ending survivors. Steam stays open; there is no new
button or setting.

Quit asks the desktop and Steam to close, then force-stops the VM if it still
hasn't exited after 45 seconds. A forced stop leaves the disk requiring
recovery before its next start. The Power/Stop action still lets you choose
Force Stop after a long wait.

This guide is for people testing the Limen pre-release: installing it,
playing games, and understanding its settings. Limen is experimental; please
read [Troubleshooting](TROUBLESHOOTING.md) for known problems and how to
report new ones.

- [Install and first launch](#install-and-first-launch)
- [The Linux desktop](#the-linux-desktop)
- [Playing games with Steam](#playing-games-with-steam)
- [Settings for one app](#settings-for-one-app)
- [Running a Windows program without Steam](#running-a-windows-program-without-steam)
- [Shared folders and clipboard](#shared-folders-and-clipboard)
- [Display, full screen and Retina](#display-full-screen-and-retina)
- [Keyboard and mouse](#keyboard-and-mouse)
- [Shutting down safely](#shutting-down-safely)
- [Updating Limen](#updating-limen)
- [Disk space](#disk-space)
- [Where Limen keeps its data](#where-limen-keeps-its-data)
- [Uninstalling](#uninstalling)
- [Graphics routes explained](#graphics-routes-explained)
- [Settings explained](#settings-explained)

## What you need

- A Mac with Apple silicon (M-series). Intel Macs are not supported, and Limen
  does not use Rosetta.
- macOS 26 or newer.
- Free disk space. Limen's Linux disk starts at 32 GB, which fits Steam and a
  small game; raise its size in Settings before installing bigger games. On
  the Mac it only uses the space actually written. Updates need extra working
  space, so keep plenty free.
- Enough memory for both macOS and Linux. Limen keeps at least 4 GiB (or a
  quarter of your RAM) for macOS.

Testing so far has been on a recent high-end Mac. Smaller Macs should work
but are less tested; reports from them are especially welcome.

## Install and first launch

1. Open the disk image and drag **Limen** to **Applications**.
2. Open it. Pre-release builds are not notarized by Apple yet; if macOS
   refuses to open the app, Control-click it in Finder and choose **Open**,
   or allow it in System Settings → Privacy & Security.
3. The welcome screen then says Limen will set up everything it needs to run
   your Windows games, once. Start it.

The first launch downloads what Limen needs to run your games, then checks
and installs it. Download progress shows how much has arrived and the total
size. Some private builds include the download already.

Limen downloads several small pieces at once and checks each one before
installing it.

Updates can reuse an earlier download to save data. Keep Limen open
while it prepares the update.

You can cancel and resume later. Limen keeps your download progress, so a lost
connection doesn't mean starting over. If setup stops, choose **Resume** or
**Try Again**. **Details…** has more information if you need help.

When setup finishes, the window says "Limen is ready". Choose **Start** to
open the Linux desktop in the Limen window.

On first launch Limen also chooses how much of your Mac the Linux machine
gets. It sets the number of CPU cores from your Mac's cores (leaving 2 for
macOS, at most 8) and the memory to about half of your RAM, between 8 and 16
GiB (but never more than the limit that keeps memory for macOS). You can
change both in [Settings](#general). Once saved, Limen never changes your
settings by itself, even after an update.

## The Linux desktop

The desktop is a Debian arm64 Linux system running the labwc window manager.
Windows from older X11 programs (including Wine and most games) work through
Xwayland.

- **Top bar**: an **Apps** menu on the left, a list of open windows, a clock,
  and a controls item for sound, brightness, network and power.
- **Dock** (bottom): pinned **Steam**, **Browser**, **Files** and
  **Terminal**. Click to open or switch to an app. Right-click for **Open** /
  **New Window**, **Hide** and **Close** per window, and, with several
  windows, **All Windows** and **Quit**. A small line under an icon shows the
  app is running.
- **Desktop**: shows the contents of `~/Desktop`, which starts empty. Files
  and shortcuts you put there appear as icons. The next guest-runtime
  update repairs missing Steam game pictures using cached library art, or
  the Steam picture when no art is available. It doesn't download pictures.
- **Files**: the pcmanfm-qt file manager. Your Mac shares appear under
  `~/Mac/Shared`.
- **Terminal**: Limen Terminal (xterm). There is no administrator (`sudo`)
  access in the guest.
- **Browser**: Chromium. It works for ordinary browsing and downloads but is
  noticeably slower than a browser on macOS.

The Limen window's toolbar on the Mac side has **Home** (show the desktop),
**Windows** (switch to another window), **Close Window** (close the front
window; if it doesn't close, Limen offers **Force Quit**), **Mouse Capture**,
**Controls** (opens **Sound & Brightness**, which changes Limen's volume and
brightness, not your Mac's), **Full Screen** and **Power**.

The desktop-ready status also recognizes the guest's readiness message when
the serial console prefixes a colour reset. You don't need to restart a
working session to clear the connection error.

## Playing games with Steam

1. Click **Steam** in the dock and sign in. Updated runtime builds download
   the native Steam client directly from Valve on its first launch (about
   1 GB), so a new environment needs an internet connection. If interrupted,
   launch Steam again to resume. Existing Steam installations and games stay
   in place across runtime updates. Steam's own window is drawn on the CPU,
   so it can feel a little slow; games use the selected graphics route.
2. Install a Windows game as usual.
3. Press **Play**.

Closing Steam's window can leave it running in the background. Save and close
your game and let cloud sync finish. Then right-click Steam in the dock and
choose **Quit Steam**, or use **Quit Steam** in the desktop menu. If Steam gets
stuck, Limen stops its remaining processes after a short wait.

For a prepared recording session, open **Record With Steam**. If Steam is
already open, **Restart Steam** closes it normally before turning on recording.
**Cancel** leaves your session alone. If Steam is still closing, finish any
confirmation or cloud sync and try again. See
[recording help](TROUBLESHOOTING.md#record-with-steam-does-not-start).

Steam's own **Exit** menu still needs a fix. Use **Quit Steam** if Exit leaves
it open.

Windows programs opened outside Steam use the icon built into their program
file. Programs without an icon use the default icon. Two standalone programs
open at once may share one dock group and icon.

The next guest runtime defaults Steam games to their Windows build through
**Limen Proton 11**, including games with Linux versions. Steam may download
the Windows files when switching an existing Linux installation. Your explicit
per-game Compatibility choice survives a Steam restart. Native Linux game
support has passed initial clone menu checks but isn't publicly delivered.
Limen Proton is an ARM64 build of Proton.
Windows game code is x86 or
x64; FEX translates it inside Linux. Steam also lists Valve's own x86-64
Proton versions; those don't work in Limen. If you change a game's tool, use
Limen Proton 11 or an entry marked `(ARM64)` (Steam → game → **Properties** →
**Compatibility**).

What to expect:

- **History shows graphics preparation.** It records preparation observed
  during that launch, including work reused from the cache. Missing
  observations stay unavailable. New shaders still need preparation, so
  first-launch pauses remain.

- **First launches are slow.** Shaders are compiled the first time; a game
  can take minutes to reach its menu and stutter in new areas. Later launches
  can reuse compatible entries that remain cached. Current retention and
  persistence limits can cause recompilation; a second launch is not guaranteed
  to be warm.
- **Let Steam finish "Processing Vulkan shaders" when practical.** This
  compiles available pipelines before play instead of stopping rendering in
  new areas. Large downloaded caches can still take hours; **Skip** trades
  that wait for possible gameplay stutter. Updated runtime builds retain
  Steam's downloaded databases and replay on all guest CPUs
  ([details](TROUBLESHOOTING.md#steams-processing-vulkan-shaders-is-extremely-slow-or-stuck-at-0)).
- **Launch options work.** Steam's **Launch Options** box is the per-game way
  to set compatibility variables, for example `VKD3D_FEATURE_LEVEL=12_1
  %command%` (see [Troubleshooting](TROUBLESHOOTING.md#gpu-not-supported-or-direct3d-12-feature-level-12_1-required)).
  Variables that would switch a game's translator or driver are removed and
  logged; choose routes in Settings instead.
- **Wait for shader precompilation before launch (updated runtime).** Set
  `LIMEN_SHADER_PRECOMPILE=available %command%` in a game's Launch Options.
  Limen waits for its available recorded and Steam-downloaded pipelines before
  starting the game, using that game's selected Vulkan route and persistent
  cache. `recorded` instead of `available` uses only your own recordings;
  completed recordings imported into Limen's title cache remain selectable
  without a Steam shader job. New exact-device recordings replay with their
  captured enabled features. Recording is a separate opt-in described below;
  ordinary game launches do not enable it. Removing the precompile option
  returns launch timing to Steam. Steam owns community downloads. If neither
  source has data, Limen reports that; unseen areas can still compile during
  play. A successful replay does not guarantee all game pipelines are warm.
  Replay process failures stop the launch.
- **Anti-cheat games** are not expected to work. Don't use Limen for protected
  online play.
- **Game controllers.** Connect an Xbox, DualSense or extended MFi controller to your Mac with Bluetooth or USB. Limen forwards up to four controllers to Steam and games while its game window is active. Disconnecting one leaves the others connected.

### Cold-scene effects

Each game's Settings include **Cold-scene effects**: effects may be briefly
missing. **Off** preserves every draw. **Skip until ready** lets the game continue while
a new effect is prepared. **Wait briefly then skip** waits up to **Wait limit**
(10 ms initially) before omitting that draw. **Protect one-off effects** waits
for effects whose render target hasn't appeared in two frames; it can retain
some stutter. Changes apply on the next game launch and appear in History.
The default is **Skip until ready**. Only games use it: the desktop, browser,
Files and Steam's own window always draw everything. For symptoms and what to
change, see [Fixing a game with its own settings](TROUBLESHOOTING.md#fixing-a-game-with-its-own-settings).

**Skip visibility-tested effects** is a separate option, Off by default
(Warframe has it on). It lets Cold-scene effects skip draws used to test whether an object
is visible. Objects may briefly disappear while their effects prepare. Restart
the game after changing it. It doesn't skip compute work.

### Experimental per-game shader recording

Warframe's Game Settings also offers **Background shader preparation**.
It applies after restarting the game. **On** prepares shader libraries early;
**Auto** also allows the game to optimize pipelines during play. Both are
experimental and increased stutters in testing. Keep this Off for the current
candidate.

The updated runtime can record the Vulkan devices of one named game application.
For a developer-controlled Warframe capture, the launch option is
`LIMEN_SHADER_CAPTURE_APPLICATION=Warframe.x64.exe %command%`. The value must
match the game's actual Vulkan application name. Limen applies capture only at
the game launch boundary; Steam, driver discovery and prefix setup stay outside
it. A diagnostic capture session and this option cannot be combined.

Keep that option for later launches. After the game and all its tagged children
exit, the desktop collects valid completed devices into the title's cache.
Before the next launch, Limen prepares their recorded pipelines.
The first launch has no recording to prepare. Set `LIMEN_SHADER_PRECOMPILE=off`
alongside the recording option to disable preparation explicitly. Children that
finish after the launcher returns delay collection until they exit. Fully framed
objects flushed before process exit can be collected even when Wine skipped
Vulkan device destruction. Torn files aren't repaired. Repeated imports don't
duplicate a recording, and recorded objects may cover only part of a session.

Pending captures use the guest's `$XDG_CACHE_HOME/limen/shader-captures/v1`
(`~/build/limen/shader-captures/v1` by default). At most two pending launches
are admitted across all titles. Each launch reserves at most eight devices, with
up to 512 MiB of pipeline data and 1 MiB of profile data per device. Automatic
recording selects executable images under the title's install directory and
excludes Wine services and known launcher helpers. Once the wrapper and its
children exit, Limen imports complete devices and frees the pending slot even if
other devices were interrupted. It keeps at most two interrupted device
directories, capped at 1 MiB each, for diagnosis. The imported title cache is
separate. Desktop startup drains stale queues and imports valid held archives
while keeping their originals. Invalid held files stay held.

Preparation uses the recording's device settings and waits for compilation
before the game starts. The updated KosmicKrisp completion barrier also works
when the captured device doesn't enable timeline semaphores. New scenes can
still introduce unrecorded pipelines. The same-scene second-session gameplay
check remains open.

### Diagnostics mode for one game

Game logging is minimal by default, because verbose logs can slow a game
noticeably. To capture logs for a problem, open the game's **Properties** →
**Compatibility**, choose **Limen Proton 11 (Diagnostics)** instead of the
normal **Limen Proton 11**, reproduce the problem, then switch back. Only that game is affected, and Limen keeps your choice when Steam
restarts. The diagnostics run uses the same graphics routes and shader caches
as a normal one; it adds verbose Wine, DXVK and VKD3D logs and crash
watching. If the entry is missing, quit and reopen Steam once after updating
Limen, since Steam reads its tool list at startup. The logs appear on your Mac in the game-logs folder (see [Where Limen
keeps its data](#where-limen-keeps-its-data)). [Reporting a
problem](TROUBLESHOOTING.md#reporting-a-problem) says what to send.

## Running a Windows program without Steam

Double-click a Windows `.exe` or `.msi` file in Files or on the desktop. It
opens with **Run with Limen**. Download installers with the browser
(they land in `~/Downloads`) or copy them in through a shared folder.

- Each folder of programs gets its own Wine prefix (its own simulated
  Windows), so an installer and the game it installs share one. A program
  inside a Steam game's folder uses that game's prefix.
- Limen detects which graphics APIs the program uses and applies the route
  you chose for each API in Settings.
- If the program fails, a terminal titled "<program> Quit Unexpectedly"
  stays open with the end of its logs and their full paths.

To capture logs for one program, right-click it and choose **Open With** →
**Run with Diagnostics**. A double-click still runs it normally.

## Library

Open **View → Library…** (⌘L). Every app is listed in the sidebar with its
icon and a short status: last played, size, **Running**, **Downloading** or
**Needs setup**. Type in **Search** to filter. The list updates by itself
when Steam installs or removes an app.

Select an app to see when you last played it, your total play time, its
size and the graphics it uses. **Play** (or Return, or a double-click) starts
it; if Limen isn't running yet, Play starts Limen first. Apps you added
yourself need Limen to be running. While an app starts or runs, the button
says so. The **…** menu has **History…**, **Report a Problem…** and
**Windows Components…** for that app.

**Add App…** at the bottom of the sidebar lets you choose a Windows app,
installer or shortcut. Windows programs opened outside Steam also appear
after Limen has seen them run; moving the program creates a new entry, while
updating it in place keeps its settings. An app marked **Needs setup** was
found in an install record but needs its program: select it and choose
**Choose App…**. Adding an app doesn't start it. **Missing** means its program
is no longer at the saved location.

## Settings for one app

In Library, select an app and choose **Settings…**.

**Graphics** lists the graphics types the app was seen using. Each menu
starts on **Default**, which names what it uses now, for example
**Default (DXVK · KosmicKrisp)**. Changing one type leaves the others on
their defaults. Choose **All graphics types** to see the rest. A blue dot
marks anything changed for this app.

**Performance** has **Faster shader preparation** (on by default) and
**Cold-scene effects**, which defaults to **Skip until ready**: a new effect
may appear a moment late while its shaders prepare. Choose **Off** to wait for
every effect instead. The source fix reuses compatible prepared shaders across
these choices; it still needs a matching runtime release.

**Advanced** holds rarely needed choices: reporting a different GPU, D3D12
compatibility claims, **Extra shader preparation** (leave it Off; it can add
pauses) and fine control of cold-scene effects. It opens by itself when one
of them is changed.

These choices also apply to Windows programs started without Steam. A
game's Linux version uses its Performance and cold-scene choices. Apps that
aren't games, such as the browser, Files and Steam itself, don't use them.

Changes apply the next time the app starts; the sheet says so if the app is
running. **Reset to Defaults** removes this app's changes and keeps your
saves and Windows setup. These settings survive Limen updates.

If a graphics choice is known to be incompatible, or a recorded session
failed with that choice, Limen asks before changing it. Choose the suggested
option to continue, or keep your setting. **Remember for this app** saves the answer for
this app. Otherwise it applies to this launch only. Keeping an incompatible
choice can stop the launch; Limen keeps your setting and offers problem
reporting. Some games use more than one version of Direct3D. Keeping DXMT
can stop a game that also needs Direct3D 12.

**History…** shows the graphics choices recorded for that session's
programs. Your current Settings sheet describes the next launch.

## Session records and privacy in the next pre-release

Automatic summaries require an explicit Yes or No choice before the first VM
start; neither answer is selected for you. If you choose Share, each game
session's summary is sent after the game ends. Summaries carry no account, file
names, logs or anything that identifies you or your Mac, and the service keeps
no addresses. To limit misuse, it turns your internet address into an anonymous
code that changes every day. Totals for each game, such as which settings work
and how often it crashes, are public once at least five sessions from at least
three senders used the same settings. Individual summaries are deleted after 30
days; daily totals after two years. Builds without an upload destination never
send anything. Report text and log tails are separate from automatic summaries
and require review before export.

The first time Limen starts, before it prepares anything, it asks "Help
improve Limen?": "Share anonymous reports of how games run, so we know which
ones need work. You can change this anytime in Settings. Choose **Share** or
**Don't Share**; pressing Return or Escape picks neither. Change the answer
later in Settings › General › **Share anonymous summaries**. **What is
shared** → **Show Details…** lists exactly what is and isn't sent.

Choose **View → History…** to see past sessions, even with the desktop
closed. In **Library**, select an app and choose **…** → **History…** to see just
its sessions. Each entry shows when it ran, how long it lasted,
and what happened. Frame rate appears when available, with its measurement
source. Desktop redraws never count as game frames.
A game can be recorded as crashed even if it closed before showing a window.

After a crash, a stall or a failed start, open the session to choose **Try Again
with Diagnostics**. It collects extra information for one launch of that game;
the request expires after five minutes. Close the game first if it's still
running. **Try Another Graphics Setting** appears when another supported choice
is available. You choose the setting before playing again.

Choose **Help → Report a Problem…**, or **…** → **Report a Problem…** for the
selected app in Library. Add a description if you like. **Include a Screenshot** lets
you choose an image; Limen doesn't take a screenshot of your screen. Review
the scrubbed text and any image, then choose **Save Report…**. **Details…**
shows the exact saved contents. Recent logs may include activity from other
games, so check the whole report for anything private. A screenshot's contents
aren't scrubbed; choose one you're comfortable sharing.

Saving works without sharing permission or an internet connection. There is
currently no report destination, so there is no **Send** button and the report
stays on your Mac. Saving or cancelling a report never sends it.

Venus measurements describe calls to the game's Vulkan present API. Neptune
measurements describe dispatch by its presenter worker. Neither proves how
many frames appeared on the display. Unsupported graphics routes show
unavailable timing rather than using desktop redraws. See the
[telemetry integration status](plans/TELEMETRY_BACKEND_HANDOFF.md).

## Shared folders and clipboard

**Shared folders** let Linux and its games use Mac folders directly; the files
stay on your Mac. In Settings → **Sharing**, choose **Add Folder…**. Each
folder appears in Linux at `/mnt/mac/Shared/<name>` (also
`~/Mac/Shared/<name>`). You can share up to 8 folders and make any of them
**Read only**, which stops Linux and games from changing it. Policy changes
reach a running Linux within about a second. **Remove** hides the share from
new path lookups, but files already open in Linux can remain accessible until
closed. Shut down Linux before removing a share when you need all existing
access to end. A same-folder change to Read only stops subsequent writes.

**Clipboard**: only plain text is shared (up to 64 KiB), and it is **off** by
default. In Settings → General → **Clipboard**, choose **Mac → Limen**,
**Limen → Mac** or **Both Directions**. This applies immediately; copy the
text again after changing it. In Linux, paste with Cmd+V (sent as Ctrl+V) or
Ctrl+Shift+V. In Limen Terminal, Ctrl+Shift+C copies and Ctrl+C still
interrupts a program.

## Display, full screen and Retina

- **Resizing**: with **Window resizing** set to **Match Window Size** (the
  default), drag the Limen window's edge and the Linux desktop changes to
  match after you let go. **Fixed Resolution** keeps the **Resolution** you
  chose and scales the picture instead.
- **Fullscreen games**: resizing the Mac window scales the picture while
  the game keeps its display mode. A game's mode change keeps your Mac
  window size and preserves the picture's aspect ratio with black bars
  where needed. The desktop follows the window again after the fullscreen
  app closes or leaves fullscreen.
- **Full screen**: View → **Toggle Full Screen** (Ctrl+Cmd+F) or the **Full
  Screen** toolbar button. The Mac menu bar, Dock and toolbar hide
  automatically. **Start in** can open Limen in full screen.
- **Retina**: **Interface scale** → **Retina (2×)** enables a higher-density
  display and desktop interface scaling. It is intended to sharpen the
  interface, not simply make all controls half-sized. A game's own resolution
  and scaling can differ. **Standard (1×)** is the default.
- **Refresh rate**: Display → **Display refresh** (30, 60 or 120 Hz) changes
  the Linux display mode and the Mac presenter while running. It doesn't
  change your Mac display's own mode.
- One Linux display is shown in one window; multiple displays aren't
  supported.

Resolution, interface scale and **Start in** apply the next time Limen starts
the VM.

## Keyboard and mouse

Click inside the Linux desktop to send the mouse and keyboard to Linux.
Mouse buttons 4 and 5 and horizontal scrolling are forwarded along with the
usual left, right, middle and vertical-wheel inputs. Releasing the mouse and
keyboard or switching away releases held mouse buttons.

| Shortcut | What it does |
| --- | --- |
| Cmd+Esc | Release the mouse and keyboard back to macOS (also View → Release Mouse and Keyboard) |
| Control+Option | Also releases a captured pointer |
| Ctrl+Cmd+F | Toggle full screen |
| Cmd+, | Open Settings |
| Cmd+L | Open the Library |
| Cmd+Shift+P | Show the performance overlay |
| Cmd+Q | Quit Limen; Linux is asked to shut down cleanly first |

Switching to another Mac app also releases input.

**How Mac keys map in Linux**: Command becomes Ctrl, Option becomes Alt, and
Control stays Control, so Cmd+C and Cmd+V work like Ctrl+C and Ctrl+V. No Mac
key sends the Linux Super (Windows) key; use the toolbar's Home and Windows
buttons instead. Shortcuts that Limen's menus use (Cmd+, Cmd+L, Cmd+Q) stay
with the Mac app.

Inside Linux:

| Shortcut | What it does |
| --- | --- |
| Option+Tab, Option+Shift+Tab | Switch windows (Cmd+Tab stays with macOS) |
| Option+F4 | Close the window |
| Option+drag | Move a window |
| Option+right-drag | Resize a window |

If the window switcher stays open after Option+Tab, press Space.

## Shutting down safely

Shut down Linux before you power off or log out of the Mac:

- Press **Cmd+Q**, use the **Power** toolbar button, or close the Limen window.
  Limen asks Linux to shut down and shows "Shutting Down…".
- Or, inside Linux, open **Quick Settings** from the top bar and choose
  **Shut Down…** → **Shut Down**. Open apps will quit.

If Linux doesn't stop within 30 seconds, Limen says it is taking a while to
shut down and offers **Force Stop**. Prefer waiting: Force Stop can interrupt
files being saved, and Limen then needs **Check Disk** / **Recover** (also in
the Limen menu → **Disk Recovery…**) before you can play again.

## Updating Limen

In **Settings › General › Updates**, choose **Stable**, **Beta** or **Alpha**.
Stable is the default. Beta and Alpha offer early releases.

Choose **Check for Updates…** to look for a new version. **Check at startup**
starts off; turn it on if you'd like Limen to check when it opens. Downloads
always need your approval, and Limen never installs an update automatically.

Replace Limen.app with the new version and open it. If the new version has a
newer runtime, Limen shows "Updating Limen" and refreshes your
existing Linux disk **in place**: it replaces only Limen's own system files
and keeps your home folder, Steam, installed games, Wine prefixes and saves.
The disk is checked before and after. An interrupted update is recorded so
setup can restore the touched system blocks and apply the saved update again,
provided its recovery data and disk identity remain valid. This is automatic
interrupted-update recovery, not a general Undo action for a completed update.
Large disks can take several minutes; don't quit during the update.

Settings → General → **Keep a backup before updates** (off by default) makes
one space-saving pre-update disk copy. An existing valid backup is reused
until a successful boot and verified clean shutdown make it eligible for
deletion. This optional copy is separate from the interrupted-update journal;
there is currently no normal Restore Backup action in the app.

## Disk space

- The Linux disk starts at **32 GB**. To make room for more games, choose a
  larger **Disk size** in Settings → General. It applies the next time
  the VM starts, while the disk is not in use.
- The disk file is **sparse**: it only uses the space Linux has actually
  written, not its maximum size. Growing it needs only 1 GiB free on the Mac.
  Space freed inside Linux is returned to the Mac over time.
- The disk can **only grow**; it can't be shrunk.
- If your Mac runs out of space, Limen pauses with "Your Mac is out of
  space." Free up space and press **Resume**. Limen warns with "Your Mac is
  almost out of space" when less than about 20 GB is free.

## Where Limen keeps its data

Everything lives in `~/Library/Application Support/Limen` (open it from
Finder with **Go → Go to Folder…**):

| Path | Contents |
| --- | --- |
| `preferences.toml` | Your Settings |
| `games/` | Per-game settings |
| `runtime/` | Installed runtime packages |
| `machines/default/` | Your Linux disk image (`machine.json` names the file), the optional update backup, and the files below |
| `machines/default/game-logs/` | Game and launcher logs, crash records (`proton/`, `launcher/`, `cores/`) |
| `machines/default/dependency-downloads/` | Windows redistributables downloaded for your games |
| `Logs/` | Limen's own session logs |
| `DeveloperAccess/` | Developer SSH key and console socket, if enabled |

Downloads in progress are in `~/Library/Caches/Limen`.

## Uninstalling

Uninstalling deletes your Linux disk, including installed games and saves.
Copy anything you want to keep to a shared Mac folder first.

1. Shut down Linux and quit Limen.
2. Delete **Limen.app**.
3. Delete `~/Library/Application Support/Limen` and `~/Library/Caches/Limen`.

## Licences and third-party notices

Limen's original code is available under your choice of MIT or Apache-2.0. Bundled
graphics drivers, tools and guest programs keep their own licences. On the Mac, use
Finder's **Show Package Contents** on Limen.app and open
`Contents/Resources/third-party/notices/THIRD_PARTY_NOTICES.md`. Inside the guest, the
corresponding file is `/usr/local/share/limen/third-party/THIRD_PARTY_NOTICES.md`. The
downloadable runtime also retains a separate kernel/initrd notice record. Release
source downloads and notarization are still being prepared; see [Status](STATUS.md)
for the current distribution limits.

## Graphics routes explained

A Windows game talks to a graphics API: Direct3D 8–12, OpenGL or Vulkan. To
reach your Mac's GPU, its calls pass through four layers:

1. **API translator** (in Linux): turns the game's API into one Linux can
   forward. DXVK turns Direct3D 8–11 into Vulkan; VKD3D-Proton and Wine vkd3d
   turn Direct3D 12 into Vulkan; WineD3D turns Direct3D into OpenGL; Zink
   turns OpenGL into Vulkan. Neptune/DXMT instead forwards Direct3D 10/11
   itself.
2. **Transport**: carries the commands out of the virtual machine. Venus
   carries Vulkan; VirGL carries OpenGL (older, kept for comparison); Neptune
   carries Direct3D for DXMT.
3. **Host driver** (on the Mac): runs the commands on Metal. **KosmicKrisp**
   is Mesa's Vulkan driver for Metal; **MoltenVK** is another Vulkan-on-Metal
   driver; **DXMT** runs Direct3D on Metal; **ANGLE** and Apple's OpenGL
   serve the VirGL paths.
4. **Presentation**: the finished picture is shown in the Limen window.

A **route** is one combination of these, named like `DXVK / Venus /
KosmicKrisp`. Each Direct3D version, OpenGL and Vulkan has its own route, so
one desktop can run different games through different routes at once. These
are requested preferences; a process must use compatible graphics components.
Current legacy-policy, dynamic-loading and Library display gaps can make a
requested or displayed route differ from the effective process route. Read
[the current limitations](TROUBLESHOOTING.md#route-selection-and-library-limitations)
when diagnosing a mismatch.

An incompatible classic OpenGL route on a Zink desktop is rejected before the game
starts. If one process needs a different compatible helper route, the notice
explains the adjustment. Routing details remain in the game's logs. The packaged
dialogs and cross-route game output still await live acceptance; see
[Status](STATUS.md).

### Pre-release defaults

In its Steam launch options use `LIMEN_FRAME_TIMELINE=1 %command%`, keeping
existing arguments such as `-vulkan` after `%command%`. Remove the flag for
the next launch to stop tracing. There is no new Settings control. Its
performance cost still needs a quiet matched menu check; don't use enabled FPS
as a baseline yet.


| API | Default route |
| --- | --- |
| Direct3D 8, 9, 10, 11 | DXVK / Venus / KosmicKrisp |
| Direct3D 12 | VKD3D-Proton / Venus / KosmicKrisp |
| OpenGL | WineD3D / pinned Zink / KosmicKrisp |
| Vulkan | Venus / KosmicKrisp |
| Linux desktop (compositor) | Zink / Venus / KosmicKrisp |

Wolfenstein II Demo and repaired Detroit Demo reach their menus; DOOM and
Path of Exile's Vulkan launch still have startup bugs, and Dota 2 needs
its Vulkan content. Your saved choice stays as it is.

You can change the route for each API in Settings → Graphics.

### The routes

| Route | APIs | Status | In plain words |
| --- | --- | --- | --- |
| DXVK / Venus / KosmicKrisp | D3D8–11 | Experimental | The default for older Direct3D; the most-tested game path |
| DXVK / Venus / MoltenVK | D3D11 | Experimental | Same translator on MoltenVK; MoltenVK can't run D3D8, D3D9 or D3D10 |
| VKD3D-Proton / Venus / KosmicKrisp | D3D12 | Experimental | The default for Direct3D 12; feature level 11_1 |
| Wine vkd3d FL 11_x / Venus / KosmicKrisp or MoltenVK | D3D12 | Experimental | Wine's own, simpler Direct3D 12 translator |
| WineD3D / pinned Zink / KosmicKrisp | OpenGL, D3D8–10 | Experimental | The default for OpenGL games |
| Neptune / DXMT | D3D11 | Experimental · Not recommended | Some scenes may render incorrectly; a fix is planned. Requires the Zink desktop |
| WineD3D / Zink | D3D11 | Experimental · Not recommended | Low performance in recent tests; a fix is planned |
| Venus / KosmicKrisp, Venus / MoltenVK (fallback) | Vulkan | Experimental | Native Vulkan games; KosmicKrisp is the default |
| WineD3D / VirGL / ANGLE | OpenGL, D3D8/9/11 | Diagnostic | Older OpenGL games; needs the ANGLE desktop. Choose DXVK for newer Direct3D games |

Settings shows only routes supported by your current setup and desktop
profile. Start Limen once to check graphics support. Changing the desktop
refreshes these choices; Limen tells you if a saved choice needs resetting.
CPU rendering options are no longer offered in Settings. If you previously
saved one, choose another graphics option before starting your game.
DXMT and WineD3D/Zink for Direct3D 11 remain available in Settings and each
game's Settings sheet, labeled **Experimental · Not recommended**. Your saved
choices are kept for the next launch. Limen never picks these options by
default; choose DXVK for Direct3D 11 unless you want to try an alternative.

**Experimental** means the route is available for testing and is not qualified.
It does not establish that a particular game has run, and some paths can fail
before graphics initialization. **Available** in the current Library means the
configuration passed its eligibility checks, not that gameplay was verified.
**Diagnostic** means the route exists to find where a problem is, not to play
on. No route is marked stable yet.

## Settings explained

Open Settings with **Cmd+,** (Limen menu → **Settings…**). Changes save
automatically; the message at the bottom says when they take effect. Most
hardware and display settings apply at the **next VM start** (shut down Linux
and start it again). Graphics routes apply to programs you open next.

### General

Controls are grouped under Hardware, Connections, Storage, Updates and Privacy. On/off settings are switches. Hover over an unavailable control for a short explanation.

| Setting | What it does | When to change it |
| --- | --- | --- |
| **CPU cores** | CPU cores given to Linux. The limit keeps 2 cores for macOS. Next VM start. | Lower it if macOS feels sluggish while playing; raise it for CPU-heavy games. |
| **Memory** | Memory Limen can use, in GB. Limen always leaves at least 4 GB or a quarter of your Mac's memory for macOS. Applies the next time Limen starts. | Raise it for games that run out of memory; lower it if macOS starts swapping. |
| **Internet access** | Network for Linux (NAT through your Mac). On by default. Next VM start. | Turn off for offline testing. Developer SSH needs it on. |
| **Sound** | Audio output from Linux to your Mac. On by default. Next VM start. | Turn off to rule out audio problems. |
| **Clipboard** | Shares copied text: Off (default), Mac → Limen, Limen → Mac or Both Directions. Applies immediately. | Turn on to paste between Mac and Linux. |
| **Disk size** | Maximum size of the Linux disk. Type any size in GB or TB, or use the arrows (34 GB to 8.8 TB). It only grows, at the next start, and uses only the Mac space your apps actually fill. | When games need more room. You can't shrink it later. |
| **Keep a backup before updates** | Keeps one pre-update disk copy until an observed boot and verified clean shutdown; an existing valid backup is reused. Off by default. | An additional retained copy, separate from automatic interrupted-update recovery; no normal Restore Backup action is provided yet. |
| **Free up space** | **Delete Backup** removes the update backup (greyed out when there isn't one); **Free Up Space…** deletes older versions of the disk. | To free Mac space after a successful update. |
| **Cleanup** | **Retry Cleanup** runs storage cleanup again after Limen shuts down. | Only if cleanup reported a problem. |
| **Share anonymous summaries** | Your answer to the first-start question: Share or Don't Share. **What is shared** → **Show Details…** lists what is and isn't sent. | Whenever you change your mind. |

### Display

| Setting | What it does | When to change it |
| --- | --- | --- |
| **Resolution** | Linux desktop size: 1280 × 720 (default), 1920 × 1080 or 2560 × 1440. Next VM start. | Pick a larger size for a large display, especially with fixed resolution. |
| **Interface scale** | Standard (1×, default) or Retina (2×), including desktop scaling. Next VM start. | Retina for a denser interface; game resolution and performance depend on the selected game/display settings. |
| **Start in** | Windowed (default) or Full Screen. Next VM start. | If you always play full screen. |
| **Window resizing** | Match Window Size (default) or Fixed Resolution. Next VM start. | Fixed if a game misbehaves when the desktop size changes. |
| **Display refresh** | 30, 60 (default) or 120 Hz for the Linux display and Mac presenter. Applies while running. | 120 Hz on a ProMotion display; 30 Hz to save power. |

### Graphics

The route pickers are **Direct3D 8**, **Direct3D 9**, **Direct3D 10**, **Direct3D
11**, **Direct3D 12**, **OpenGL** and **Vulkan**. Each lists the supported
choices for that API and desktop. Changes apply to programs you open next; programs already running
keep their route. See [Graphics routes explained](#graphics-routes-explained).

**Desktop graphics** (under **Limen desktop**) chooses how the Linux desktop
itself is drawn: **Vulkan · KosmicKrisp** (Zink over Venus, the default),
**OpenGL 4.1 · Apple OpenGL** (VirGL), or **OpenGL 2.1 (Most compatible)**
(VirGL over ANGLE). Changing it needs a VM restart and resets API routes that
don't work with the new desktop.

### Sharing

**Shared folders** lists the Mac folders Linux can see, with **Access**
(Read and Write, or Read Only) for the selected folder, and **Add Folder…** /
**Remove**. See [Shared folders and clipboard](#shared-folders-and-clipboard).

### Advanced

Compatibility options are in **Advanced → Compatibility**. They need a restart. They apply to **every app
in the session**, not to one title. To change something for a single game,
use its Steam **Launch Options** instead, for example `VKD3D_FEATURE_LEVEL=12_1
%command%`; launch options win over these settings. Each active option is
written to the game log.

| Setting | What it does | When to change it |
| --- | --- | --- |
| **Frame buffering** | 3 (default) or 2 frames queued for display. | 2 can lower input latency, at some risk of stutter. |
| **Graphics debug logs** | Extra Vulkan loader, DXVK and VirGL logging. Off by default. | Only when asked for graphics logs; it slows things down. |
| **Direct3D 12 compatibility** | Turns on stricter sparse-memory behaviour in KosmicKrisp so Direct3D 12 can honestly report feature level 12_0. One conformance test still fails. | For a D3D12 game that needs 12_0; try this before claiming a level. |
| **Report a different GPU** | Makes Direct3D games see an AMD RX 6800, NVIDIA RTX 3070 or Intel Arc A770 instead of the actual GPU. | For games that refuse to start on an unknown or Apple GPU. |
| **Direct3D 12 shader model 6.6** | Reports shader model 6.6 although Metal lacks the 64-bit atomics it includes. | For D3D12 games that refuse to start without 6.6. Shaders that really use 64-bit atomics still fail. |
| **Direct3D 12 feature level** | Claims 12_0 or 12_1 regardless of what the GPU can do. Effects the GPU can't do are dropped silently or fail. | Last resort for a game that refuses to start; per game, prefer launch options. |

**Diagnostics** contains logging and cache controls. **Saved logs → Show in
Finder** opens Limen's saved session logs.

| Setting | What it does | When to change it |
| --- | --- | --- |
| **Translation cache** | FEX's cache of translated x86 code: Off (Recommended, the default) or On (256 MB, Cleared at Restart). Next VM start. | Leave off unless you are comparing performance. |
| **Detailed app logs** | Off (the default) keeps only crash records; On logs Proton, Wine, DXVK and VKD3D-Proton for every program. Logs are saved in `machines/default/game-logs`. Next VM start. | Prefer diagnostics mode for one game. Use Detailed only when you can't, and switch back: it can slow games noticeably. |

Developer tools are hidden. Developers can quit Limen, run
`defaults write dev.limen.vm LimenDeveloperMode -bool true`, then reopen it.
To hide them again, use `defaults delete dev.limen.vm LimenDeveloperMode`
and reopen Limen. This only reveals the controls; access stays off until
you turn it on. Commands and file paths never appear in the window.

The **Preparing graphics** card, which shows shader preparation over the
game, is also off. Turn it on with
`defaults write dev.limen.vm LimenGraphicsPreparationNotices -bool true`
and off with `defaults delete dev.limen.vm LimenGraphicsPreparationNotices`.
Debug builds show it by default. History still
records preparation either way.

| Developer setting | What it does | When to change it |
| --- | --- | --- |
| **SSH access** | Lets you `ssh` into Linux from this Mac only (127.0.0.1, port 38722), with a key Limen creates. Off by default. Next VM start. Needs Internet access on. | Developers and detailed bug hunting. **Connect with SSH → Copy Command** gives the exact command. |
| **Recovery console** | A private text console into Linux through a socket on your Mac. Off by default. Next VM start. | When the desktop doesn't start and a developer asks for it. |

Game logs land on the Mac in `machines/default/game-logs/` (see [Where Limen
keeps its data](#where-limen-keeps-its-data)).
