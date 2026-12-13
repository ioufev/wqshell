# wqshell changes to gpui-pre 0.3.6

Source: https://crates.io/crates/gpui-pre/0.3.6

wqshell adds an opt-in glyph-outline paint pass. It expands the platform glyph
coverage by one device pixel and stores the result in the existing sprite
atlas. The pass skips color emoji. The regular glyph paint path is unchanged.

The vendored crate contains the library and build resources. Upstream examples
and integration test targets are omitted from the vendored manifest.
See LICENSE-APACHE for the upstream license.
