# Asterion branding

The mark is an open A-shaped portal with an orbital line and star; the matching
wallpaper leaves the working area quiet. No third-party artwork or font files
are embedded.

Editable sources: `Asterion.svg` and `asterion-wallpaper.svg`.
Render with `python3 tools/render_branding.py` on macOS (existing ARM64 guest
Docker image + librsvg, ImageMagick for raster resizing, and iconutil).
The generated ICNS includes native 1x/2x representations from 16 to 1024 pixels.
The 3840x2160 wallpaper ships only in the external Linux runtime, not the host app.

These are developer-created product assets, not an externally licensed stock pack.
The image-generation service did not return an image; these assets are reproducible
vector sources rather than claimed generated-service output.
