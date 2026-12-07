# tools

Python and native helpers used by the builders in `scripts/`, the guest
launchers, packaging and the graphics checks. `tools/tests/` holds their
tests, plus small C and shader programs that probe one driver behavior.

- Tools run on the host's Python 3 with the standard library only, unless a
  builder installs something else for that tool. Many are also copied into the
  guest image or run in a Docker builder; check the callers before you add a
  dependency or raise the minimum Python version.
- Each `scripts/<name>` wrapper `exec`s its tool here. Keep argument parsing,
  help text and exit codes in the Python tool, and keep wrappers thin.
- Paths come from the repository root (`Path(__file__).resolve().parents[1]`)
  or from arguments, never from the current directory or a home folder.
  Generated output goes under `build/`.
- Tools that pin, hash or verify artifacts (`graphics_provenance.py`,
  `shader_runtime.py`, `kk_codegen_identity.py`, the runtime and package
  builders) fail closed. Don't add a fallback that packages unverified bytes.
- `graphics_catalogue.py` reads `config/graphics-catalogue.toml`, the single
  source for routes and their components. Change routes there, then update
  the tests that pin them.
- Measurement tools report what they measured and on which build. Keep their
  output stable when the app or docs parse it.

Checks: `python3 -m unittest tools.tests.<module>` for the modules that cover
your change (tests load the tool by path, so run them from the repository
root). CI runs the graphics, routing and launcher modules listed in
`.github/workflows/ci.yml`.
