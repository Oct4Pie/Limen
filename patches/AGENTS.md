# patches

Local patches to upstream projects, one directory per project
(`kosmickrisp`, `mesa`, `virglrenderer`, `dxvk`, `proton`, `fex`, ...). The
builders in `scripts/build-*` name each patch they apply and record its
SHA-256, so a file here does nothing until a builder lists it, and changing
its bytes changes the build identity.

- Check upstream before adding or changing a patch (see the root
  `AGENTS.md`). If upstream merged or is reviewing the fix, use that version
  and link the MR or PR in the header.
- Name a new patch with the next free number in its directory and a short
  slug. Never renumber or rename an existing patch; builders and hashes refer
  to its path.
- Start each patch with a short, plain header: what it changes and why, the
  upstream base revision (`Base:`) and upstream links. Patches in
  `git format-patch` form keep their `From:` and `Subject:` lines.
- Keep the original author, licence and source of any patch adopted from
  another project, as the steamac-derived patches do.
- Patch bodies are upstream code. Follow the upstream project's style, and
  don't reformat context lines.
- Some patches feed identities that downstream caches depend on:
  - KosmicKrisp patches are classified in `scripts/build-kosmickrisp-host`
    (`# codegen-class: <patch> codegen|diagnostic|shader-local`). Any patch
    that can change generated Metal code must be `codegen`;
    `tools/kk_codegen_identity.py` hashes those into the shader cache
    identity.
  - Proton, DXVK, VKD3D-Proton and Venus/virglrenderer patches are hashed into
    shader package keys by `tools/shader_runtime.py`.
  Editing one of these, even only its header, invalidates existing caches and
  shader packages. Batch such edits with a planned runtime rebuild.
- `tools/graphics_provenance.py` refuses to package host or guest bytes whose
  recorded patch digests don't match the current recipe. Rebuild the
  component after changing a patch.

Each project sets its own rules for AI-assisted contributions; see the root
`AGENTS.md`. Mesa does not accept AI-generated changes under `src/asahi` or
`src/gallium/drivers/asahi`, so don't patch those paths.
