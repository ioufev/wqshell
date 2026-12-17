# wqshell changes to GPUI 0.3.0

Sources from crates.io (Apache-2.0, see LICENSE-APACHE in each directory).

- gpui 0.3.0. Retain the optional, one-device-pixel glyph mask from the former
  gpui-pre patch. Window and atlas caches distinguish glyphs from outlines.
  Both layers are invalidated together. Emoji skip the outline pass.
  Preserve rejected drops for parent elements. Expose the existing synchronous
  window constructor for native dialogs. Use scopeguard for Rust 1.99.
  Examples and standalone test targets are omitted.
- gpui-macros 0.3.0 and gpui-pre-macros 0.3.16. Use strip_prefix for Rust 1.99.
- gpui_renderer_d3d11 0.3.0. Cross-builds without GPUI_SHADERS_DIR embed
  the upstream HLSL. D3DCompile compiles each entry point once per process
  using the same shader model and release optimization as the native build.
  Native builds still use fxc.
