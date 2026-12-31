use std::{
    fs::{self, File},
    io::{Cursor, Read},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use sha2::{Digest, Sha256};

use crate::diag::{Diagnostic, Span};
use crate::syntax::{Expr, ExprKind};

// Bound both compressed input and decoded dimensions before any row allocation.
const MAX_FILE: usize = 16 * 1024 * 1024;
const MAX_DIMENSION: u32 = 2048;

#[derive(Clone)]
pub struct ApplicationIcon {
    pub path: PathBuf,
    pub canonical_path: PathBuf,
    pub span: Span,
    pub sha256: String,
    pub bytes: usize,
    pub width: u32,
    rgba: Arc<[u8]>,
}

impl std::fmt::Debug for ApplicationIcon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApplicationIcon")
            .field("path", &self.path)
            .field("sha256", &self.sha256)
            .field("bytes", &self.bytes)
            .field("width", &self.width)
            .finish_non_exhaustive()
    }
}

pub(super) fn load(
    entry: &Path,
    argument: &Expr,
    span: Span,
) -> Result<ApplicationIcon, Box<Diagnostic>> {
    let error = |message: String| Box::new(Diagnostic::error("HUE-R015", message, span));
    let ExprKind::Text(path) = &argument.kind else {
        return Err(error("expected #[icon(\"assets/icon.png\")]".into()));
    };
    let path = Path::new(path);
    if path.as_os_str().is_empty()
        || !path.components().all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(error(
            "icon path must be relative to the entry file directory and contain no parent components".into(),
        ));
    }
    let root = entry.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let canonical = fs::canonicalize(root).and_then(|root| {
        let candidate = fs::canonicalize(root.join(path))?;
        if !candidate.starts_with(&root) || !fs::metadata(&candidate)?.is_file() {
            return Err(std::io::Error::other("expected a regular file inside the entry directory"));
        }
        Ok(candidate)
    }).map_err(|cause| error(format!("cannot resolve icon '{}': {cause}", path.display())))?;
    let mut bytes = Vec::new();
    File::open(&canonical)
        .and_then(|file| file.take((MAX_FILE + 1) as u64).read_to_end(&mut bytes))
        .map_err(|cause| error(format!("cannot read icon '{}': {cause}", path.display())))?;
    if bytes.len() > MAX_FILE {
        return Err(error(format!("icon exceeds the {MAX_FILE}-byte input budget")));
    }
    let (width, rgba) = decode(&bytes)
        .map_err(|cause| error(format!("invalid icon '{}': {cause}", path.display())))?;
    Ok(ApplicationIcon {
        path: path.to_owned(),
        canonical_path: canonical,
        span,
        sha256: format!("{:x}", Sha256::digest(&bytes)),
        bytes: bytes.len(),
        width,
        rgba: rgba.into(),
    })
}

fn decode(bytes: &[u8]) -> Result<(u32, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_limits(png::Limits { bytes: 64 * 1024 * 1024 });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let header = decoder.read_header_info().map_err(|e| e.to_string())?;
    let width = header.width;
    if width == 0 || width != header.height || width > MAX_DIMENSION {
        return Err(format!("expected a square PNG up to {MAX_DIMENSION} pixels on each side"));
    }
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    if reader.info().animation_control.is_some() {
        return Err("animated PNG is not an application icon".into());
    }
    let mut data = vec![0; reader.output_buffer_size().ok_or("PNG image is too large")?];
    let output = reader.next_frame(&mut data).map_err(|e| e.to_string())?;
    reader.finish().map_err(|e| e.to_string())?;
    if output.width != width || output.height != width || output.bit_depth != png::BitDepth::Eight {
        return Err("invalid decoded icon size or color depth".into());
    }
    let pixels = (width as usize) * (width as usize);
    let channels = output.color_type.samples();
    if output.buffer_size() != pixels * channels {
        return Err("invalid decoded icon stride".into());
    }
    let mut rgba = Vec::with_capacity(pixels * 4);
    for pixel in data[..output.buffer_size()].chunks_exact(channels) {
        let value = match output.color_type {
            png::ColorType::Rgba => [pixel[0], pixel[1], pixel[2], pixel[3]],
            png::ColorType::Rgb => [pixel[0], pixel[1], pixel[2], 255],
            png::ColorType::Grayscale => [pixel[0], pixel[0], pixel[0], 255],
            png::ColorType::GrayscaleAlpha => [pixel[0], pixel[0], pixel[0], pixel[1]],
            _ => return Err("unsupported decoded PNG color format".into()),
        };
        rgba.extend_from_slice(&value);
    }
    Ok((width, rgba))
}

