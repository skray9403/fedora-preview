//! Ephemeral ONNX Runtime worker for on-demand subject cutout / background removal.
//! Reads `[width: u32 LE][height: u32 LE][RGBA8]` from stdin, runs a standard
//! `[1, 3, H, W]` saliency/matting model (e.g. RMBG-1.4 / U2-Net), writes `W*H`
//! 8-bit alpha bytes to stdout, and exits immediately to return all RAM to the OS.

use std::env;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process;

use ndarray::Array4;
use ort::session::Session;
use ort::value::TensorRef;

fn main() {
    if let Err(err) = run() {
        eprintln!("preview-ml-worker: {err}");
        process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let model_path = env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or_else(|| "usage: preview-ml-worker <model.onnx>".to_string())?;

    let mut stdin = io::stdin().lock();
    let mut header = [0u8; 8];
    stdin
        .read_exact(&mut header)
        .map_err(|e| format!("failed to read header: {e}"))?;
    let width = u32::from_le_bytes(header[0..4].try_into().unwrap()) as usize;
    let height = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
    if width == 0 || height == 0 {
        return Err("invalid image dimensions".to_string());
    }

    let mut rgba = vec![0u8; width * height * 4];
    stdin
        .read_exact(&mut rgba)
        .map_err(|e| format!("failed to read RGBA payload: {e}"))?;

    // Resize input bilinearly to 320x320 normalized NCHW float32 tensor.
    const NET_SIZE: usize = 320;
    let mut input = Array4::<f32>::zeros((1, 3, NET_SIZE, NET_SIZE));
    for ny in 0..NET_SIZE {
        let sy = (ny * height) / NET_SIZE;
        for nx in 0..NET_SIZE {
            let sx = (nx * width) / NET_SIZE;
            let idx = (sy * width + sx) * 4;
            input[[0, 0, ny, nx]] = (f32::from(rgba[idx]) / 255.0) - 0.5;
            input[[0, 1, ny, nx]] = (f32::from(rgba[idx + 1]) / 255.0) - 0.5;
            input[[0, 2, ny, nx]] = (f32::from(rgba[idx + 2]) / 255.0) - 0.5;
        }
    }

    let env = ort::init()
        .with_name("preview-ml-worker")
        .build()
        .map_err(|e| format!("ort environment error: {e}"))?;
    let mut session = Session::builder(&env)
        .map_err(|e| format!("ort builder error: {e}"))?
        .commit_from_file(&model_path)
        .map_err(|e| format!("failed to load ONNX model {}: {e}", model_path.display()))?;

    let tensor = TensorRef::from_array_view(input.view())
        .map_err(|e| format!("tensor view error: {e}"))?;
    let outputs = session
        .run(ort::inputs![tensor])
        .map_err(|e| format!("inference error: {e}"))?;

    let (_, out_data) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|e| format!("output tensor extract error: {e}"))?;

    // Normalize predicted saliency map and upsample back to original dimensions.
    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    for &v in out_data.iter().take(NET_SIZE * NET_SIZE) {
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    let span = (max_v - min_v).max(1e-6);

    let mut mask = vec![0u8; width * height];
    for y in 0..height {
        let ny = (y * NET_SIZE) / height;
        for x in 0..width {
            let nx = (x * NET_SIZE) / width;
            let raw = out_data[ny * NET_SIZE + nx];
            let norm = ((raw - min_v) / span).clamp(0.0, 1.0);
            mask[y * width + x] = (norm * 255.0).round() as u8;
        }
    }

    io::stdout()
        .lock()
        .write_all(&mask)
        .map_err(|e| format!("failed to write mask: {e}"))?;
    Ok(())
}
