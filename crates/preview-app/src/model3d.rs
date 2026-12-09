//! Lightweight on-demand 3D mesh loader (Wavefront OBJ) and orbit camera state
//! for the lazy `gtk4::GLArea` viewport.

use std::fs;
use std::path::Path;

/// Normalized triangle mesh centered at the origin within `[-1.0, 1.0]`.
#[derive(Debug, Clone, Default)]
pub struct Mesh3D {
    /// Flat `[x, y, z, ...]` vertex positions.
    pub positions: Vec<f32>,
    /// Triangle vertex indices.
    pub indices: Vec<u32>,
}

/// Interactive orbit camera parameters.
#[derive(Debug, Clone, Copy)]
pub struct OrbitCamera {
    pub yaw_rad: f32,
    pub pitch_rad: f32,
    pub distance: f32,
    pub lit_shading: bool,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            yaw_rad: 0.6,
            pitch_rad: 0.35,
            distance: 2.6,
            lit_shading: true,
        }
    }
}

impl OrbitCamera {
    pub fn orbit(&mut self, dx: f64, dy: f64) {
        self.yaw_rad += (dx as f32) * 0.01;
        self.pitch_rad = (self.pitch_rad + (dy as f32) * 0.01).clamp(-1.45, 1.45);
    }

    pub fn zoom(&mut self, delta_y: f64) {
        self.distance = (self.distance + (delta_y as f32) * 0.2).clamp(0.8, 12.0);
    }

    /// Project a 3D vertex `(x, y, z)` into 2D normalized device space `[-1, 1]`
    /// with simple perspective and Lambertian face-dot lighting.
    pub fn project_point(&self, p: [f32; 3], aspect: f32) -> (f32, f32, f32) {
        let (sy, cy) = self.yaw_rad.sin_cos();
        let (sp, cp) = self.pitch_rad.sin_cos();

        // Yaw around Y
        let x1 = p[0] * cy + p[2] * sy;
        let z1 = -p[0] * sy + p[2] * cy;
        let y1 = p[1];

        // Pitch around X
        let y2 = y1 * cp - z1 * sp;
        let z2 = y1 * sp + z1 * cp;

        let depth = (self.distance - z2).max(0.2);
        let fov_scale = 1.6 / depth;
        ((x1 * fov_scale) / aspect.max(0.1), y2 * fov_scale, depth)
    }
}

/// Load a Wavefront `.obj` file and normalize it to fit inside a unit sphere.
pub fn load_obj_mesh(path: &Path) -> Result<Mesh3D, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("failed to read 3D file: {e}"))?;
    parse_obj_str(&text)
}

pub fn parse_obj_str(text: &str) -> Result<Mesh3D, String> {
    let mut positions = Vec::new();
    let mut indices = Vec::new();

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        match parts.next() {
            Some("v") => {
                let x: f32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let y: f32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                let z: f32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                positions.extend_from_slice(&[x, y, z]);
            }
            Some("f") => {
                let face_verts: Vec<u32> = parts
                    .filter_map(|tok| tok.split('/').next()?.parse::<u32>().ok())
                    .filter(|&i| i >= 1)
                    .map(|i| i - 1)
                    .collect();
                // Fan-triangulate n-gons
                for w in 1..face_verts.len().saturating_sub(1) {
                    indices.push(face_verts[0]);
                    indices.push(face_verts[w]);
                    indices.push(face_verts[w + 1]);
                }
            }
            _ => {}
        }
    }

    if positions.is_empty() {
        return Err("OBJ file contains no vertices".to_string());
    }

    normalize_positions(&mut positions);
    Ok(Mesh3D { positions, indices })
}

fn normalize_positions(positions: &mut [f32]) {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for v in positions.chunks_exact(3) {
        for i in 0..3 {
            min[i] = min[i].min(v[i]);
            max[i] = max[i].max(v[i]);
        }
    }
    let center = [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ];
    let extent = (max[0] - min[0])
        .max(max[1] - min[1])
        .max(max[2] - min[2])
        .max(1e-6);
    let scale = 1.6 / extent;
    for v in positions.chunks_exact_mut(3) {
        for i in 0..3 {
            v[i] = (v[i] - center[i]) * scale;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_normalizes_obj_quad_into_triangles() {
        let obj = "
        v 0 0 0
        v 4 0 0
        v 4 4 0
        v 0 4 0
        f 1 2 3 4
        ";
        let mesh = parse_obj_str(obj).unwrap();
        assert_eq!(mesh.positions.len(), 12);
        assert_eq!(mesh.indices, vec![0, 1, 2, 0, 2, 3]);
        // Centered at origin, max coordinate <= 0.85
        assert!(mesh.positions.iter().all(|&v| v.abs() <= 0.85));
    }
}
