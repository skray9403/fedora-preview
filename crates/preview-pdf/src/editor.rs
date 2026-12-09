//! Structural PDF operations powered by `lopdf`: page extraction/splitting,
//! document merging, annotation/link stripping, and content-stream redaction.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, ObjectId, Stream, dictionary};

#[derive(Debug)]
pub enum EditError {
    Load(String),
    Save(String),
    InvalidPage(usize),
    InvalidPdf(&'static str),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(m) => write!(f, "failed to load PDF for editing: {m}"),
            Self::Save(m) => write!(f, "failed to save edited PDF: {m}"),
            Self::InvalidPage(p) => write!(f, "invalid 1-based page number: {p}"),
            Self::InvalidPdf(m) => write!(f, "invalid PDF structure: {m}"),
        }
    }
}

impl std::error::Error for EditError {}

/// A rectangular redaction region in PDF user-space points `(x, y, width, height)`
/// on a 1-based `page_number`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RedactionRect {
    pub page_number: u32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Extract the specified 1-based `page_numbers` from `src` into a new standalone PDF at `dst`.
/// Used for drag-out single-page extraction and page reordering.
pub fn extract_pages(src: &Path, dst: &Path, page_numbers: &[u32]) -> Result<(), EditError> {
    if page_numbers.is_empty() {
        return Err(EditError::InvalidPdf("page_numbers must not be empty"));
    }

    let mut doc = Document::load(src).map_err(|e| EditError::Load(e.to_string()))?;
    let all_pages = doc.get_pages();
    for &p in page_numbers {
        if !all_pages.contains_key(&p) {
            return Err(EditError::InvalidPage(p as usize));
        }
    }

    let delete_pages: Vec<u32> = all_pages
        .keys()
        .copied()
        .filter(|p| !page_numbers.contains(p))
        .collect();
    if !delete_pages.is_empty() {
        doc.delete_pages(&delete_pages);
    }

    doc.prune_objects();
    doc.renumber_objects();
    doc.compress();
    doc.save(dst).map_err(|e| EditError::Save(e.to_string()))?;
    Ok(())
}

/// Merge `sources` in order into a single PDF at `dst`.
pub fn merge_pdfs(sources: &[&Path], dst: &Path) -> Result<(), EditError> {
    if sources.is_empty() {
        return Err(EditError::InvalidPdf("no source PDFs provided"));
    }

    let mut max_id = 1u32;
    let mut documents_pages: BTreeMap<ObjectId, Object> = BTreeMap::new();
    let mut documents_objects: BTreeMap<ObjectId, Object> = BTreeMap::new();

    for path in sources {
        let mut doc = Document::load(path).map_err(|e| EditError::Load(e.to_string()))?;
        doc.renumber_objects_with(max_id);
        max_id = doc.max_id + 1;

        for (_, object_id) in doc.get_pages() {
            if let Ok(obj) = doc.get_object(object_id) {
                documents_pages.insert(object_id, obj.clone());
            }
        }
        documents_objects.extend(doc.objects);
    }

    let mut merged = Document::with_version("1.5");
    merged.objects = documents_objects;
    merged.max_id = max_id;

    let pages_id = merged.new_object_id();
    let mut page_refs: Vec<Object> = Vec::with_capacity(documents_pages.len());

    for (page_id, obj) in documents_pages {
        if let Object::Dictionary(mut dict) = obj {
            dict.set("Parent", pages_id);
            merged.objects.insert(page_id, Object::Dictionary(dict));
            page_refs.push(Object::Reference(page_id));
        }
    }

    let pages_dict = dictionary! {
        "Type" => "Pages",
        "Count" => page_refs.len() as i64,
        "Kids" => page_refs,
    };
    merged.objects.insert(pages_id, Object::Dictionary(pages_dict));

    let catalog_id = merged.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    merged.trailer.set("Root", catalog_id);

    merged.renumber_objects();
    merged.compress();
    merged.save(dst).map_err(|e| EditError::Save(e.to_string()))?;
    Ok(())
}

