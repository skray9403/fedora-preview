//! Non-destructive edit graph representing image adjustments as lightweight operation
//! nodes (mirroring Core Image recipes / GEGL DAGs) without duplicating pixel buffers.

/// A single non-destructive image operation.
#[derive(Debug, Clone, PartialEq)]
pub enum EditOp {
    /// Exposure shift in EV stops (e.g., `-2.0..=2.0`, 0.0 = identity).
    Exposure { ev: f32 },
    /// Contrast multiplier (`1.0` = identity, `0.0` = flat gray, `2.0` = high contrast).
    Contrast { factor: f32 },
    /// Color saturation multiplier (`1.0` = identity, `0.0` = grayscale).
    Saturation { factor: f32 },
    /// Axis-aligned pixel crop.
    Crop {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
    /// Lossless 90-degree clockwise rotation steps (`1..=3`).
    Rotate90 { quarter_turns: u8 },
    /// Target output pixel dimensions.
    Resize { width: u32, height: u32 },
}

/// Property value serialized for a GEGL operation node.
#[derive(Debug, Clone, PartialEq)]
pub enum GeglProp {
    F64(f64),
    I32(i32),
}

/// Concrete GEGL operation node specification derived from an [`EditOp`].
#[derive(Debug, Clone, PartialEq)]
pub struct GeglOpSpec {
    pub operation: &'static str,
    pub properties: Vec<(&'static str, GeglProp)>,
}

/// Lightweight non-destructive edit graph with undo/redo history.
#[derive(Debug, Default, Clone)]
pub struct EditGraph {
    ops: Vec<EditOp>,
    redo_stack: Vec<EditOp>,
}

impl EditGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ops(&self) -> &[EditOp] {
        &self.ops
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Append a new operation and clear any redo branch.
    pub fn push(&mut self, op: EditOp) {
        self.ops.push(op);
        self.redo_stack.clear();
    }

    /// Pop the most recent operation onto the redo stack.
    pub fn undo(&mut self) -> Option<EditOp> {
        let op = self.ops.pop()?;
        self.redo_stack.push(op.clone());
        Some(op)
    }

    /// Re-apply the most recently undone operation.
    pub fn redo(&mut self) -> Option<EditOp> {
        let op = self.redo_stack.pop()?;
        self.ops.push(op.clone());
        Some(op)
    }

    pub fn clear(&mut self) {
        self.ops.clear();
        self.redo_stack.clear();
    }

    /// Compile the current edit graph into ordered GEGL operation node specs.
    pub fn to_gegl_chain(&self) -> Vec<GeglOpSpec> {
        self.ops
            .iter()
            .filter_map(|op| match *op {
                EditOp::Exposure { ev } => Some(GeglOpSpec {
                    operation: "gegl:exposure",
                    properties: vec![("exposure", GeglProp::F64(f64::from(ev)))],
                }),
                EditOp::Contrast { factor } => Some(GeglOpSpec {
                    operation: "gegl:brightness-contrast",
                    properties: vec![("contrast", GeglProp::F64(f64::from(factor)))],
                }),
                EditOp::Saturation { factor } => Some(GeglOpSpec {
                    operation: "gegl:saturation",
                    properties: vec![("scale", GeglProp::F64(f64::from(factor)))],
                }),
                EditOp::Crop {
                    x,
                    y,
                    width,
                    height,
                } => Some(GeglOpSpec {
                    operation: "gegl:crop",
                    properties: vec![
                        ("x", GeglProp::F64(f64::from(x))),
                        ("y", GeglProp::F64(f64::from(y))),
                        ("width", GeglProp::F64(f64::from(width))),
                        ("height", GeglProp::F64(f64::from(height))),
                    ],
                }),
                EditOp::Rotate90 { quarter_turns } => {
                    let turns = quarter_turns % 4;
                    if turns == 0 {
                        None
                    } else {
                        Some(GeglOpSpec {
                            operation: "gegl:rotate",
                            properties: vec![("degrees", GeglProp::F64(f64::from(turns) * 90.0))],
                        })
                    }
                }
                EditOp::Resize { width, height } => Some(GeglOpSpec {
                    operation: "gegl:scale-size",
                    properties: vec![
                        ("x", GeglProp::F64(f64::from(width))),
                        ("y", GeglProp::F64(f64::from(height))),
                    ],
                }),
            })
            .collect()
    }

    /// Fast single-pass CPU preview evaluator for color ops (`Exposure`, `Contrast`,
    /// `Saturation`) on straight RGBA8 pixels—useful for live slider scrubbing or
    /// headless unit tests without allocating intermediate buffers.
    pub fn apply_color_ops_rgba8(&self, pixels: &mut [u8]) {
        for px in pixels.chunks_exact_mut(4) {
            let mut r = f32::from(px[0]) / 255.0;
            let mut g = f32::from(px[1]) / 255.0;
            let mut b = f32::from(px[2]) / 255.0;

            for op in &self.ops {
                match *op {
                    EditOp::Exposure { ev } => {
                        let gain = 2.0_f32.powf(ev);
                        r = (r * gain).clamp(0.0, 1.0);
                        g = (g * gain).clamp(0.0, 1.0);
                        b = (b * gain).clamp(0.0, 1.0);
                    }
                    EditOp::Contrast { factor } => {
                        r = ((r - 0.5) * factor + 0.5).clamp(0.0, 1.0);
                        g = ((g - 0.5) * factor + 0.5).clamp(0.0, 1.0);
                        b = ((b - 0.5) * factor + 0.5).clamp(0.0, 1.0);
                    }
                    EditOp::Saturation { factor } => {
                        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                        r = (luma + (r - luma) * factor).clamp(0.0, 1.0);
                        g = (luma + (g - luma) * factor).clamp(0.0, 1.0);
                        b = (luma + (b - luma) * factor).clamp(0.0, 1.0);
                    }
                    EditOp::Crop { .. } | EditOp::Rotate90 { .. } | EditOp::Resize { .. } => {}
                }
            }

            px[0] = (r * 255.0).round() as u8;
            px[1] = (g * 255.0).round() as u8;
            px[2] = (b * 255.0).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_and_gegl_serialization() {
        let mut graph = EditGraph::new();
        graph.push(EditOp::Exposure { ev: 1.0 });
        graph.push(EditOp::Saturation { factor: 0.0 });
        graph.push(EditOp::Rotate90 { quarter_turns: 4 }); // no-op rotation

        let chain = graph.to_gegl_chain();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].operation, "gegl:exposure");
        assert_eq!(chain[1].operation, "gegl:saturation");

        assert!(graph.undo().is_some()); // pops Rotate90
        assert!(graph.undo().is_some()); // pops Saturation
        assert_eq!(graph.ops().len(), 1);
        assert!(graph.redo().is_some()); // restores Saturation
        assert_eq!(graph.ops().len(), 2);
    }

    #[test]
    fn cpu_preview_evaluates_exposure_and_desaturation() {
        let mut graph = EditGraph::new();
        graph.push(EditOp::Exposure { ev: 1.0 }); // 2x brightness
        graph.push(EditOp::Saturation { factor: 0.0 }); // grayscale

        let mut pixel = [100u8, 50, 20, 255];
        graph.apply_color_ops_rgba8(&mut pixel);

        // Grayscale -> R == G == B, alpha untouched, brighter than original luma.
        assert_eq!(pixel[0], pixel[1]);
        assert_eq!(pixel[1], pixel[2]);
        assert_eq!(pixel[3], 255);
        assert!(pixel[0] > 100);
    }
}
