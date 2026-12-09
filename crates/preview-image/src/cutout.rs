//! Alpha-mask application and IPC framing for the ephemeral `preview-ml-worker` binary.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

/// Apply an 8-bit foreground alpha mask (`mask.len() == width * height`) in-place
/// to a straight RGBA8 buffer.
pub fn apply_alpha_mask(rgba: &mut [u8], mask: &[u8]) {
    for (px, &alpha) in rgba.chunks_exact_mut(4).zip(mask.iter()) {
        px[3] = alpha;
    }
}

/// Spawn `preview-ml-worker` ephemerally, stream `[width: u32 LE][height: u32 LE][RGBA8]`,
/// read back `width * height` alpha bytes, and let the worker exit immediately.
pub fn run_ephemeral_cutout(
    worker_bin: &Path,
    model_path: &Path,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<Vec<u8>, String> {
    let expected = (width as usize) * (height as usize);
    if rgba.len() != expected * 4 {
        return Err("RGBA buffer length mismatch".to_string());
    }

    let mut child = Command::new(worker_bin)
        .arg(model_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn preview-ml-worker: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&width.to_le_bytes())
            .and_then(|_| stdin.write_all(&height.to_le_bytes()))
            .and_then(|_| stdin.write_all(rgba))
            .map_err(|e| format!("failed to write to worker stdin: {e}"))?;
    }

    let mut mask = Vec::with_capacity(expected);
    if let Some(mut stdout) = child.stdout.take() {
        stdout
            .read_to_end(&mut mask)
            .map_err(|e| format!("failed to read worker stdout: {e}"))?;
    }

    let status = child
        .wait()
        .map_err(|e| format!("worker wait failed: {e}"))?;
    if !status.success() {
        return Err(format!("preview-ml-worker exited with {status}"));
    }
    if mask.len() != expected {
        return Err(format!(
            "unexpected mask size: got {}, expected {expected}",
            mask.len()
        ));
    }
    Ok(mask)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_alpha_mask_in_place() {
        let mut rgba = [255, 0, 0, 255, 0, 255, 0, 255];
        apply_alpha_mask(&mut rgba, &[0, 128]);
        assert_eq!(rgba[3], 0);
        assert_eq!(rgba[7], 128);
    }
}