/// Remove all `/Annots` (comments, highlights, clickable link annotations) from every page.
/// Returns the number of pages that had annotations stripped.
pub fn strip_annotations_and_links(src: &Path, dst: &Path) -> Result<usize, EditError> {
    let mut doc = Document::load(src).map_err(|e| EditError::Load(e.to_string()))?;
    let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
    let mut stripped_pages = 0usize;

    for page_id in pages {
        if let Ok(Object::Dictionary(dict)) = doc.get_object_mut(page_id)
            && dict.remove(b"Annots").is_some()
        {
            stripped_pages += 1;
        }
    }

    doc.prune_objects();
    doc.renumber_objects();
    doc.save(dst).map_err(|e| EditError::Save(e.to_string()))?;
    Ok(stripped_pages)
}

/// Permanently redact text operators (`Tj`, `TJ`, `'`, `"`) whose tracked text-matrix
/// position falls inside `rects`, and paint a solid black vector rectangle over each
/// redacted region so underlying text bytes are genuinely removed from the content stream.
pub fn redact_text_regions(
    src: &Path,
    dst: &Path,
    rects: &[RedactionRect],
) -> Result<usize, EditError> {
    let mut doc = Document::load(src).map_err(|e| EditError::Load(e.to_string()))?;
    let pages = doc.get_pages();
    let mut redacted_ops = 0usize;

    for (&page_num, &page_id) in &pages {
        let page_rects: Vec<RedactionRect> = rects
            .iter()
            .copied()
            .filter(|r| r.page_number == page_num)
            .collect();
        if page_rects.is_empty() {
            continue;
        }

        let raw_content = doc
            .get_page_content(page_id)
            .map_err(|e| EditError::Load(e.to_string()))?;
        let content = Content::decode(&raw_content).map_err(|e| EditError::Load(e.to_string()))?;

        let mut new_ops: Vec<Operation> = Vec::with_capacity(content.operations.len() + page_rects.len() * 4);
        let mut cursor_x = 0.0_f32;
        let mut cursor_y = 0.0_f32;

        for op in content.operations {
            match op.operator.as_str() {
                "BT" => {
                    cursor_x = 0.0;
                    cursor_y = 0.0;
                    new_ops.push(op);
                }
                "Td" | "TD" if op.operands.len() >= 2 => {
                    cursor_x += as_f32(&op.operands[0]).unwrap_or(0.0);
                    cursor_y += as_f32(&op.operands[1]).unwrap_or(0.0);
                    new_ops.push(op);
                }
                "Tm" if op.operands.len() >= 6 => {
                    cursor_x = as_f32(&op.operands[4]).unwrap_or(cursor_x);
                    cursor_y = as_f32(&op.operands[5]).unwrap_or(cursor_y);
                    new_ops.push(op);
                }
                "Tj" | "TJ" | "'" | "\"" => {
                    let hit = page_rects.iter().any(|r| {
                        cursor_x >= r.x
                            && cursor_x <= r.x + r.width
                            && cursor_y >= r.y
                            && cursor_y <= r.y + r.height
                    });
                    if hit {
                        redacted_ops += 1;
                    } else {
                        new_ops.push(op);
                    }
                }
                _ => new_ops.push(op),
            }
        }

        // Paint permanent opaque black boxes over redacted regions.
        for r in &page_rects {
            new_ops.push(Operation::new("q", vec![]));
            new_ops.push(Operation::new("0", vec![])); // unused placeholder avoided below
            new_ops.pop();
            new_ops.push(Operation::new(
                "rg",
                vec![0.0_f32.into(), 0.0_f32.into(), 0.0_f32.into()],
            ));
            new_ops.push(Operation::new(
                "re",
                vec![r.x.into(), r.y.into(), r.width.into(), r.height.into()],
            ));
            new_ops.push(Operation::new("f", vec![]));
            new_ops.push(Operation::new("Q", vec![]));
        }

        let encoded = Content { operations: new_ops }
            .encode()
            .map_err(|e| EditError::Save(e.to_string()))?;
        let stream_id = doc.add_object(Stream::new(dictionary! {}, encoded));
        if let Ok(Object::Dictionary(dict)) = doc.get_object_mut(page_id) {
            dict.set("Contents", stream_id);
        }
    }

    doc.prune_objects();
    doc.renumber_objects();
    doc.save(dst).map_err(|e| EditError::Save(e.to_string()))?;
    Ok(redacted_ops)
}

