// Modified for wqshell to cache a one-device-pixel glyph outline.
pub(super) fn expand(bytes: &[u8], width: usize, height: usize, channels: usize) -> Vec<u8> {
    let stride = width + 2;
    let mut outline = vec![0u8; stride * (height + 2)];
    for (index, pixel) in bytes.chunks_exact(channels).enumerate() {
        let coverage = pixel.iter().copied().max().unwrap_or(0);
        let center = (index / width + 1) * stride + index % width + 1;
        for neighbor in [
            center,
            center - 1,
            center + 1,
            center - stride,
            center + stride,
        ] {
            outline[neighbor] = outline[neighbor].max(coverage);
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
        assert_eq!(mask, [0, 100, 200, 0, 100, 200, 200, 200, 0, 100, 200, 0]);
    }

    #[test]
    fn subpixel_coverage_produces_one_channel() {
        assert_eq!(
            expand(&[10, 20, 30, 0], 1, 1, 4),
            [0, 30, 0, 30, 30, 30, 0, 30, 0]
        );
    }
}
