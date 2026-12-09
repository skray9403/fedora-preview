//! Lossless image metadata inspection and GPS/EXIF/XMP scrubbing for JPEG and PNG
//! without re-encoding pixel data.

use std::fmt;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageMetadataSummary {
    pub format: &'static str,
    pub has_exif: bool,
    pub has_gps: bool,
    pub has_xmp: bool,
    pub metadata_bytes: usize,
}

#[derive(Debug)]
pub enum MetadataError {
    Io(std::io::Error),
    UnsupportedFormat,
    Malformed(&'static str),
}

impl fmt::Display for MetadataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::UnsupportedFormat => write!(f, "lossless metadata scrubbing supports JPEG and PNG"),
            Self::Malformed(m) => write!(f, "malformed image container: {m}"),
        }
    }
}

impl std::error::Error for MetadataError {}

impl From<std::io::Error> for MetadataError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// Inspect metadata segments in a JPEG or PNG file on disk.
pub fn inspect_image_metadata(path: &Path) -> Result<ImageMetadataSummary, MetadataError> {
    let bytes = fs::read(path)?;
    inspect_bytes(&bytes)
}

/// Strip EXIF, GPS, XMP, and comment segments losslessly from a JPEG or PNG file.
pub fn strip_image_metadata(src: &Path, dst: &Path) -> Result<usize, MetadataError> {
    let bytes = fs::read(src)?;
    let (cleaned, removed) = strip_bytes(&bytes)?;
    fs::write(dst, cleaned)?;
    Ok(removed)
}

pub fn inspect_bytes(data: &[u8]) -> Result<ImageMetadataSummary, MetadataError> {
    if data.starts_with(&[0xFF, 0xD8]) {
        inspect_jpeg(data)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        inspect_png(data)
    } else {
        Err(MetadataError::UnsupportedFormat)
    }
}

pub fn strip_bytes(data: &[u8]) -> Result<(Vec<u8>, usize), MetadataError> {
    if data.starts_with(&[0xFF, 0xD8]) {
        strip_jpeg(data)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        strip_png(data)
    } else {
        Err(MetadataError::UnsupportedFormat)
    }
}

fn inspect_jpeg(data: &[u8]) -> Result<ImageMetadataSummary, MetadataError> {
    let mut sum = ImageMetadataSummary {
        format: "JPEG",
        ..Default::default()
    };
    let mut i = 2usize;
    while i + 1 < data.len() {
        if data[i] != 0xFF {
            return Err(MetadataError::Malformed("expected JPEG marker"));
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        // Standalone markers (SOI/EOI/RSTn) or Start of Scan (SOS) stop header scan.
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            continue;
        }
        if i + 2 > data.len() {
            return Err(MetadataError::Malformed("truncated JPEG segment length"));
        }
        let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > data.len() {
            return Err(MetadataError::Malformed("invalid JPEG segment length"));
        }
        let payload = &data[i + 2..i + seg_len];
        if marker == 0xE1 {
            if payload.starts_with(b"Exif\0\0") {
                sum.has_exif = true;
                sum.metadata_bytes += seg_len + 2;
                if tiff_contains_gps_ifd(&payload[6..]) {
                    sum.has_gps = true;
                }
            } else if payload.starts_with(b"http://ns.adobe.com/xap/1.0/\0") {
                sum.has_xmp = true;
                sum.metadata_bytes += seg_len + 2;
            }
        } else if marker == 0xED || marker == 0xFE {
            sum.metadata_bytes += seg_len + 2;
        }
        i += seg_len;
    }
    Ok(sum)
}

fn strip_jpeg(data: &[u8]) -> Result<(Vec<u8>, usize), MetadataError> {
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..2]);
    let mut removed = 0usize;
    let mut i = 2usize;
    while i + 1 < data.len() {
        if data[i] != 0xFF {
            return Err(MetadataError::Malformed("expected JPEG marker"));
        }
        let marker_start = i;
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        if marker == 0xDA || marker == 0xD9 {
            out.extend_from_slice(&data[marker_start..]);
            break;
        }
        if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            out.extend_from_slice(&data[marker_start..i]);
            continue;
        }
        if i + 2 > data.len() {
            return Err(MetadataError::Malformed("truncated JPEG segment"));
        }
        let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > data.len() {
            return Err(MetadataError::Malformed("invalid JPEG segment length"));
        }
        let seg_end = i + seg_len;
        // Drop APP1 (EXIF/XMP), APP13 (IPTC/Photoshop), and COM (comments).
        if matches!(marker, 0xE1 | 0xED | 0xFE) {
            removed += seg_end - marker_start;
        } else {
            out.extend_from_slice(&data[marker_start..seg_end]);
        }
        i = seg_end;
    }
    Ok((out, removed))
}