fn as_f32(obj: &Object) -> Option<f32> {
    match *obj {
        Object::Real(v) => Some(v),
        Object::Integer(v) => Some(v as f32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "preview-pdf-edit-{label}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_sample_pdf(path: &Path, text: &str, with_annot: bool) {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let resources_id = doc.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font_id },
        });
        let content = Content {
            operations: vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 12.into()]),
                Operation::new("Td", vec![100.into(), 700.into()]),
                Operation::new("Tj", vec![Object::string_literal(text)]),
                Operation::new("ET", vec![]),
            ],
        };
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
        let mut page_dict = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Contents" => content_id,
            "Resources" => resources_id,
        };
        if with_annot {
            let annot_id = doc.add_object(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Text",
                "Contents" => Object::string_literal("Private note"),
            });
            page_dict.set("Annots", vec![Object::Reference(annot_id)]);
        }
        let page_id = doc.add_object(page_dict);
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        doc.save(path).unwrap();
    }

    #[test]
    fn merge_extract_strip_and_redact_roundtrip() {
        let dir = temp_dir("ops");
        let p1 = dir.join("p1.pdf");
        let p2 = dir.join("p2.pdf");
        let merged = dir.join("merged.pdf");
        let split = dir.join("split.pdf");
        let stripped = dir.join("stripped.pdf");
        let redacted = dir.join("redacted.pdf");

        make_sample_pdf(&p1, "SECRET_SSN_1234", true);
        make_sample_pdf(&p2, "PUBLIC_PAGE_2", false);

        merge_pdfs(&[&p1, &p2], &merged).unwrap();
        assert_eq!(Document::load(&merged).unwrap().get_pages().len(), 2);

        extract_pages(&merged, &split, &[2]).unwrap();
        assert_eq!(Document::load(&split).unwrap().get_pages().len(), 1);

        let cleared = strip_annotations_and_links(&p1, &stripped).unwrap();
        assert_eq!(cleared, 1);

        let removed = redact_text_regions(
            &p1,
            &redacted,
            &[RedactionRect {
                page_number: 1,
                x: 90.0,
                y: 690.0,
                width: 150.0,
                height: 30.0,
            }],
        )
        .unwrap();
        assert_eq!(removed, 1);

        // Verify the secret text literal is physically gone from the saved PDF bytes.
        let bytes = fs::read(&redacted).unwrap();
        assert!(!bytes.windows(15).any(|w| w == b"SECRET_SSN_1234"));

        let _ = fs::remove_dir_all(&dir);
    }
}

/// Summary of PDF `/Info` dictionary fields and annotation counts for the Inspector.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PdfMetadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    pub has_xmp_metadata: bool,
    pub annotation_count: usize,
}

/// Inspect `/Info`, `/Metadata` XMP, and `/Annots` counts in `src`.
pub fn read_pdf_metadata(src: &Path) -> Result<PdfMetadata, EditError> {
    let doc = Document::load(src).map_err(|e| EditError::Load(e.to_string()))?;
    let mut meta = PdfMetadata::default();

    if let Ok(info_ref) = doc.trailer.get(b"Info").and_then(Object::as_reference)
        && let Ok(Object::Dictionary(info)) = doc.get_object(info_ref)
    {
        meta.title = read_pdf_text(info, b"Title");
        meta.author = read_pdf_text(info, b"Author");
        meta.creator = read_pdf_text(info, b"Creator");
        meta.producer = read_pdf_text(info, b"Producer");
    }

    if let Ok(root_ref) = doc.trailer.get(b"Root").and_then(Object::as_reference)
        && let Ok(Object::Dictionary(cat)) = doc.get_object(root_ref)
    {
        meta.has_xmp_metadata = cat.has(b"Metadata");
    }

    for page_id in doc.get_pages().into_values() {
        if let Ok(Object::Dictionary(dict)) = doc.get_object(page_id)
            && let Ok(Object::Array(annots)) = dict.get(b"Annots")
        {
            meta.annotation_count += annots.len();
        }
    }

    Ok(meta)
}

