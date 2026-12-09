//! Poppler-backed PDF document loader and cached `gdk4::Texture` renderer.

use std::fmt;
use std::path::Path;

use cairo::{Context, Format, ImageSurface};
use gdk4::prelude::TextureExt;
use gdk4::{MemoryFormat, MemoryTexture, Texture};
use glib::Bytes;
use poppler::Document;

use crate::cache::{PageCache, PageKey};
use crate::dark_mode::invert_luminance_bgra_premul;

/// Default cache limits: up to 7 rendered pages or 64 MiB of uncompressed RGBA textures.
pub const DEFAULT_MAX_PAGES: usize = 7;
pub const DEFAULT_MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug)]
pub enum PdfError {
    Open(String),
    PageOutOfBounds { index: usize, count: usize },
    Render(String),
}

impl fmt::Display for PdfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open(msg) => write!(f, "failed to open PDF: {msg}"),
            Self::PageOutOfBounds { index, count } => {
                write!(f, "page index {index} out of bounds (total pages: {count})")
            }
            Self::Render(msg) => write!(f, "failed to render PDF page: {msg}"),
        }
    }
}

impl std::error::Error for PdfError {}

/// Holds an open Poppler PDF document and its bounded LRU `gdk4::Texture` cache.
pub struct PdfDocument {
    doc: Document,
    cache: PageCache<PageKey, Texture>,
}

impl PdfDocument {
    /// Open a local PDF file path with default cache limits (7 pages / 64 MiB).
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self, PdfError> {
        Self::open_with_limits(path, password, DEFAULT_MAX_PAGES, DEFAULT_MAX_BYTES)
    }

    /// Open a local PDF file path with explicit LRU cache limits.
    pub fn open_with_limits(
        path: &Path,
        password: Option<&str>,
        max_pages: usize,
        max_bytes: usize,
    ) -> Result<Self, PdfError> {
        let canonical = std::fs::canonicalize(path).map_err(|e| PdfError::Open(e.to_string()))?;
        let uri = glib::filename_to_uri(&canonical, None)
            .map_err(|e| PdfError::Open(e.to_string()))?;
        let doc = Document::from_file(&uri, password)
            .map_err(|e| PdfError::Open(e.to_string()))?;

        Ok(Self {
            doc,
            cache: PageCache::new(max_pages, max_bytes),
        })
    }

    pub fn page_count(&self) -> usize {
        self.doc.n_pages().max(0) as usize
    }

    /// Return natural page dimensions in PDF points `(width, height)`.
    pub fn page_size(&self, page_index: usize) -> Result<(f64, f64), PdfError> {
        let count = self.page_count();
        let page = self
            .doc
            .page(page_index as i32)
            .ok_or(PdfError::PageOutOfBounds { index: page_index, count })?;
        Ok(page.size())
    }

    /// Render (or fetch from LRU cache) a PDF page as a GPU-ready `gdk4::Texture`.
    pub fn render_page(
        &mut self,
        page_index: usize,
        scale: f64,
        dark_mode: bool,
    ) -> Result<Texture, PdfError> {
        let key = PageKey::new(page_index, scale, dark_mode);
        if let Some(tex) = self.cache.get(&key) {
            return Ok(tex);
        }

        let texture = self.rasterize_page(page_index, scale, dark_mode)?;
        let byte_len = (texture.width() as usize) * (texture.height() as usize) * 4;
        self.cache.insert(key, texture.clone(), byte_len);
        Ok(texture)
    }

    /// Render a small thumbnail fitting inside `max_dim` pixels without evicting the
    /// main full-resolution page cache.
    pub fn render_thumbnail(&self, page_index: usize, max_dim: i32) -> Result<Texture, PdfError> {
        let (pt_w, pt_h) = self.page_size(page_index)?;
        let longest = pt_w.max(pt_h).max(1.0);
        let scale = (f64::from(max_dim.max(32)) / longest).clamp(0.05, 1.0);
        self.rasterize_page(page_index, scale, false)
    }

    fn rasterize_page(
        &self,
        page_index: usize,
        scale: f64,
        dark_mode: bool,
    ) -> Result<Texture, PdfError> {
        let count = self.page_count();
        let page = self
            .doc
            .page(page_index as i32)
            .ok_or(PdfError::PageOutOfBounds { index: page_index, count })?;

        let (pt_w, pt_h) = page.size();
        let px_w = ((pt_w * scale).ceil() as i32).max(1);
        let px_h = ((pt_h * scale).ceil() as i32).max(1);

        let surface = ImageSurface::create(Format::ARgb32, px_w, px_h)
            .map_err(|e| PdfError::Render(e.to_string()))?;

        {
            let cr = Context::new(&surface).map_err(|e| PdfError::Render(e.to_string()))?;
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().map_err(|e| PdfError::Render(e.to_string()))?;
            cr.scale(scale, scale);
            page.render(&cr);
        }

        let stride = surface.stride() as usize;
        let mut pixels = surface
            .take_data()
            .map_err(|e| PdfError::Render(e.to_string()))?
            .to_vec();

        if dark_mode {
            invert_luminance_bgra_premul(&mut pixels);
        }

        Ok(MemoryTexture::new(
            px_w,
            px_h,
            MemoryFormat::B8g8r8a8Premultiplied,
            &Bytes::from_owned(pixels),
            stride,
        )
        .into())
    }

    /// Clear all cached page textures immediately.
    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    pub fn cached_bytes(&self) -> usize {
        self.cache.bytes_used()
    }
}
