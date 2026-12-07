# Games and compatibility

Limen is a pre-release, and only a few games have been tried. This page lists
public results and explains what they mean.

## Tested games

These results are for the 0.1.0 pre-release.

| Game | Result |
| --- | --- |
| Team Fortress 2 | Main menu shown; gameplay not checked |
| Path of Exile | Main menu shown; gameplay not checked |
| Dota 2 | Intro shown; gameplay not checked |
| Warframe | Sign-in screen shown; gameplay not checked |
| Grand Theft Auto IV | Starts, then asks you to choose between local and cloud saves; gameplay not checked |

A game update can change a result. Games that aren't in this table have no
public result yet.

Limen can recommend startup settings in each game's **App Settings…** sheet.
The shipped list currently covers Windows Teeworlds (OpenGL through
Zink/KosmicKrisp), Warframe and Path of Exile (D3D11 through DXVK/KosmicKrisp),
and GTA IV (D3D9 through DXVK/KosmicKrisp). These games reach their menus and
exit cleanly, but longer play and frame rates haven't been checked, so they
appear as **Runs with some issues**, with no frame-rate claim. Path of Exile's
native Vulkan mode has no recommendation. See
[per-game settings](USER_GUIDE.md#app-settings) for how recommendations
and your own choices interact.

## What a result means

- A result applies only to the Limen version and settings that were tested.
- Reaching a menu or sign-in screen shows that the game starts, and says
  nothing yet about a whole play session.
- A demo or benchmark result applies to that download only.
- Nothing here promises performance on your Mac.

## Games that are unlikely to work

- **Online games with kernel-level anti-cheat** (Easy Anti-Cheat, BattlEye and
  others) are not expected to work. A game's Linux or Steam Deck support
  doesn't cover the way Limen runs it. Don't use Limen for protected online
  play; you risk being flagged. For a few reviewed games, currently Team
  Fortress 2, Limen starts the Windows version in a mode that allows offline
  practice and private servers but can't join official secure (VAC) servers.
  Your own Launch Options are kept.
- **Games that need graphics features your Mac lacks**, such as Direct3D 12
  feature level 12_2 (ray tracing, mesh shaders).
- **Java games** are currently too slow to play.

Some games have known problems with a workaround; see
[Known problems with specific games](TROUBLESHOOTING.md#known-problems-with-specific-games).

## Tell us how a game runs

If you try a game, a report helps others. Include the game and its version,
your Limen version and Mac, the game's graphics setting, and how far you got.
[Reporting a problem](TROUBLESHOOTING.md#reporting-a-problem) explains how to
collect the details.