/// Scrub `/Info` dictionary, `/Catalog /Metadata` XMP stream, and optionally `/Annots`.
pub fn scrub_pdf_metadata(
    src: &Path,
    dst: &Path,
    strip_annotations: bool,
) -> Result<(), EditError> {
    let mut doc = Document::load(src).map_err(|e| EditError::Load(e.to_string()))?;

    doc.trailer.remove(b"Info");

    if let Ok(root_ref) = doc.trailer.get(b"Root").and_then(Object::as_reference)
        && let Ok(Object::Dictionary(cat)) = doc.get_object_mut(root_ref)
    {
        cat.remove(b"Metadata");
    }

    if strip_annotations {
        for page_id in doc.get_pages().into_values() {
            if let Ok(Object::Dictionary(dict)) = doc.get_object_mut(page_id) {
                dict.remove(b"Annots");
            }
        }
    }

    doc.prune_objects();
    doc.renumber_objects();
    doc.save(dst).map_err(|e| EditError::Save(e.to_string()))?;
    Ok(())
}

fn read_pdf_text(dict: &lopdf::Dictionary, key: &[u8]) -> Option<String> {
    match dict.get(key).ok()? {
        Object::String(bytes, _) => Some(String::from_utf8_lossy(bytes).into_owned()),
        _ => None,
    }
}

#[cfg(test)]
mod metadata_tests {
    use super::*;

