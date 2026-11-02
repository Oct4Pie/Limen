# Troubleshooting and known issues

A slow reply from the app no longer ends the session after five seconds. Limen
waits up to 60 seconds for recovery; the picture and input can pause during
that wait. App exit or a lost connection still requests guest shutdown. The
app stays active while the VM runs, while your Mac's sleep settings still
apply.

The Preparing graphics card is now a developer diagnostic, hidden unless turned on
([Developer tools](USER_GUIDE.md#settings-explained)). When shown and it remains
over a rendered menu, use **Hide**; hiding it doesn't stop the game.

When a game quits unexpectedly, try **Play Again** or use **Show Details →
Copy** to keep the crash text. Normal quits don't show the sheet. If failures
repeat, choose a different graphics option in that game's **Settings…** in
Limen. The app prunes old copied diagnostics and skips copying when it can't
make room; a full log share must not prevent your next launch.

Drag Racing's bundled Java can crash or stall during loading under FEX. Its
title-only workaround keeps the C2 JIT and avoids C1 with
`-XX:-TieredCompilation`. Explicit Java launch options take precedence. To
test the original tiered JVM, use `JAVA_TOOL_OPTIONS='' %command%` in this
game's Steam launch options. Changing FEX's SMC or ordering options hasn't
supplied a usable fix. Menu checks don't qualify gameplay.

Known publisher helpers close automatically after the presenting game exits.
Unknown processes or another launch in the same prefix prevent cleanup. A
launcher-only launch is never closed automatically.

Quit now waits up to 45 seconds for normal guest shutdown, then ends the VMM
and leaves the disk marked for recovery. It also handles an app crash through
an independent VMM watchdog. If the next start requires a disk check, use
Limen's recovery flow; don't delete the unclean marker.

### Graphics preparation counts in History

History counts preparation observed during the launch, including cached work.
A low count doesn't mean a game showed correct frames, and a high count doesn't
mean every item caused a pause. Missing observations stay unavailable. New
areas can still pause while their graphics are prepared.

## Limen can't check for updates

Check your internet connection, then choose **Check for Updates…** in
**Settings › General › Updates**. Try again in a few minutes. An early build
may not have updates available yet.

Limen is a pre-release. Everything below is a real, current problem that a
tester can hit; most have no fix yet. When something goes wrong that isn't
listed here, please report it (see [Reporting a problem](#reporting-a-problem)).


## Games

### Dota stays around 90 FPS in a match

The cause is still unknown. Enabled FPS isn't a qualified baseline.

### Path of Exile doesn't open in Vulkan mode

Use Direct3D 11 for now. Launching with `--vulkan` can hang before a game
window appears, while Wine is loading the program. The Vulkan driver hasn't
loaded at that point, so changing between KosmicKrisp and MoltenVK doesn't
resolve this startup bug.

### The whole desktop stops updating

This can happen while Steam downloads a game, even with no game open.
Downloads may continue behind the frozen picture. Use Limen's Power button
to shut down normally, then reopen it. Please report the freeze; there
isn't a reliable fix yet.

### The first download stopped

An update may spend a few minutes preparing files after downloading. Leave
Limen open. If it can't reuse an earlier download, it downloads a full copy
automatically; your games stay in place.

Check your internet connection, then try again. Limen keeps completed pieces
and resumes the download. You don’t need to remove your games or start over.

### A game crashes with "device lost" after the GPU stalls

Some games submit GPU work that runs long enough for macOS to stop it (a Metal
command-queue timeout). The graphics driver then reports the device as lost
and the game crashes or exits. Examples:

- Outskirts (a Godot game) on its Vulkan renderer: one of its lighting shaders
  stalls the GPU and the game loses its graphics worker. Its D3D12 and OpenGL
  renderers get further.

There is no general workaround. If a game offers another renderer (for
example a Vulkan/D3D12/OpenGL choice in its launcher or settings), try it.
Lowering graphics settings can sometimes shorten the GPU work enough. Please
report these crashes with a diagnostics log; they are being investigated.

### "GPU not supported" or "Direct3D 12 feature level 12_1 required"

Limen honestly reports Direct3D 12 **feature level 11_1** on KosmicKrisp.
Games that require 12_0 or 12_1 refuse to start, often with a message that
your GPU is not supported.

You can make VKD3D-Proton claim a higher level. This is a **spoof**: it tells
the game the GPU can do things it cannot. Features the GPU lacks are silently
dropped (conservative rasterization) or make pipeline creation fail (rasterizer
ordered views), so a game may render wrongly or crash later. Try it per game,
using Steam's launch options:

1. In Steam, right-click the game → **Properties** → **General**.
2. In **Launch Options**, enter:

   ```text
   VKD3D_FEATURE_LEVEL=12_1 %command%
   ```

   or `12_0` if the game only needs that.
3. Launch the game. Remove the line again if it doesn't help.

Settings also has **Direct3D 12 feature level** and
**Direct3D 12 shader model 6.6**, but those apply to **every** game
in the session, not one title. Prefer launch options, which also win over the
Settings value. Some D3D12 games also need `VKD3D_SHADER_MODEL=6_6`, for
example:

```text
VKD3D_FEATURE_LEVEL=12_1 VKD3D_SHADER_MODEL=6_6 %command%
```

A shader that really uses 64-bit atomics still fails; Metal doesn't support
them. Feature level 12_2 (raytracing, mesh shaders) is not offered.

### A game refuses to start on an "unknown" or Apple GPU

Some games check the GPU vendor. Settings → Graphics → **Report a different
GPU** can present a common PC adapter (AMD RX 6800, NVIDIA RTX 3070 or Intel
Arc A770). This also applies to every game in the session. Turn it back to
the actual GPU when you're done.

For manual launch options, explicit `DXVK_CONFIG` keys take priority over
Limen's choices. An explicitly empty `DXVK_CONFIG` disables generated entries.

### Fixing a game with its own settings

Most graphics problems can be tried one game at a time. In Library, select
the game and choose **Settings…**; changes apply the next time it starts, and
**Reset to Defaults** undoes them. Change one thing, restart the game, and
check before changing the next.

| What you see | Try |
| --- | --- |
| An effect, light or object appears a moment late in a new area | Normal with **Cold-scene effects** set to **Skip until ready** (the default). Choose **Wait briefly, then skip**, or **Off** to wait for every effect |
| Explosions or other one-off effects never show | Turn on **Protect one-off effects** (Advanced), or set **Cold-scene effects** to **Off** |
| Objects blink out while you look around | Turn off **Skip visibility-tested effects** (Advanced) |
| The game freezes for a moment in every new area | Keep **Cold-scene effects** on **Skip until ready** and **Faster shader preparation** on |
| Pauses continue long after the first visit | Turn off **Extra shader preparation** (Advanced) |
| Wrong colours, corruption, a black screen or a crash at start | Under **Graphics**, choose another option for the graphics type the game uses |
| The game says the GPU isn't supported | Report a different GPU (Advanced) |
| A Direct3D 12 game asks for feature level 12_1 | Turn on the D3D12 compatibility claims (Advanced); see [below](#gpu-not-supported-or-direct3d-12-feature-level-12_1-required) |

**Cold-scene effects** only suits games, which draw their whole picture every
frame, so a skipped effect returns a frame later. The desktop, browser, Files
and Steam's own window always draw everything. If parts of one of those stay
blank until the pointer moves over them, that's a fault to report, not a
setting to change.

### The first launch is very slow, or the game stutters at first

Shaders are compiled the first time a game uses them, on both the guest and
the Mac side. A first launch can take minutes before the menu appears (one
D3D12 game took about 20 minutes to compile almost 4,000 pipelines and
ignored input meanwhile), and new areas stutter while their shaders compile.
Later launches reuse the caches and are much faster. Let the first launch
finish rather than force-quitting it.

### A game is much slower than it should be

**Cold-scene effects** reduces freezes in new scenes by omitting effects
while they're prepared. If effects stay missing, set it to Off and restart
the game. **Protect one-off effects** can preserve some effects at the cost of
waiting. See [the choices](USER_GUIDE.md#cold-scene-effects).

**Skip visibility-tested effects** can reduce another source of cold-scene
pauses, but may briefly hide objects. It's a separate option, Off by default
except for Warframe. Turn it off and restart if objects remain missing.

Keep **Extra shader preparation** Off for the current Warframe candidate.
Both On and Auto increased stutters because preparing graphics still blocks play.

Check the game's Steam **Launch Options** (Properties → **General**) for
leftover debugging variables such as `PROTON_LOG=1`, `VKD3D_DEBUG=…`,
`DXVK_LOG_LEVEL=…`, `WINEDEBUG=…` or `+fex`. They log on every frame or
every call and can make a game several times slower; Limen respects them
because they were set on purpose. Remove them, and use the game's
diagnostics mode ([Reporting a problem](#reporting-a-problem)) when you
need logs. Also check that Settings → Advanced → **Detailed app logs** is off.

### Steam's "Processing Vulkan shaders" is extremely slow or stuck at 0%

Let processing finish when its size is practical. **Skip** starts the game
sooner but can move compilation into rendering, causing long pauses in new
areas. Steam owns shader downloads; some titles or compatibility buckets have
no downloaded database. A completed replay covers only its available input.

For Warframe specifically, Steam's app metadata sets
`disable_shader_precaching=1` and `disableshaderreporting=1`. That explains its
missing community download even though Steam recognizes the general pipeline
bucket. Clearing the cache or repairing driver discovery doesn't supply that
corpus; Limen can replay recordings already available.

Older Limen builds compiled too few pipelines concurrently and discarded
Steam's downloaded databases. Updated runtime source keeps those inputs,
preserves Steam's replay/control descriptors and uses all guest CPUs. The
previous blanket advice to skip processing isn't appropriate for a game
whose first-use compilation makes it unplayable.

The updated runtime also supports a per-game launch barrier. Add
`LIMEN_SHADER_PRECOMPILE=available %command%` in Steam's Launch Options to wait
for both recorded and downloaded databases before Wine starts, or use `recorded`
to limit this explicit warm-up to your own captures. Steam still decides what to
download; this option doesn't request an unavailable depot or promise every game
variant is covered. Compilation errors stop launch. Held archives keep their
originals; don't delete them to make room. Teeworlds and Warframe pass automatic
collection and next-launch reuse on a test clone.

Large community caches containing millions of pipelines can still take
hours. Per-pipeline source compilation is expensive on the MSL path, and
a game may introduce variants absent from the downloads.

Eviction uses recent hits; driver UUID and shader identity checks still apply.
The separate `ephemeral-bounded` diagnostic policy intentionally uses a small
boot-local cache and must not be used for persistent-cache comparisons.

### Game intro videos don't play

Some games' intro or cut-scene videos use codecs the guest doesn't have. The
RE4 demo, for example, stops at its intro movie. Skip the video if the game
allows it.

### Horizontal bands on angled surfaces (Warframe)

Warframe shows evenly spaced horizontal bands over large, steeply angled
surfaces that move when the camera turns. It happens with both D3D11 and
D3D12, which points toward their shared graphics path but doesn't identify
the faulty layer. Basic derivative/mip probes pass; the same game scene still
needs comparing on KosmicKrisp and MoltenVK.

### Keyboard stops working in a D3D12 game, or the first key presses are lost

Warframe on D3D12 has lost keyboard input; D3D11 works. Separately, the first
pair of key presses after a program starts can go missing. Neither is
understood yet. Click into the game window and try again; for Warframe, use
the D3D11 renderer for now.

### Linux Games download interrupted

If the server ignores Range, the transfer restarts cleanly. A 416 response,
wrong size or wrong checksum rejects the package before installation; an
installed version survives a failed update. The public download becomes
available after the player publishes Linux Games 1 and builds the signed app
with its URL.

### Games with anti-cheat

The source policy adds `-insecure` for reviewed Windows titles (currently TF2)
so its practice/listen-server startup isn't left blocked after a refused
secure-server attempt. It leaves your Launch Options intact and doesn't add
the argument for Linux builds. TF2's menu console reports no VAC
secure/insecure status, so switching to Linux isn't a verified repair for
online play.

If DNS works but every HTTPS connection stalls, check your Mac's firewall for
an unanswered `limen-vmm` alert. A host socket labelled ESTABLISHED doesn't
prove the firewall released it to Limen.

Online games protected by anti-cheat (Easy Anti-Cheat, BattlEye and others)
are not expected to work. A game's Linux/Proton support covers x86-64 Linux,
not ARM64 Proton under FEX in a virtual machine. Don't use Limen for protected
online play; you risk being flagged.

### Route selection and Library limitations

The current Library's **Available** label means a route is selectable, not
that a game has been tested on it. Its title summary can show the representative
Direct3D 11 choice even when the game uses another API. Saved title overrides
apply only to APIs that the selected route supports; other APIs retain their
global choices. Neither a picker nor a summary proves what the game loaded.

Several consistency fixes are still open:

- Changing the Direct3D 11 route can clear session rendering options used by
  other APIs. Recheck D3D12 shader-model/feature-level and other options after
  changing it. Switching the guest desktop can also reset more routes than the
  UI wording suggests.
- An unavailable saved Library route may be absent from its picker, and one
  invalid title setting can prevent the whole Library and its **Use App
  Default** action from loading. Preserve the error and report it; deleting
  game files is not a repair for a title-policy error.
- Older migrated settings and programs that choose their renderer dynamically
  can disagree with the requested route. A route publication error can also
  leave global and title settings at different revisions.

Use the title, app/runtime build, requested API route and diagnostics together
when reporting a mismatch. Steam's Play flow and the native Library's Play
flow also differ: the native Library currently requires stopping an existing
desktop session before it can start a title.

### Some routes are greyed out

A route that can't run a given API is shown as **Unavailable** with a reason.
For example, MoltenVK can't run D3D8, D3D9 or D3D10, and Neptune/DXMT has no
D3D10. Routes also show as unavailable until the desktop has started once,
because Limen checks what the guest can actually do first.

### Fullscreen games pause for about a second at a time

Some X11 games in fullscreen (GTA IV was the test case) freeze for about one
second at intervals. Windowed mode (often Alt+Enter) is smoother but not
fully fixed.

The ANGLE desktop doesn't offer Neptune/DXMT or WineD3D for Direct3D 10.
Those combinations failed the pre-release checks. CPU rendering options are
no longer offered in Settings. Choose another option if you saved one earlier.
DXMT and WineD3D/Zink for Direct3D 11 are available in Settings and each
game's Settings sheet as **Experimental · Not recommended**. DXMT may render
some scenes incorrectly; a fix is planned. WineD3D/Zink has low performance
in recent tests; a fix is planned. Choose DXVK for Direct3D 11. Saved choices
are honored, but Limen never selects these options by default. WineD3D on ANGLE
supports only older graphics features, even when a game uses the Direct3D 11 API.

### Rockstar's launcher fails on Neptune/DXMT

GTA IV's Rockstar launcher doesn't start on the Neptune/DXMT route. Use the
default DXVK route.

### A mode change reports a swapchain exception

Wine lost a Vulkan extension list needed by guest X11 WSI when it added
scaling. Wine patch 0012 now keeps that list and the rest of the extension
chain. A rebuilt Proton passes GTA's menu modeset and timed reversion on a
clone, with the same Social Club GPU process surviving.

### Windows installers and redistributables

.NET, Visual C++ and DirectX redistributables mostly install, but some
installers and dependency packages still fail. PhysX refuses to install on
ARM64; Limen shows "Component Not Available" for it. When a game needs a
component, the guest asks "Install Missing Components?"; choose **Not Now** to
skip. Library → **Components…** can schedule an install for the next
launch or **Reset Windows Setup**, which gives the game a fresh Windows setup
and keeps a backup of the old one, including saves. Report installers that
fail with their logs.

### Java games

Java games under FEX are currently too slow to play.

## Desktop

### Alt-Tab (Option-Tab) leaves the window switcher open

After Option-Tab the switcher can stay open as if Option were still held.
Press **Space** (or any other key) to release it. This has been explained for
scripted input; whether a physical key press does it too hasn't been
confirmed, so please report it if you see it.

### The dock's Quit leaves a window running

Quitting an app from the dock closes the windows the dock lists, but a window
that never registered with the compositor (seen with a second xterm) survives.
Close it from inside the window.

### Steam keeps running after I close its window

Closing the window leaves Steam running in the background. Save and close your
game, then let cloud sync finish. Right-click Steam in the dock and choose
**Quit Steam**, or choose **Quit Steam** in the desktop menu. Limen asks Steam
to close, then stops any stuck Steam processes after a short wait.

Steam's own **Exit** menu can also leave it open. Use **Quit Steam** if that
happens. If quitting fails, choose Report a Problem in Limen and include the
dialog text.

### Record With Steam does not start

Use this shortcut in a prepared recording session. Steam waits for you to open
it rather than starting automatically. Older prepared sessions may call the
shortcut **Steam-MSC-Capture**.

Save and close your game before choosing **Restart Steam**. **Cancel** keeps
Steam open. Recording restarts never force Steam to close. If Steam is still
closing, finish any Steam confirmation or cloud sync, then try again.

**Recording Isn’t Ready** means the recording setup is missing or incomplete.
Prepare recording again, then reopen the shortcut. **Recording Couldn’t Start**
explains what to try next. If it keeps happening, choose Report a Problem in Limen
and include the message.

### The browser is slow

Chromium in the guest draws roughly five times slower than a browser on macOS,
WebGPU finds no GPU, and video is decoded on the CPU. It's fine for reading
and downloads, not for heavy web apps.

### Steam's own window renders in software

The Steam client draws its interface on the CPU. GPU rendering for it showed a
black window and is off. Steam can feel slow; games aren't affected by this.

### Steam downloads use a lot of CPU

Downloading games inside the guest costs noticeable CPU and can drop network
frames. Let large downloads finish before playing.

### "Running Low on Memory"

When Linux runs short of memory, Limen asks a program to quit, or closes it,
and says which one. Close other apps before trying again, or give Linux more
**Memory** in Settings → General (next VM start).

### "Limen Couldn't Start" inside the desktop

The Linux desktop didn't finish starting. Quit Limen and open it again. If it
keeps happening, report it with Limen's session logs (see
[Reporting a problem](#reporting-a-problem)).

### No sound

Sound goes through the guest's PipeWire to your Mac. Check Settings → General
→ **Sound** is On (it applies at the next VM start) and the game's own audio
settings. A rare mid-session silence was fixed by restarting the VM. Please
report sound problems with the game and route.

### My game controller doesn't work

After updating, connect the controller to your Mac first, then bring Limen’s game
window to the front. Check Steam → Settings → Controller. If it doesn’t appear,
disconnect it and connect it again. Up to four Xbox, DualSense or extended MFi
controllers can connect; rumble isn’t available yet.

### Copy and paste doesn't work

The clipboard is **off** by default. Turn it on in Settings → General →
**Clipboard**. Only plain text is shared. Paste with Cmd+V or
Ctrl+Shift+V in the guest; copy again after changing the setting.

## Storage

### "Your Mac is out of space"

When your Mac's disk fills up, Limen pauses the VM instead of losing data.
Free some space on the Mac, then press **Resume** (Limen also resumes by
itself once a little space is free). Limen warns when free space drops below
20 GiB.

### The Linux disk is full

The Linux disk starts at 32 GB. Grow it in Settings → General → **Disk
size**; the new size applies at the next VM start. The disk file is sparse:
it only takes the space Linux actually uses, and growing it needs only 1 GiB
free on the Mac. It can't be shrunk.

### Limen offers to check or recover the disk

After a forced stop (power loss, a crash, or **Force Stop**) the Linux disk
needs a repair before Play: Home says "Limen's disk needs a repair because
Limen didn't shut down cleanly" and offers **Check Disk** (look for problems) and **Recover** (repair
it in place). The same tools are in the Limen menu → **Disk Recovery…**. Avoid
forced stops; shut down from the guest or quit Limen normally (Cmd+Q asks
Linux to shut down cleanly).

### Updates take a long time on a big disk

Updating Limen refreshes the existing disk in place, keeping your files and
games. On large disks this can take several minutes, and the progress display
isn't fully polished yet. Don't quit Limen during an update.

## App and installation

### The first download stops

Check your internet connection, then choose **Resume** or **Try Again**.
Limen keeps the part you've already downloaded. If the download service
can't continue from that point, Limen starts a new download automatically.
Open **Details…** if it still won't finish.

### macOS says the app can't be checked or is damaged

Pre-release bundles are not notarized by Apple yet. If macOS refuses to open
Limen, Control-click (right-click) the app in Finder and choose **Open**, or
allow it in System Settings → Privacy & Security.

### Steam lists x86-64 Proton versions that don't work

Limen doesn't include the x86-64 Linux runtime that Valve's x86-64 Proton
builds need. Choose **Limen Proton 11** or a Proton entry marked `(ARM64)` in
a game's Compatibility settings. Limen shows "Choose Another Proton Version"
if an unsupported tool is used ([Note 0007](decisions/0007-x86-proton-tool-notice.md)).

## Reporting a problem

Add a description and, if useful, choose a screenshot. Limen removes common
personal details from the text and shows you the report before saving. Check
the whole report and image, then choose **Save Report…**. **Details…** shows
the exact saved contents. Nothing is sent when you save; there is no **Send**
button until a destination exists.

**View → History…** shows past sessions. A session that crashed, stopped
responding or couldn't start offers **Try Again with Diagnostics**. Close the
game first if it's still open. You can also choose **Try Another Graphics
Setting** when another supported option is available. If a game closes before
showing a window, check its history too. A crash can still be recorded there.

The next pre-release asks before replacing an incompatible graphics choice.
Choose the suggested option, or keep yours. **Remember for this game** saves
that answer without changing other games. If you keep a choice that cannot
run the program, the launch stops. Choose **Report a Problem…** for help.
An unanswered question also stops the launch and keeps your setting.

To change or undo a game's choices, open **Library → Settings…**. Choose
**Customize** or **Reset to Limen Settings**. Changes apply at the next game
launch; close the game first if you want to try them now.

After a game closes, its history also shows the graphics choice recorded
for each program. A launcher and its game can use different choices. For
example, Warframe includes Direct3D 12 support, so its game can use the
Direct3D 12 graphics family even when its launcher uses your Direct3D 11
choice. History explains that change. This records the program's graphics
choice; missing records say that the choice hasn't been reported yet.

Graphics choices missing from Settings aren't supported by the current
setup or desktop profile. Saved/default choices appear before the first
support check; the lists narrow once it finishes. When you change
the desktop, Limen refreshes the choices and tells you about any resets.


Normal play keeps game logging minimal, because verbose Wine, DXVK and
VKD3D-Proton logs can noticeably slow a game. When you want to report a
problem, run just that game in **diagnostics mode** while you reproduce it:

- **Steam games:** right-click the game → **Properties** → **Compatibility**,
  tick "Force the use of a specific Steam Play compatibility tool" and choose
  **Limen Proton 11 (Diagnostics)** instead of the normal **Limen Proton
  11**. Reproduce the problem, then switch back to the normal one.
- **`.exe` and `.msi` files:** right-click the program and choose **Open
  With** → **Run with Diagnostics**.
- **Steam game icons on the desktop** start the game through Steam, so they
  follow the tool chosen in the game's Compatibility properties.
- If neither entry is there after an update, quit and reopen Steam once. As a
  last resort, turn on Settings → Advanced → **Detailed app logs**; it logs
  every app until you turn it off.

The logs land on your Mac, in:

```text
~/Library/Application Support/Limen/machines/default/game-logs/
```

In Finder use **Go → Go to Folder…** and paste that path. The `proton`
folder has Proton/Wine logs; `launcher` has Limen's launcher records; crash
records are kept even with minimal logging. Limen's own session logs are in
`~/Library/Application Support/Limen/Logs/`.
Use **Settings → Advanced → Show in Finder** to open the session logs in Finder.

**Check the logs before attaching them.** They can contain your macOS user
name, folder names, and Steam account or persona names. Search for and
replace anything you don't want to share.

Then open an issue at <https://github.com/example/limen/issues> with:

1. The Limen build you're running: the app or download name (for example
   `Limen-Prerelease-…-rc72`) and the version from Finder → Get Info on the app.
2. Your Mac model, chip, memory and macOS version.
3. The game (and Steam store name or AppID) and how you launched it.
4. The graphics route for its API (Settings → Graphics), and any Settings or
   launch options you changed.
5. What you expected, what happened, and how far the game got.
6. The diagnostics logs (zipped), and a screenshot if something looked wrong.

One problem per issue makes them much easier to track.
