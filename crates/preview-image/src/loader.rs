//! Sandboxed image decoding and metadata extraction via `glycin` (`bubblewrap` + `seccomp`).

use std::fmt;
use std::path::Path;

use gdk4::Texture;

#[derive(Debug)]
pub enum ImageError {
    Load(String),
    Decode(String),
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(msg) => write!(f, "failed to load image: {msg}"),
            Self::Decode(msg) => write!(f, "failed to decode image frame: {msg}"),
        }
    }
}

impl std::error::Error for ImageError {}

/// Decoded image frame and core metadata returned by a sandboxed Glycin loader.
pub struct LoadedImage {
    pub texture: Texture,
    pub width: u32,
    pub height: u32,
    pub mime_type: String,
    pub format_name: Option<String>,
}

/// Decode `path` inside a short-lived sandboxed Glycin loader process and return a
/// GPU-ready `gdk4::Texture` along with image dimensions and format info.
pub async fn load_image(path: &Path) -> Result<LoadedImage, ImageError> {
    let file = gio::File::for_path(path);
    let mut image = glycin::Loader::new(file)
        .load()
        .await
        .map_err(|e| ImageError::Load(e.to_string()))?;

    let details = image.details();
    let mime_type = image.mime_type().to_string();
    let format_name = details.info_format_name().map(str::to_owned);

    let frame = image
        .next_frame()
        .await
        .map_err(|e| ImageError::Decode(e.to_string()))?;

    let width = frame.width();
    let height = frame.height();
    let texture = frame.texture();

    Ok(LoadedImage {
        texture,
        width,
        height,
        mime_type,
        format_name,
    })
}
