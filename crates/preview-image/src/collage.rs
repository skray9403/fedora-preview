//! In-memory RGBA8 collage compositing for pasting clipboard cutouts onto an active image.

/// Alpha-blend `overlay` (`ow x oh` straight RGBA8) onto `canvas` (`cw x ch` straight RGBA8)
/// at top-left offset `(ox, oy)`, clamping to canvas bounds.
pub fn composite_rgba(
    canvas: &mut [u8],
    cw: u32,
    ch: u32,
    overlay: &[u8],
    ow: u32,
    oh: u32,
    ox: i32,
    oy: i32,
) {
    for y in 0..oh as i32 {
        let dy = oy + y;
        if dy < 0 || dy >= ch as i32 {
            continue;
        }
        for x in 0..ow as i32 {
            let dx = ox + x;
            if dx < 0 || dx >= cw as i32 {
                continue;
            }
            let src_i = ((y as usize) * (ow as usize) + (x as usize)) * 4;
            let dst_i = ((dy as usize) * (cw as usize) + (dx as usize)) * 4;
            let sa = f32::from(overlay[src_i + 3]) / 255.0;
            if sa <= 0.0 {
                continue;
            }
            let inv = 1.0 - sa;
            for c in 0..3 {
                let s = f32::from(overlay[src_i + c]);
                let d = f32::from(canvas[dst_i + c]);
                canvas[dst_i + c] = (s * sa + d * inv).round().clamp(0.0, 255.0) as u8;
            }
            let da = f32::from(canvas[dst_i + 3]) / 255.0;
            canvas[dst_i + 3] = ((sa + da * inv) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composites_translucent_overlay_onto_canvas() {
        let mut canvas = vec![0, 0, 255, 255]; // 1x1 opaque blue
        let overlay = vec![255, 0, 0, 128]; // 1x1 ~50% red
        composite_rgba(&mut canvas, 1, 1, &overlay, 1, 1, 0, 0);
        assert!(canvas[0] > 120 && canvas[2] > 120);
        assert_eq!(canvas[3], 255);
    }
}