    #[test]
    fn reads_and_scrubs_pdf_info_and_xmp() {
        let dir = std::env::temp_dir().join(format!("preview-pdf-meta-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("with_meta.pdf");
        let dst = dir.join("clean.pdf");

        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let xmp_id = doc.add_object(Stream::new(dictionary! {}, b"<x:xmpmeta/>".to_vec()));
        let cat_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
            "Metadata" => xmp_id,
        });
        let info_id = doc.add_object(dictionary! {
            "Author" => Object::string_literal("Alice"),
            "Creator" => Object::string_literal("SecretApp"),
        });
        doc.trailer.set("Root", cat_id);
        doc.trailer.set("Info", info_id);
        doc.save(&src).unwrap();

        let meta = read_pdf_metadata(&src).unwrap();
        assert_eq!(meta.author.as_deref(), Some("Alice"));
        assert_eq!(meta.creator.as_deref(), Some("SecretApp"));
        assert!(meta.has_xmp_metadata);

        scrub_pdf_metadata(&src, &dst, true).unwrap();
        let cleaned = read_pdf_metadata(&dst).unwrap();
        assert_eq!(cleaned.author, None);
        assert_eq!(cleaned.creator, None);
        assert!(!cleaned.has_xmp_metadata);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Embed an RGBA8 image onto `page_number` (1-based) at `(x, y)` with size
/// `(width_pt, height_pt)` in PDF user-space points, preserving alpha via `/SMask`.
#[allow(clippy::too_many_arguments)]
pub fn embed_rgba_image_on_page(
    src: &Path,
    dst: &Path,
    page_number: u32,
    x: f32,
    y: f32,
    width_pt: f32,
    height_pt: f32,
    img_w: u32,
    img_h: u32,
    rgba: &[u8],
) -> Result<(), EditError> {
    let px_count = (img_w as usize) * (img_h as usize);
    if px_count == 0 || rgba.len() != px_count * 4 {
        return Err(EditError::InvalidPdf("invalid RGBA image buffer"));
    }

    let mut doc = Document::load(src).map_err(|e| EditError::Load(e.to_string()))?;
    let pages = doc.get_pages();
    let &page_id = pages
        .get(&page_number)
        .ok_or(EditError::InvalidPage(page_number as usize))?;

    let mut rgb = Vec::with_capacity(px_count * 3);
    let mut alpha = Vec::with_capacity(px_count);
    let mut has_alpha = false;
    for px in rgba.chunks_exact(4) {
        rgb.extend_from_slice(&px[..3]);
        alpha.push(px[3]);
        if px[3] < 255 {
            has_alpha = true;
        }
    }

    let smask_id = if has_alpha {
        let id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => img_w as i64,
                "Height" => img_h as i64,
                "ColorSpace" => "DeviceGray",
                "BitsPerComponent" => 8,
            },
            alpha,
        ));
        Some(id)
    } else {
        None
    };

    let mut img_dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => img_w as i64,
        "Height" => img_h as i64,
        "ColorSpace" => "DeviceRGB",
        "BitsPerComponent" => 8,
    };
    if let Some(sm) = smask_id {
        img_dict.set("SMask", sm);
    }
    let img_id = doc.add_object(Stream::new(img_dict, rgb));

    // Register XObject under a unique name in the page's /Resources /XObject dictionary.
    let xobj_name = format!("ImPaste{}", img_id.0);
    let res_id = match doc
        .get_object(page_id)
        .and_then(Object::as_dict)
        .and_then(|d| d.get(b"Resources"))
    {
        Ok(Object::Reference(id)) => Some(*id),
        _ => None,
    };

    if let Some(rid) = res_id {
        if let Ok(Object::Dictionary(res_dict)) = doc.get_object_mut(rid) {
            if let Ok(Object::Dictionary(xobjs)) = res_dict.get_mut(b"XObject") {
                xobjs.set(xobj_name.as_bytes(), img_id);
            } else {
                res_dict.set("XObject", dictionary! { xobj_name.as_str() => img_id });
            }
        }
    } else if let Ok(Object::Dictionary(page_dict)) = doc.get_object_mut(page_id) {
        page_dict.set(
            "Resources",
            dictionary! {
                "XObject" => dictionary! { xobj_name.as_str() => img_id }
            },
        );
    }

    let mut ops = doc
        .get_page_content(page_id)
        .ok()
        .and_then(|raw| Content::decode(&raw).ok())
        .map(|c| c.operations)
        .unwrap_or_default();

    ops.push(Operation::new("q", vec![]));
    ops.push(Operation::new(
        "cm",
        vec![
            width_pt.into(),
            0.0_f32.into(),
            0.0_f32.into(),
            height_pt.into(),
            x.into(),
            y.into(),
        ],
    ));
    ops.push(Operation::new("Do", vec![Object::Name(xobj_name.into_bytes())]));
    ops.push(Operation::new("Q", vec![]));

    let encoded = Content { operations: ops }
        .encode()
        .map_err(|e| EditError::Save(e.to_string()))?;
    let stream_id = doc.add_object(Stream::new(dictionary! {}, encoded));
    if let Ok(Object::Dictionary(dict)) = doc.get_object_mut(page_id) {
        dict.set("Contents", stream_id);
    }

    doc.compress();
    doc.save(dst).map_err(|e| EditError::Save(e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod image_embed_tests {
    use super::*;

    #[test]
    fn embeds_translucent_rgba_image_onto_pdf_page() {
        let dir = std::env::temp_dir().join(format!("preview-pdf-embed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("base.pdf");
        let dst = dir.join("pasted.pdf");

        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let cat_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", cat_id);
        doc.save(&src).unwrap();

        let rgba = [255u8, 0, 0, 128, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 0];
        embed_rgba_image_on_page(&src, &dst, 1, 100.0, 200.0, 120.0, 120.0, 2, 2, &rgba).unwrap();

        let out = Document::load(&dst).unwrap();
        let p1 = out.get_pages()[&1];
        let content = Content::decode(&out.get_page_content(p1).unwrap()).unwrap();
        assert!(content.operations.iter().any(|op| op.operator == "Do"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