impl ApplicationIcon {
    /// Produce a standard RGBA8 PNG at an exact resolution. Source samples
    /// are treated as sRGB; alpha-aware area averaging avoids dark halos.
    pub fn png_at(&self, size: u32) -> Result<Vec<u8>, String> {
        // The upper bound matches the largest standard macOS icon slot.
        if size == 0 || size > 1024 {
            return Err("icon output size must be in 1..=1024".into());
        }
        let pixels = self.rgba_at(size)?;
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, size, size);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
            writer.write_image_data(&pixels).map_err(|e| e.to_string())?;
            writer.finish().map_err(|e| e.to_string())?;
        }
        Ok(bytes)
    }

    /// Exact rational pixel coverage. At equal size preserve even the RGB
    /// values of fully transparent pixels; scaled output uses transparent black.
    pub fn rgba_at(&self, size: u32) -> Result<Vec<u8>, String> {
        if size == 0 || size > 1024 {
            return Err("icon output size must be in 1..=1024".into());
        }
        if size == self.width {
            return Ok(self.rgba.to_vec());
        }
        let src = self.width;
        let mut output = Vec::with_capacity((size * size * 4) as usize);
        let div = u64::from(src) * u64::from(src);
        for y in 0..size {
            let y0 = y * src;
            let y1 = (y + 1) * src;
            for x in 0..size {
                let x0 = x * src;
                let x1 = (x + 1) * src;
                let mut alpha = 0u64;
                let mut rgb = [0u64; 3];
                for sy in y0 / size..y1.div_ceil(size) {
                    let wy = u64::from(y1.min((sy + 1) * size) - y0.max(sy * size));
                    for sx in x0 / size..x1.div_ceil(size) {
                        let wx = u64::from(x1.min((sx + 1) * size) - x0.max(sx * size));
                        let p = ((sy * src + sx) * 4) as usize;
                        let v = &self.rgba[p..p + 4];
                        let a = wx * wy * u64::from(v[3]);
                        alpha += a;
                        for i in 0..3 {
                            rgb[i] += a * u64::from(v[i]);
                        }
                    }
                }
                for channel in rgb {
                    output.push(if alpha == 0 { 0 } else { ((channel + alpha / 2) / alpha) as u8 });
                }
                output.push(((alpha + div / 2) / div) as u8);
            }
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(width: u32, rgba: Vec<u8>) -> ApplicationIcon {
        ApplicationIcon {
            path: "icon.png".into(),
            canonical_path: "icon.png".into(),
            span: Span::default(),
            sha256: String::new(),
            bytes: 0,
            width,
            rgba: rgba.into(),
        }
    }

    #[test]
    fn png_round_trip_and_premultiplied_coverage() {
        let icon = fixture(2, vec![
            255, 0, 0, 255, 0, 255, 0, 0,
            0, 0, 255, 0, 0, 0, 0, 0,
        ]);
        let bytes = icon.png_at(2).unwrap();
        assert_eq!(decode(&bytes).unwrap(), (2, icon.rgba.to_vec()));
        assert_eq!(decode(&icon.png_at(1).unwrap()).unwrap(), (1, vec![255, 0, 0, 64]));
        assert!(decode(b"not png").is_err());
        assert!(decode(&bytes[..bytes.len() - 12]).is_err());
        assert!(icon.png_at(0).is_err());
        assert!(icon.png_at(1025).is_err());
    }
}
