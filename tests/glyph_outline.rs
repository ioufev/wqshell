// Exercise the vendored mask in the regular workspace test suite.
#[path = "../vendor/gpui/src/window/glyph_outline.rs"]
mod glyph_outline;

#[test]
fn isolated_glyph_retains_soft_one_pixel_fringe() {
    let mask = glyph_outline::expand(&[255], 1, 1, 1);
    assert_eq!(mask, [85, 191, 85, 191, 255, 191, 85, 191, 85]);
    assert_eq!(glyph_outline::expand(&[0], 1, 1, 1), [0; 9]);
}
