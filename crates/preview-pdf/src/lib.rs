//! Poppler-backed PDF document renderer with bounded LRU `gdk4::Texture` caching,
//! hue-preserving dark-mode luminance inversion, and `lopdf` structural editing.

pub mod cache;
pub mod dark_mode;
pub mod editor;

#[cfg(feature = "gtk-poppler")]
pub mod renderer;

pub use cache::{PageCache, PageKey};
pub use dark_mode::invert_luminance_bgra_premul;
pub use editor::{
    EditError, RedactionRect, embed_rgba_image_on_page, extract_pages, merge_pdfs, redact_text_regions,
    strip_annotations_and_links, PdfMetadata, read_pdf_metadata, scrub_pdf_metadata,
};

#[cfg(feature = "gtk-poppler")]
pub use renderer::{DEFAULT_MAX_BYTES, DEFAULT_MAX_PAGES, PdfDocument, PdfError};
