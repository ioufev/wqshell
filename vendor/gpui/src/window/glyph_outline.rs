// Modified for wqshell to cache a one-device-pixel glyph outline.
pub(super) fn expand(bytes: &[u8], width: usize, height: usize, channels: usize) -> Vec<u8> {
    let stride = width + 2;
    let mut outline = vec![0u8; stride * (height + 2)];
    for (index, pixel) in bytes.chunks_exact(channels).enumerate() {
        let coverage = pixel.iter().copied().max().unwrap_or(0);
        let center = (index / width + 1) * stride + index % width + 1;
        outline[center] = outline[center].max(coverage);
        // Keep the dark core behind the glyph and soften the one-pixel fringe.
        let fringe = (u16::from(coverage) * 3 / 4) as u8;
        for neighbor in [center - 1, center + 1, center - stride, center + stride] {
            outline[neighbor] = outline[neighbor].max(fringe);
        }
        // Diagonal pixels are farther from the glyph and need less coverage.
        let corner = coverage / 3;
        for neighbor in [
            center - stride - 1,
            center - stride + 1,
            center + stride - 1,
            center + stride + 1,
        ] {
            outline[neighbor] = outline[neighbor].max(corner);
        }
    }
    outline
}

#[cfg(test)]
mod tests {
    use super::expand;

    #[test]
    fn overlapping_edges_use_maximum_coverage() {
        let mask = expand(&[100, 200], 2, 1, 1);
        assert_eq!(mask, [33, 75, 150, 66, 75, 150, 200, 150, 33, 75, 150, 66]);
    }

    #[test]
    fn subpixel_coverage_produces_one_channel() {
        assert_eq!(
            expand(&[10, 20, 30, 0], 1, 1, 4),
            [10, 22, 10, 22, 30, 22, 10, 22, 10]
        );
    }
}
