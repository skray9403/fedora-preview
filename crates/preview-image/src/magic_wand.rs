//! Iterative BFS flood-fill magic wand for contiguous color/background erasure.

use std::collections::VecDeque;

/// Erase all pixels connected to `(start_x, start_y)` whose per-channel RGB distance
/// from the seed pixel is within `tolerance` (`0..=255`), setting their alpha to `0`.
/// Returns the number of erased pixels.
pub fn flood_fill_erase(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    start_x: u32,
    start_y: u32,
    tolerance: u8,
) -> usize {
    if start_x >= width || start_y >= height || width == 0 || height == 0 {
        return 0;
    }
    let w = width as usize;
    let h = height as usize;
    if rgba.len() < w * h * 4 {
        return 0;
    }

    let seed_idx = ((start_y as usize) * w + (start_x as usize)) * 4;
    let sr = i16::from(rgba[seed_idx]);
    let sg = i16::from(rgba[seed_idx + 1]);
    let sb = i16::from(rgba[seed_idx + 2]);
    let tol = i16::from(tolerance);

    let mut visited = vec![false; w * h];
    let mut queue = VecDeque::new();
    let start_pos = (start_y as usize) * w + (start_x as usize);
    visited[start_pos] = true;
    queue.push_back((start_x as usize, start_y as usize));

    let mut erased = 0usize;
    while let Some((x, y)) = queue.pop_front() {
        let px_i = (y * w + x) * 4;
        let dr = (i16::from(rgba[px_i]) - sr).abs();
        let dg = (i16::from(rgba[px_i + 1]) - sg).abs();
        let db = (i16::from(rgba[px_i + 2]) - sb).abs();
        if dr.max(dg).max(db) > tol {
            continue;
        }

        rgba[px_i + 3] = 0;
        erased += 1;

        for (nx, ny) in [
            (x.wrapping_sub(1), y),
            (x + 1, y),
            (x, y.wrapping_sub(1)),
            (x, y + 1),
        ] {
            if nx < w && ny < h {
                let npos = ny * w + nx;
                if !visited[npos] {
                    visited[npos] = true;
                    queue.push_back((nx, ny));
                }
            }
        }
    }

    erased
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erases_contiguous_background_without_crossing_border() {
        // 3x3 image: white border around a black center pixel
        let mut img = vec![
            255, 255, 255, 255,  255, 255, 255, 255,  255, 255, 255, 255,
            255, 255, 255, 255,    0,   0,   0, 255,  255, 255, 255, 255,
            255, 255, 255, 255,  255, 255, 255, 255,  255, 255, 255, 255,
        ];
        let erased = flood_fill_erase(&mut img, 3, 3, 0, 0, 10);
        assert_eq!(erased, 8);
        // Center black pixel stays opaque
        assert_eq!(img[(4 * 4) + 3], 255);
        // Corner white pixel became transparent
        assert_eq!(img[3], 0);
    }
}
