use core::ops::Range;

// MADCTL.MV exchanges the axes in landscape. Panel scrolling would move
// text sideways. Compare before copying to avoid sending blank margins
// and unchanged lines over SPI. Multiple scrolls can precede one sync.
pub(super) fn scroll_rows(
    buffer: &mut [u16],
    moved: &mut [Range<usize>],
    stride: usize,
    width: usize,
    height: usize,
    lines: usize,
) {
    for (y, span) in moved.iter_mut().take(height - lines).enumerate() {
        let (before, after) = buffer.split_at_mut((y + lines) * stride);
        let dst = &mut before[y * stride..y * stride + width];
        let src = &after[..width];
        let mut diff = dst.iter().zip(src).enumerate().filter(|(_, (a, b))| a != b);
        let Some((left, _)) = diff.next() else {
            continue;
        };
        let right = diff.next_back().map_or(left + 1, |(x, _)| x + 1);
        dst[left..right].copy_from_slice(&src[left..right]);
        if span.start == span.end {
            *span = left..right;
        } else {
            span.start = span.start.min(left);
            span.end = span.end.max(right);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_accumulates_damage_and_preserves_margins() {
        let mut pixels = [0, 0, 0, 9, 1, 0, 0, 8, 1, 0, 2, 7, 1, 0, 2, 6, 5, 5, 5, 5];
        let mut moved = [const { 0..0 }; 5];
        scroll_rows(&mut pixels, &mut moved, 4, 3, 4, 1);
        assert_eq!(moved, [0..1, 2..3, 0..0, 0..0, 0..0]);
        pixels[12..15].fill(0);
        scroll_rows(&mut pixels, &mut moved, 4, 3, 4, 1);
        assert_eq!(moved, [0..3, 2..3, 0..3, 0..0, 0..0]);
        assert_eq!(
            pixels,
            [1, 0, 2, 9, 1, 0, 2, 8, 0, 0, 0, 7, 0, 0, 0, 6, 5, 5, 5, 5]
        );
    }
}