fn tiff_contains_gps_ifd(tiff: &[u8]) -> bool {
    if tiff.len() < 8 {
        return false;
    }
    let le = match &tiff[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return false,
    };
    let read_u16 = |b: &[u8]| -> u16 {
        if le {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        }
    };
    let read_u32 = |b: &[u8]| -> u32 {
        if le {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        }
    };
    let ifd0_off = read_u32(&tiff[4..8]) as usize;
    if ifd0_off + 2 > tiff.len() {
        return false;
    }
    let count = read_u16(&tiff[ifd0_off..ifd0_off + 2]) as usize;
    for idx in 0..count {
        let entry = ifd0_off + 2 + idx * 12;
        if entry + 12 > tiff.len() {
            break;
        }
        if read_u16(&tiff[entry..entry + 2]) == 0x8825 {
            return true;
        }
    }
    false
}

fn inspect_png(data: &[u8]) -> Result<ImageMetadataSummary, MetadataError> {
    let mut sum = ImageMetadataSummary {
        format: "PNG",
        ..Default::default()
    };
    let mut i = 8usize;
    while i + 12 <= data.len() {
        let len = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
        let ctype = &data[i + 4..i + 8];
        let total = 12usize.saturating_add(len);
        if i + total > data.len() {
            return Err(MetadataError::Malformed("truncated PNG chunk"));
        }
        let payload = &data[i + 8..i + 8 + len];
        if ctype == b"eXIf" {
            sum.has_exif = true;
            sum.metadata_bytes += total;
            if tiff_contains_gps_ifd(payload) {
                sum.has_gps = true;
            }
        } else if ctype == b"iTXt" || ctype == b"tEXt" || ctype == b"zTXt" {
            sum.metadata_bytes += total;
            if payload.windows(3).any(|w| w == b"xmp" || w == b"XMP") {
                sum.has_xmp = true;
            }
        }
        i += total;
        if ctype == b"IEND" {
            break;
        }
    }
    Ok(sum)
}

fn strip_png(data: &[u8]) -> Result<(Vec<u8>, usize), MetadataError> {
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..8]);
    let mut removed = 0usize;
    let mut i = 8usize;
    while i + 12 <= data.len() {
        let len = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
        let ctype = &data[i + 4..i + 8];
        let total = 12usize.saturating_add(len);
        if i + total > data.len() {
            return Err(MetadataError::Malformed("truncated PNG chunk"));
        }
        if matches!(ctype, b"eXIf" | b"tEXt" | b"iTXt" | b"zTXt" | b"tIME") {
            removed += total;
        } else {
            out.extend_from_slice(&data[i..i + total]);
        }
        i += total;
        if ctype == b"IEND" {
            break;
        }
    }
    Ok((out, removed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_and_strips_jpeg_exif_with_gps() {
        // Minimal TIFF header + IFD0 with 1 entry: GPSInfoIFDPointer (0x8825)
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II*\0");
        tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset = 8
        tiff.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
        tiff.extend_from_slice(&0x8825u16.to_le_bytes()); // GPS tag
        tiff.extend_from_slice(&4u16.to_le_bytes()); // LONG
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());

        let mut app1 = Vec::from(&b"Exif\0\0"[..]);
        app1.extend_from_slice(&tiff);
        let seg_len = (app1.len() + 2) as u16;

        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        jpeg.extend_from_slice(&seg_len.to_be_bytes());
        jpeg.extend_from_slice(&app1);
        jpeg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x02, 0xFF, 0xD9]);

        let info = inspect_bytes(&jpeg).unwrap();
        assert!(info.has_exif);
        assert!(info.has_gps);

        let (clean, removed) = strip_bytes(&jpeg).unwrap();
        assert!(removed > 0);
        let after = inspect_bytes(&clean).unwrap();
        assert!(!after.has_exif);
        assert!(!after.has_gps);
    }

    #[test]
    fn detects_and_strips_png_exif_and_text_chunks() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        // Dummy eXIf chunk (len=4)
        png.extend_from_slice(&4u32.to_be_bytes());
        png.extend_from_slice(b"eXIf");
        png.extend_from_slice(b"II*\0");
        png.extend_from_slice(&[0, 0, 0, 0]); // CRC
        // IEND chunk (len=0)
        png.extend_from_slice(&0u32.to_be_bytes());
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&[0, 0, 0, 0]);

        let info = inspect_bytes(&png).unwrap();
        assert!(info.has_exif);
        let (clean, removed) = strip_bytes(&png).unwrap();
        assert_eq!(removed, 16);
        assert!(!inspect_bytes(&clean).unwrap().has_exif);
    }
}
