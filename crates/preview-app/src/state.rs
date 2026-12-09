//! Mode detection, coordinate mapping, and shared pure-Rust document state helpers.

use std::path::{Path, PathBuf};

use preview_pdf::RedactionRect;

/// Active document mode selected from the opened file's extension/MIME type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentKind {
    Pdf,
    Image,
    Model3D,
}

/// Widget-space selection rectangle (origin at top-left of the `DrawingArea`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WidgetRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Detect whether `path` should open in PDF mode or Image mode.
pub fn detect_kind(path: &Path) -> Option<DocumentKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => Some(DocumentKind::Pdf),
        "png" | "jpg" | "jpeg" | "webp" | "avif" | "heic" | "heif" | "tif" | "tiff" | "bmp"
        | "gif" | "svg" | "psd" | "jxl" => Some(DocumentKind::Image),
        "obj" | "stl" | "gltf" | "glb" | "ply" | "usd" | "usdz" => Some(DocumentKind::Model3D),
        _ => None,
    }
}

/// Suggest a default exported filename in the same directory when saving an edited image.
pub fn default_export_path(src: &Path) -> PathBuf {
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("exported");
    let ext = src.extension().and_then(|s| s.to_str()).unwrap_or("png");
    src.with_file_name(format!("{stem}-edited.{ext}"))
}

/// Convert a widget-space rectangle inside a `gtk::Picture` (`ContentFit::Contain`)
/// into PDF user-space points (origin at bottom-left of the page).
pub fn widget_rect_to_pdf_rect(
    rect: WidgetRect,
    widget_w: f64,
    widget_h: f64,
    page_pt_w: f64,
    page_pt_h: f64,
    page_number: u32,
) -> Option<RedactionRect> {
    if widget_w <= 0.0 || widget_h <= 0.0 || page_pt_w <= 0.0 || page_pt_h <= 0.0 {
        return None;
    }

    // Compute the aspect-fitted page box inside the widget.
    let scale = (widget_w / page_pt_w).min(widget_h / page_pt_h);
    let draw_w = page_pt_w * scale;
    let draw_h = page_pt_h * scale;
    let off_x = (widget_w - draw_w) * 0.5;
    let off_y = (widget_h - draw_h) * 0.5;

    let x0 = ((rect.x - off_x) / scale).clamp(0.0, page_pt_w);
    let x1 = ((rect.x + rect.width - off_x) / scale).clamp(0.0, page_pt_w);
    let top_y0 = ((rect.y - off_y) / scale).clamp(0.0, page_pt_h);
    let top_y1 = ((rect.y + rect.height - off_y) / scale).clamp(0.0, page_pt_h);

    let pdf_w = (x1 - x0).abs();
    let pdf_h = (top_y1 - top_y0).abs();
    if pdf_w < 1.0 || pdf_h < 1.0 {
        return None;
    }

    // Flip Y from top-down widget space to bottom-up PDF user space.
    let pdf_x = x0.min(x1) as f32;
    let pdf_y = (page_pt_h - top_y0.max(top_y1)) as f32;

    Some(RedactionRect {
        page_number,
        x: pdf_x,
        y: pdf_y,
        width: pdf_w as f32,
        height: pdf_h as f32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_pdf_and_image_extensions() {
        assert_eq!(detect_kind(Path::new("report.PDF")), Some(DocumentKind::Pdf));
        assert_eq!(detect_kind(Path::new("photo.heic")), Some(DocumentKind::Image));
        assert_eq!(detect_kind(Path::new("layer.psd")), Some(DocumentKind::Image));
        assert_eq!(detect_kind(Path::new("chair.obj")), Some(DocumentKind::Model3D));
        assert_eq!(detect_kind(Path::new("notes.txt")), None);
    }

    #[test]
    fn builds_default_export_path() {
        assert_eq!(
            default_export_path(Path::new("/tmp/shot.png")),
            PathBuf::from("/tmp/shot-edited.png")
        );
    }

    #[test]
    fn maps_widget_rect_with_letterboxing_to_bottom_up_pdf_points() {
        // 600x800 page centered inside 1000x800 widget -> scale=1.0, off_x=200, off_y=0.
        let r = widget_rect_to_pdf_rect(
            WidgetRect {
                x: 250.0,
                y: 100.0,
                width: 120.0,
                height: 40.0,
            },
            1000.0,
            800.0,
            600.0,
            800.0,
            1,
        )
        .unwrap();

        assert_eq!(r.page_number, 1);
        assert!((r.x - 50.0).abs() < 1e-3);
        // top_y1 = 140 from top -> 800 - 140 = 660 from bottom.
        assert!((r.y - 660.0).abs() < 1e-3);
        assert!((r.width - 120.0).abs() < 1e-3);
        assert!((r.height - 40.0).abs() < 1e-3);
    }
}
