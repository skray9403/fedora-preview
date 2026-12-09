//! Single-pass hue-preserving luminance inversion for Cairo `ARgb32` (little-endian BGRA8
//! premultiplied) buffers. Turns white paper into soft charcoal and black ink into warm
//! off-white while keeping embedded color accents readable instead of negative-inverted.

/// Target paper background luminance in dark mode (0.0..=1.0, ~#1C1C1E).
const DARK_PAPER: f32 = 0.11;
/// Target foreground ink luminance in dark mode (0.0..=1.0, ~#ECECEE).
const DARK_INK: f32 = 0.92;

/// Invert luminance in-place on a little-endian premultiplied BGRA8 pixel buffer
/// (`cairo::Format::ARgb32` on x86_64/aarch64 Linux).
pub fn invert_luminance_bgra_premul(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            continue;
        }

        let af = f32::from(a) / 255.0;
        // Un-premultiply to straight sRGB [0, 1].
        let b = (f32::from(px[0]) / 255.0 / af).clamp(0.0, 1.0);
        let g = (f32::from(px[1]) / 255.0 / af).clamp(0.0, 1.0);
        let r = (f32::from(px[2]) / 255.0 / af).clamp(0.0, 1.0);

        // Rec. 709 relative luminance.
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        // Map [0, 1] -> [DARK_INK, DARK_PAPER] so black text becomes bright ink
        // and white backgrounds become soft charcoal.
        let target_luma = DARK_INK - luma * (DARK_INK - DARK_PAPER);
        let delta = target_luma - luma;

        // Shift RGB uniformly by delta to preserve hue while inverting lightness.
        let r2 = (r + delta).clamp(0.0, 1.0);
        let g2 = (g + delta).clamp(0.0, 1.0);
        let b2 = (b + delta).clamp(0.0, 1.0);

        // Re-premultiply back into BGRA8.
        px[0] = (b2 * af * 255.0).round() as u8;
        px[1] = (g2 * af * 255.0).round() as u8;
        px[2] = (r2 * af * 255.0).round() as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_paper_becomes_dark_and_black_ink_becomes_light() {
        // Two opaque pixels: pure white (255,255,255,255) and pure black (0,0,0,255).
        let mut buf = [255, 255, 255, 255, 0, 0, 0, 255];
        invert_luminance_bgra_premul(&mut buf);

        // White paper -> dark charcoal (~28).
        assert!(buf[0] < 40 && buf[1] < 40 && buf[2] < 40 && buf[3] == 255);
        // Black ink -> bright off-white (~235).
        assert!(buf[4] > 220 && buf[5] > 220 && buf[6] > 220 && buf[7] == 255);
    }

    #[test]
    fn preserves_hue_order_for_colored_highlights() {
        // Opaque blue pixel in BGRA8: B=230, G=80, R=40, A=255.
        let mut buf = [230, 80, 40, 255];
        invert_luminance_bgra_premul(&mut buf);
        // Blue must remain the dominant channel (not flipped to yellow/orange).
        assert!(buf[0] > buf[1] && buf[1] > buf[2]);
    }
}
