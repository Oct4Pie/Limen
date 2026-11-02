# Using Limen

This guide covers everyday use: the desktop, Steam, the Library, settings
for one game, sharing files, the display, the keyboard, updates and storage.
New to Limen? Start with [Getting started](GETTING_STARTED.md). If something
goes wrong, see [Troubleshooting](TROUBLESHOOTING.md).

A few words used throughout:

- **Desktop**: the Linux desktop shown inside the Limen window. Steam and your
  games run there.
- **Game disk**: the file on your Mac that holds the desktop, Steam, your
  games and their saves.
- **Graphics setting**: how a game's graphics are turned into something your
  Mac can draw. You rarely need to change it. [How it works](HOW_IT_WORKS.md#graphics-routes)
  explains the options.

## Contents

- [The Limen window](#the-limen-window)
- [The Linux desktop](#the-linux-desktop)
- [Playing games with Steam](#playing-games-with-steam)
- [Library](#library)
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
- [Settings explained](#settings-explained)

## The Limen window

The toolbar at the top of the Limen window has:

| Button | What it does |
| --- | --- |
| **Start** | Starts the desktop when it isn't running |
| **Library** | Opens your list of games and apps |
| **Desktop** | Shows the Linux desktop |
| **Windows** | Switches to another open window |
| **Close Window** | Closes the front window. If it doesn't close, Limen offers **Force Quit** for that window |
| **Mouse Capture** | Keeps the mouse and keyboard inside Limen. Press **Command–Escape** to get them back |
| **Controls** | Opens **Sound & Brightness** for Limen's volume and brightness (not your Mac's) |
| **Full Screen** | Fills the screen |
| **Settings** | Opens Limen's Settings |
| **Power** | Shuts down Limen |

## The Linux desktop

The desktop is a small Linux system made for running Steam.

- **Top bar**: an **Apps** menu on the left, the open windows, a clock, and
  **Quick Settings** for sound, brightness, network and shutting down.
- **Dock** (bottom): **Steam**, **Browser**, **Files** and **Terminal**. Click
  an icon to open or switch to the app. Right-click it for more choices, such
  as **New Window**, **Hide**, **Close** or **Quit**. A small line under an
  icon means the app is running.
- **Desktop icons**: files and shortcuts in the desktop's `Desktop` folder.
  It starts empty.
- **Files**: a file manager. Your shared Mac folders are under
  `Mac/Shared` in your home folder.
- **Terminal**: a Linux command line. There is no administrator (`sudo`)
  access.
- **Browser**: Chromium. It's fine for reading and downloads, but slower than
  a browser on macOS.

## Playing games with Steam

1. Click **Steam** in the dock and sign in. The first time, Steam downloads
   its client from Valve (about 1 GB), so you need an internet connection.
   If the download is interrupted, open Steam again to continue.
2. Install a Windows game as usual.
3. Choose **Play**.

Limen runs Windows games through its own copy of Proton, called
**Limen Proton 11**. Steam uses it for every game automatically, including
games that also have a Linux version. Steam also lists Valve's own Proton
versions; those don't work in Limen. If you change a game's compatibility
tool (Steam → the game → **Properties** → **Compatibility**), choose
**Limen Proton 11** or an entry marked `(ARM64)`.

Steam's own window can feel a little slow, because it's drawn without the
graphics card. Games are not affected.

When you're done, save and close the game and let Steam finish syncing. Then
right-click Steam in the dock and choose **Quit Steam**. Closing Steam's
window leaves it running in the background. If Steam gets stuck while
closing, Limen stops it after a short wait. When a game quits, Limen also
closes known publisher launchers that the game started, after a short wait.
Steam stays open.

### What to expect

- **First launches are slow.** A game's graphics (its *shaders*) are prepared
  the first time they're used. A game can take minutes to reach its menu and
  can stutter in new areas. Later launches are usually faster, but a second
  launch isn't guaranteed to be fully prepared.
- **Let Steam's "Processing Vulkan shaders" finish when you can.** It prepares
  graphics before you play, so there are fewer pauses later. Large downloads
  can take a long time; **Skip** starts the game sooner but may stutter more.
  See [Troubleshooting](TROUBLESHOOTING.md#steams-processing-vulkan-shaders-is-extremely-slow-or-stuck-at-0).
- **Steam Launch Options work.** You can set options for one game in Steam's
  **Launch Options** box, for example `VKD3D_FEATURE_LEVEL=12_1 %command%`
  (see [Troubleshooting](TROUBLESHOOTING.md#gpu-not-supported-or-direct3d-12-feature-level-12_1-required)).
  Options that would switch a game's graphics setting are ignored; use the
  game's [settings in Limen](#settings-for-one-app) instead.
- **Anti-cheat games are not expected to work.** Don't use Limen for online
  games protected by anti-cheat; you risk being flagged.
- **Controllers.** Connect an Xbox, DualSense or MFi controller to your Mac
  with Bluetooth or USB. Limen passes up to four controllers to Steam and
  games while its window is active. Vibration isn't supported yet.
- **Linux versions of games (optional).** Settings → General → **Linux Games**
  → **Download** adds support for running a game's Linux version instead. In
  that game's settings, **Version** then offers **Linux**. **Windows
  (Recommended)** stays the default.

### Wait for graphics preparation before a game starts

You can ask Limen to finish preparing a game's known graphics before the game
starts. In Steam, add this to the game's **Launch Options**:

```text
LIMEN_SHADER_PRECOMPILE=available %command%
```

`available` uses both your own recordings and Steam's downloads. `recorded`
uses only your own recordings. If neither exists, the game starts as usual.
New areas can still pause during play. Remove the option to go back to
normal.

### Diagnostics mode for one game

Limen keeps game logs short by default, because detailed logs can slow a game
down. To collect detailed logs for one Steam game:

1. In Steam, open the game's **Properties** → **Compatibility**.
2. Choose **Limen Proton 11 (Diagnostics)** instead of **Limen Proton 11**.
3. Play until the problem happens, then switch back.

Only that game is affected, and it uses the same graphics settings as normal.
If the Diagnostics entry is missing after an update, quit and reopen Steam
once. The logs are saved on your Mac (see
[Where Limen keeps its data](#where-limen-keeps-its-data)).
[Reporting a problem](TROUBLESHOOTING.md#reporting-a-problem) says what to
send.

## Library

Choose **View → Library…** (**Command–L**) or **Library** in the toolbar.
Every game and app is listed with its icon and a short status, such as when
you last played it, **Running**, **Downloading**, **Needs setup** or
**Missing**. Type in **Search** to filter the list. It updates by itself when
Steam installs or removes a game.

Select a game to see when you last played it, your total play time, its size
and its graphics setting. **Play** (or Return, or a double-click) starts it.
If Limen isn't running yet, **Play** starts it first; apps you added yourself
need Limen to be running. The **…** menu has **History…**,
**Report a Problem…** and **Windows Components…** for that game.

**Add App…** at the bottom of the list lets you choose a Windows app,
installer or shortcut. Adding an app doesn't start it. Windows programs you
open outside Steam also appear once Limen has seen them run.

- **Needs setup**: Limen found an install record but not the program. Select
  it and choose **Choose App…**.
- **Missing**: the program is no longer where it was. Moving a program creates
  a new entry; updating it in place keeps its settings.

## Settings for one app

Select a game in the Library and choose **Settings…**. Changes apply the next
time the game starts. If it's running, the sheet says so.

- **Graphics** lists the kinds of graphics the game was seen using. Each menu
  starts on **Default**, which names what the game uses now, for example
  **Default (DXVK · KosmicKrisp)**. Choose **All Graphics Types** to see the
  rest. A blue dot marks anything you changed for this game.
- **Performance** has **Faster shader preparation** (on by default) and
  [Cold-scene effects](#cold-scene-effects).
- **Advanced** has rarely needed choices: reporting a different graphics card,
  Direct3D 12 compatibility claims, **Extra shader preparation** (leave it
  off; it can add pauses) and finer control of cold-scene effects. It opens by
  itself if one of them is changed.

**Reset to Defaults** removes this game's changes. Your saves and Windows
setup stay. These settings also apply to Windows programs started outside
Steam, and they survive Limen updates. The desktop, browser, Files and Steam
itself don't use them.

If a graphics setting is known not to work for a game, or failed for it
before, Limen asks before the game starts: **Use** the suggested setting, or
**Keep** yours. Tick **Remember for this app** to save the answer for this
game; otherwise it applies to this launch only. Keeping a setting that can't
work stops the launch, and Limen offers to help you report it. Some games use
more than one version of Direct3D, so a setting such as DXMT can stop a game
that also needs Direct3D 12.

**History…** shows the graphics each program in a past session actually used.
The Settings sheet shows what the next launch will use.

### Cold-scene effects

When a game reaches a new area, some effects need preparing before they can
be drawn. **Cold-scene effects** decides what happens meanwhile:

| Choice | What happens |
| --- | --- |
| **Skip until ready** (default) | The game keeps going; a new effect may appear a moment late |
| **Wait briefly then skip** | Waits up to the **Wait limit** (10 ms at first) before skipping the effect |
| **Off** | Waits for every effect, so you may see short freezes instead |

**Protect one-off effects** (Advanced) waits for effects that appear only
briefly, such as explosions; it can keep some stutter. **Skip visibility-tested
effects** (Advanced, off by default) can reduce more pauses, but objects may
briefly disappear. Restart the game after changing these. History shows which
choice a session used. Only games use these settings; the desktop, browser,
Files and Steam's own window always draw everything. For symptoms and what to
change, see [Fixing a game with its own settings](TROUBLESHOOTING.md#fixing-a-game-with-its-own-settings).

## Running a Windows program without Steam

Double-click a Windows `.exe` or `.msi` file in Files or on the desktop. It
opens with **Run with Limen**. Download installers with the browser (they go
to `Downloads`) or copy them in through a [shared folder](#shared-folders-and-clipboard).
Only run programs from sources you trust.

- Each folder of programs gets its own simulated Windows setup, so an
  installer and the game it installs share one. A program inside a Steam
  game's folder uses that game's setup.
- Limen detects which kind of graphics the program uses and applies your
  settings for it.
- If the program fails, a window titled "*program* Quit Unexpectedly" stays
  open with the end of its log.

To collect detailed logs for one program, right-click it and choose
**Open With** → **Run with Diagnostics**. A double-click still runs it
normally.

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

## Shared folders and clipboard

**Shared folders** let the desktop and its games use Mac folders directly;
the files stay on your Mac. In Settings → **Sharing**, choose **Add Folder…**.
Each folder appears in the desktop under `Mac/Shared/<name>` in your home
folder (also `/mnt/mac/Shared/<name>`). You can share up to 8 folders.
Set **Access** to **Read Only** where you can, so games can't change the
files. Only share folders a game needs, and check your sharing and clipboard
settings before running unfamiliar software.

Changes reach a running desktop within about a second. After **Remove**, a
file that is already open can stay readable until it's closed; shut down
Limen first if you need all access to end at once.

**Clipboard** shares copied text only (up to 64 KB), and it's **Off** by
default. In Settings → General → **Clipboard**, choose **Mac → Limen**,
**Limen → Mac** or **Both Directions**. It applies right away; copy the text
again after changing it. In the desktop, paste with **Command–V** or
Ctrl+Shift+V. In Terminal, Ctrl+Shift+C copies and Ctrl+C still stops a
program.

## Display, full screen and Retina

- **Resizing**: with **Window resizing** set to **Match Window Size** (the
  default), drag the edge of the Limen window and the desktop changes to match
  when you let go. **Fixed Resolution** keeps the **Resolution** you chose and
  scales the picture instead.
- **Full-screen games**: resizing the Mac window scales the picture while the
  game keeps its own display mode. When a game changes mode, your window keeps
  its size and black bars keep the picture's shape. The desktop follows the
  window again after the game leaves full screen.
- **Full screen**: choose **View → Toggle Full Screen** (Control–Command–F) or
  **Full Screen** in the toolbar. The Mac menu bar, Dock and toolbar hide.
  **Start in** can open Limen in full screen.
- **Retina**: **Interface scale** → **Retina (2×)** makes text and controls
  sharper. A game's own resolution and scaling can differ. **Standard (1×)**
  is the default.
- **Refresh rate**: **Display refresh** (30, 60 or 120 Hz) applies right away.
  It doesn't change your Mac display's own setting.
- Limen shows one desktop in one window; multiple displays aren't supported.

**Resolution**, **Interface scale**, **Window resizing** and **Start in**
apply the next time Limen starts.

## Keyboard and mouse

Click inside the desktop to send the mouse and keyboard to it. Extra mouse
buttons and horizontal scrolling work too.

| Shortcut | What it does |
| --- | --- |
| Command–Escape | Give the mouse and keyboard back to macOS (also **View → Release Mouse and Keyboard**) |
| Control–Option | Also gives back a captured pointer |
| Control–Command–F | Toggle full screen |
| Command–, | Open Settings |
| Command–L | Open the Library |
| Shift–Command–P | Show the performance overlay |
| Command–Q | Quit Limen; the desktop shuts down cleanly first |

Switching to another Mac app also gives the mouse and keyboard back.

**How Mac keys work in the desktop**: Command acts as Ctrl, Option acts as
Alt, and Control stays Control, so Command–C and Command–V copy and paste.
No Mac key sends the Windows key; use **Desktop** and **Windows** in the
toolbar instead. Limen's own shortcuts (Command–, Command–L, Command–Q) stay
with the Mac app.

Inside the desktop:

| Shortcut | What it does |
| --- | --- |
| Option–Tab, Option–Shift–Tab | Switch windows (Command–Tab stays with macOS) |
| Option–F4 | Close the window |
| Option-drag | Move a window |
| Option-right-drag | Resize a window |

If the window switcher stays open after Option–Tab, press Space.

## Shutting down safely

Shut down Limen before you turn off, restart or log out of your Mac:

- Press **Command–Q**, choose **Power** in the toolbar, or close the Limen
  window. Limen shows "Shutting Down…" while the desktop closes.
- Or, in the desktop, open **Quick Settings** in the top bar and choose
  **Shut Down…** → **Shut Down**. Open apps quit.

If shutdown takes longer than about 30 seconds, Limen offers **Force Stop**.
When you quit Limen, it waits up to 45 seconds and then stops by itself.
Waiting is safer: a forced stop can interrupt files being saved, and Limen
then asks you to **Check Disk** or **Recover** before you can play again (also
in the Limen menu → **Disk Recovery…**).

## Updating Limen

In **Settings → General → Updates**, choose an **Update channel**:
**Stable** (the default), **Beta** or **Alpha**. Beta and Alpha get early
releases.

Choose **Check for Updates…** to look for a new version. **Check at startup**
is off at first; turn it on to have Limen check each time it opens. Downloads
always need your approval, and Limen never installs an update by itself.

To update, replace Limen in Applications with the new version and open it.
If the new version brings new supporting software, Limen shows
"Updating Limen" and updates your game disk **in place**: your home folder,
Steam, installed games and saves stay. Large disks can take several minutes;
don't quit during the update. If an update is interrupted, Limen finishes or
repairs it the next time it opens. Updates never touch your games, but keep your own
backup of any saves that Steam doesn't sync.

**Keep a backup before updates** (Settings → General, off by default) keeps
one space-saving copy of the game disk from before the update. Limen removes
it once the updated disk has started and shut down cleanly. There is no
**Restore Backup** button yet.

## Disk space

- The game disk starts at about **34 GB**. To make room for more games,
  choose a larger **Disk size** in Settings → General before installing them.
  It applies the next time Limen starts.
- The disk file only uses the Mac space that's actually filled, not its full
  size, so its size can be more than your Mac has free, up to the size of
  your Mac's drive. Growing it needs just 1 GB free on your Mac. Space freed
  inside the desktop is returned to your Mac over time.
- The disk can **only grow**; it can't be made smaller.
- Limen warns you when less than about 20 GB is free on your Mac. At about
  5 GB free it pauses and says "Your Mac is almost out of space," so your Mac
  keeps room to work. Free up space and choose **Resume**.

## Where Limen keeps its data

Everything is in `~/Library/Application Support/Limen`. To open it, choose
**Go → Go to Folder…** in Finder and paste that path.

| Folder or file | What it holds |
| --- | --- |
| `preferences.toml` | Your Settings |
| `games/` | Settings for each game |
| `runtime/` | Limen's installed supporting software |
| `machines/default/` | Your game disk, the optional update backup, and the folders below |
| `machines/default/game-logs/` | Game logs and crash records |
| `machines/default/dependency-downloads/` | Windows components downloaded for your games |
| `Logs/` | Limen's own logs |
| `DeveloperAccess/` | Developer access files, if turned on |

Downloads in progress are in `~/Library/Caches/Limen`.

## Uninstalling

Uninstalling deletes your game disk, including installed games and any saves
that Steam doesn't sync. Copy anything you want to keep to a shared Mac folder
first.

1. Quit Limen.
2. Move **Limen** from Applications to the Trash.
3. Delete `~/Library/Application Support/Limen` and `~/Library/Caches/Limen`.

## Licences and third-party notices

Limen's own code is available under MIT or Apache-2.0, your choice. Bundled
graphics drivers, tools and Linux programs keep their own licences. To read
them, Control-click Limen in Finder, choose **Show Package Contents**, and
open `Contents/Resources/third-party/notices/THIRD_PARTY_NOTICES.md`. In the
desktop, the same file is
`/usr/local/share/limen/third-party/THIRD_PARTY_NOTICES.md`.

## Settings explained

Open Settings with **Command–,** (Limen menu → **Settings…**). Changes are
saved automatically. Most hardware and display settings apply the next time
Limen starts (shut it down and open it again). Graphics settings apply to
programs you open next.

When Limen first starts, it picks CPU cores and memory from your Mac: all but
two cores (at most 8), and about half of your memory (between 8 and 16 GB),
always leaving enough for macOS. You can change both. Limen never changes your
saved settings by itself, even after an update.

### General

Controls are grouped under Hardware, Connections, Storage, Updates and
Privacy. Hover over an unavailable control for a short explanation.

| Setting | What it does | When to change it |
| --- | --- | --- |
| **CPU cores** | Processor cores Limen can use. Two always stay with macOS. | Lower it if macOS feels slow while playing; raise it for demanding games. |
| **Memory** | Memory Limen can use. At least 4 GB, or a quarter of your Mac's memory, always stays with macOS. | Raise it if games run out of memory; lower it if your Mac slows down. |
| **Internet access** | Network access for games, downloads and the browser. On by default. | Turn off to play offline. |
| **Sound** | Plays the desktop's sound through your Mac. On by default. | Turn off to rule out sound problems. |
| **Clipboard** | Shares copied text: **Off** (default), **Mac → Limen**, **Limen → Mac** or **Both Directions**. Applies right away. | Turn on to copy and paste between your Mac and the desktop. |
| **Disk size** | The largest size the game disk can grow to. Type a size in GB or TB, or use the arrows. | When games need more room. You can't make it smaller later. |
| **Keep a backup before updates** | Keeps one copy of the game disk during an update. Off by default. | If you want an extra copy while updating. |
| **Free up space** | **Delete Backup** removes the update backup; **Free Up Space…** removes older versions of the disk. | To get Mac space back after an update. |
| **Cleanup** | **Retry Cleanup** runs storage cleanup again. | Only if cleanup reported a problem. |
| **Linux Games** | **Download** adds support for games' Linux versions. | If you want to try a game's Linux version. |
| **Update channel**, **Check at startup**, **Check for Updates…** | See [Updating Limen](#updating-limen). | |
| **Share anonymous summaries** | Your answer to the question Limen asks at first start. **What is shared** → **Show Details…** lists exactly what is and isn't sent. | Whenever you change your mind. |

### Display

| Setting | What it does | When to change it |
| --- | --- | --- |
| **Resolution** | Desktop size: 1280 × 720 (default), 1920 × 1080 or 2560 × 1440. Next start. | Choose a larger size for a large display, especially with **Fixed Resolution**. |
| **Interface scale** | **Standard (1×)** (default) or **Retina (2×)**. Next start. | Retina for sharper text and controls. |
| **Start in** | **Windowed** (default) or **Full Screen**. Next start. | If you always play full screen. |
| **Window resizing** | **Match Window Size** (default) or **Fixed Resolution**. Next start. | **Fixed Resolution** if a game misbehaves when the desktop size changes. |
| **Display refresh** | 30, 60 (default) or 120 Hz. Applies right away. | 120 Hz on a ProMotion display; 30 Hz to save power. |

### Graphics

One menu for each kind of graphics a game can use: **Direct3D 8**,
**Direct3D 9**, **Direct3D 10**, **Direct3D 11**, **Direct3D 12**, **OpenGL**
and **Vulkan**. Each lists the options that work with your current desktop.
Changes apply to programs you open next; running programs keep their
setting. Leave these alone unless a game has a problem. To change one game
only, use its [own settings](#settings-for-one-app). The options are explained
in [How it works](HOW_IT_WORKS.md#graphics-routes).

**Desktop graphics** (under **Limen desktop**) chooses how the desktop itself
is drawn: **Vulkan · KosmicKrisp** (the default), **OpenGL 4.1 · Apple
OpenGL** or **OpenGL 2.1 (Most compatible)**. Changing it needs a restart and
may reset graphics settings that don't work with the new choice; Limen tells
you if it does.

### Sharing

**Shared folders** lists the Mac folders the desktop can see, with **Access**
(**Read and Write** or **Read Only**) for the selected folder, and
**Add Folder…** / **Remove**. See
[Shared folders and clipboard](#shared-folders-and-clipboard).

### Advanced

**Compatibility** options apply to **every game**, not just one, and need a
restart. To change something for one game, use its Steam **Launch Options**
instead, for example `VKD3D_FEATURE_LEVEL=12_1 %command%`; launch options win
over these settings.

| Setting | What it does | When to change it |
| --- | --- | --- |
| **Frame buffering** | 3 (default) or 2 frames waiting to be shown. | 2 can make controls feel more responsive, with some risk of stutter. |
| **Graphics debug logs** | Extra graphics logging. Off by default. | Only when asked for graphics logs; it slows things down. |
| **Direct3D 12 compatibility** | Stricter memory handling so Direct3D 12 games can see feature level 12_0. | For a Direct3D 12 game that needs 12_0. Try this before claiming a level. |
| **Report a different GPU** | Makes games see an AMD Radeon RX 6800, NVIDIA GeForce RTX 3070 or Intel Arc A770 instead of your Mac's graphics. | For games that refuse to start on an unknown or Apple graphics card. |
| **Direct3D 12 shader model 6.6** | Tells games shader model 6.6 is available, although some of it isn't. | For Direct3D 12 games that refuse to start without it. |
| **Direct3D 12 feature level** | Claims 12.0 or 12.1 whatever the Mac supports. Effects it can't do may be missing or fail. | Last resort for a game that refuses to start. For one game, prefer launch options. |

**Diagnostics** has logging and cache controls. **Saved logs** →
**Show in Finder** opens Limen's logs.

| Setting | What it does | When to change it |
| --- | --- | --- |
| **Translation cache** | Keeps translated game code: **Off (Recommended)**, the default, or **On (256 MB, Cleared at Restart)**. Next start. | Leave it off unless you're comparing performance. |
| **Detailed app logs** | **Minimal (Recommended)**, the default, keeps only crash records; **Detailed for Every App (Slower)** logs every program. | Prefer [diagnostics mode](#diagnostics-mode-for-one-game) for one game, and switch back afterwards: detailed logs slow games down. |

### Developer tools

Developer tools are hidden. To show them, quit Limen, run
`defaults write dev.limen.vm LimenDeveloperMode -bool true` in Terminal on your
Mac, then open Limen. To hide them again, run
`defaults delete dev.limen.vm LimenDeveloperMode` and reopen Limen. Showing the
controls doesn't turn anything on, and commands and file paths never appear
in the window.

| Developer setting | What it does |
| --- | --- |
| **SSH access** | Lets you connect to the desktop with `ssh` from this Mac only (127.0.0.1, port 38722), with a key Limen creates. Next start. Off by default. Needs **Internet access**. **Connect with SSH** → **Copy Command** gives the exact command. |
| **Recovery console** | A private text console into the desktop, for when it doesn't start. Off by default. Next start. |

The **Preparing graphics** card, which shows graphics preparation over the
game, is also hidden. Turn it on with
`defaults write dev.limen.vm LimenGraphicsPreparationNotices -bool true` and
off with `defaults delete dev.limen.vm LimenGraphicsPreparationNotices`.
Debug builds show it by default. History records graphics preparation either
way.
