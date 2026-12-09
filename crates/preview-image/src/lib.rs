//! Sandboxed Glycin image loader, lossless metadata scrubber, cutout helper,
//! and non-destructive GEGL edit pipeline.

pub mod collage;
pub mod cutout;
pub mod graph;
pub mod magic_wand;
pub mod metadata;

#[cfg(feature = "gegl-c")]
pub mod gegl_ffi;

#[cfg(feature = "glycin-gtk")]
pub mod loader;

pub use collage::composite_rgba;
pub use cutout::{apply_alpha_mask, run_ephemeral_cutout};
pub use magic_wand::flood_fill_erase;
pub use graph::{EditGraph, EditOp, GeglOpSpec, GeglProp};
pub use metadata::{ImageMetadataSummary, MetadataError, inspect_image_metadata, strip_image_metadata};

#[cfg(feature = "gegl-c")]
pub use gegl_ffi::run_gegl_pipeline;

#[cfg(feature = "glycin-gtk")]
pub use loader::{ImageError, LoadedImage, load_image};
