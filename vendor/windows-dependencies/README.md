# Pinned dependency sources

Checked 2026-10-13. No Microsoft/NVIDIA installers are bundled.

- Winetricks f3890f670867b5ffbc3938726db45c0f7d16c8ba, LGPL-2.1-or-later.
  Original script SHA256 672a1ff4442e8691a3ffc0e6860137e201a1d1227e9b3044245f1731e9e9837e.
  https://github.com/Winetricks/winetricks
- umu-protonfixes e89ce7b43800b0df4c37015239d64952fb42ed8b, BSD-2-Clause.
  Original codeload archive SHA256 1af1f34f124754e69342c71acca7fe3b8c7ece104f350e2519963226b53bcb48.
  https://github.com/Open-Wine-Components/umu-protonfixes

`tools/build_dependency_payload.py` checks these hashes, hardens Winetricks
against checksum bypass, requires a checksum on downloads and disables archive
fallback. Explicit archive.org URLs are rejected too. Old verbs that only have
archived installers fail visibly; they require a reviewed vendor source update.
It extracts supported unconditional `util.protontricks` calls inside `main`
without executing recipes. Conditional calls and other fixes aren't adopted;
the table records them as skipped. Steam-source modules remain in the pinned
archive for review. Refresh pins deliberately and rerun the payload tests.
