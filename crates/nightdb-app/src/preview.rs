//! What a cell value really contains, and how to turn it into something to look at.
//!
//! Everything here works on untrusted database content: sizes are capped and parser
//! panics are turned into error messages.
use std::io::{Cursor, Read};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use egui::ColorImage;
use image::ImageDecoder;

/// The most that is ever unpacked from an archive or gzip stream.
pub const MAX_UNPACKED: u64 = 200 * 1024 * 1024;
/// Longer side of a rendered picture; bigger ones are scaled down.
const MAX_SIDE: u32 = 4096;
/// Longer side of a rendered PDF page.
const PDF_SIDE: f32 = 1800.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A raster picture the `image` crate can decode.
    Image,
    Svg,
    Pdf,
    Zip,
    Gzip,
    Json,
    Xml,
    Text,
    /// Recognised or not, there is nothing to show but bytes.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub kind: Kind,
    pub label: &'static str,
    pub ext: &'static str,
    /// Safe to hand over to the program Windows has for this extension.
    pub openable: bool,
}

const fn format(kind: Kind, label: &'static str, ext: &'static str, openable: bool) -> Format {
    Format {
        kind,
        label,
        ext,
        openable,
    }
}

const UNKNOWN: Format = format(Kind::Other, "Binary", "bin", false);
const TEXT: Format = format(Kind::Text, "Text", "txt", true);

/// Formats told apart by their first bytes. Cheap enough to call while painting.
pub fn magic(b: &[u8]) -> Option<Format> {
    use Kind::{Gzip, Image, Other, Pdf, Zip};
    let at = |pos: usize, sig: &[u8]| b.get(pos..pos + sig.len()) == Some(sig);
    let found = if at(0, b"\x89PNG\r\n\x1a\n") {
        format(Image, "PNG", "png", true)
    } else if at(0, b"\xff\xd8\xff") {
        format(Image, "JPEG", "jpg", true)
    } else if at(0, b"GIF87a") || at(0, b"GIF89a") {
        format(Image, "GIF", "gif", true)
    } else if at(0, b"BM") && b.len() > 26 && at(6, &[0, 0, 0, 0]) {
        format(Image, "BMP", "bmp", true)
    } else if at(0, b"RIFF") && at(8, b"WEBP") {
        format(Image, "WEBP", "webp", true)
    } else if at(0, b"II*\0") || at(0, b"MM\0*") {
        format(Image, "TIFF", "tif", true)
    } else if at(0, &[0, 0, 1, 0]) && b.len() > 22 && b[4] > 0 && b[5] == 0 && b[9] == 0 {
        format(Image, "ICO", "ico", true)
    } else if at(0, b"%PDF-") {
        format(Pdf, "PDF", "pdf", true)
    } else if at(0, b"PK\x03\x04") || at(0, b"PK\x05\x06") {
        format(Zip, "ZIP", "zip", true)
    } else if at(0, b"\x1f\x8b\x08") {
        format(Gzip, "GZIP", "gz", false)
    } else if at(0, b"7z\xbc\xaf\x27\x1c") {
        format(Other, "7-Zip", "7z", true)
    } else if at(0, b"Rar!\x1a\x07") {
        format(Other, "RAR", "rar", true)
    } else if at(0, b"RIFF") && at(8, b"WAVE") {
        format(Other, "WAV audio", "wav", true)
    } else if at(0, b"RIFF") && at(8, b"AVI ") {
        format(Other, "AVI video", "avi", true)
    } else if at(0, b"ID3") || at(0, b"\xff\xfb") {
        format(Other, "MP3 audio", "mp3", true)
    } else if at(0, b"OggS") {
        format(Other, "OGG audio", "ogg", true)
    } else if at(0, b"fLaC") {
        format(Other, "FLAC audio", "flac", true)
    } else if at(4, b"ftypheic") || at(4, b"ftypheix") || at(4, b"ftypmif1") {
        format(Other, "HEIC picture", "heic", true)
    } else if at(4, b"ftyp") {
        format(Other, "MP4 video", "mp4", true)
    } else if at(0, b"\x1a\x45\xdf\xa3") {
        format(Other, "MKV video", "mkv", true)
    } else if at(0, b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") {
        // Old Office and Outlook files may carry macros: save only.
        format(Other, "Office 97-2003 / MSG", "doc", false)
    } else if at(0, b"{\\rtf") {
        format(Other, "RTF", "rtf", false)
    } else if at(0, b"SQLite format 3\0") {
        format(Other, "SQLite database", "sqlite", false)
    } else if at(0, b"MZ") && b.len() > 64 && b[..64].contains(&0) {
        format(Other, "Windows executable", "exe", false)
    } else if at(0, b"\x7fELF") {
        format(Other, "ELF executable", "elf", false)
    } else {
        return None;
    };
    Some(found)
}

/// The full detection, including text formats and documents packed as ZIP.
pub fn detect(b: &[u8]) -> Format {
    match magic(b) {
        Some(f) if f.kind == Kind::Zip => guarded(|| Ok(zip_flavour(b))).unwrap_or(f),
        Some(f) => f,
        None => match as_text(b) {
            Some(text) => text_format(&text),
            None => UNKNOWN,
        },
    }
}

fn zip_flavour(b: &[u8]) -> Format {
    let zip = format(Kind::Zip, "ZIP", "zip", true);
    let Ok(archive) = zip::ZipArchive::new(Cursor::new(b)) else {
        return zip;
    };
    let has = |name: &str| archive.file_names().any(|n| n == name);
    let macros = archive.file_names().any(|n| n.ends_with("vbaProject.bin"));
    let office = |label, ext, macro_ext| {
        if macros {
            format(Kind::Zip, label, macro_ext, false)
        } else {
            format(Kind::Zip, label, ext, true)
        }
    };
    if has("word/document.xml") {
        office("Word document", "docx", "docm")
    } else if has("xl/workbook.xml") {
        office("Excel workbook", "xlsx", "xlsm")
    } else if has("ppt/presentation.xml") {
        office("PowerPoint presentation", "pptx", "pptm")
    } else if has("mimetype") && has("content.xml") {
        format(Kind::Zip, "OpenDocument", "odt", false)
    } else if has("AndroidManifest.xml") {
        format(Kind::Zip, "Android package", "apk", false)
    } else if has("META-INF/MANIFEST.MF") {
        format(Kind::Zip, "Java archive", "jar", false)
    } else {
        zip
    }
}

/// The bytes as text, when that is what they are (UTF-8 or UTF-16).
pub fn as_text(b: &[u8]) -> Option<String> {
    let text = if let Some(rest) = b.strip_prefix(&[0xff, 0xfe]) {
        utf16le(rest)?
    } else if b.len() >= 8 && b.len().is_multiple_of(2) && looks_utf16le(b) {
        utf16le(b)?
    } else {
        let b = b.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(b);
        std::str::from_utf8(b).ok()?.to_string()
    };
    let control = |c: char| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x0c');
    (!text.is_empty() && !text.chars().take(4096).any(control)).then_some(text)
}

/// SQL Server `nvarchar` cast to `varbinary` has a zero in every other byte.
fn looks_utf16le(b: &[u8]) -> bool {
    let pairs = b.chunks_exact(2).take(256);
    let total = pairs.len();
    pairs.filter(|p| p[0] != 0 && p[1] == 0).count() * 10 >= total * 7
}

fn utf16le(b: &[u8]) -> Option<String> {
    let units = b.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]]));
    char::decode_utf16(units).collect::<Result<_, _>>().ok()
}

/// JSON, XML, SVG, HTML or plain text.
pub fn text_format(text: &str) -> Format {
    let t = text.trim();
    if (t.starts_with('{') || t.starts_with('['))
        && serde_json::from_str::<serde::de::IgnoredAny>(t).is_ok()
    {
        return format(Kind::Json, "JSON", "json", true);
    }
    if t.starts_with('<') && t.ends_with('>') {
        let head: String = t.chars().take(1024).collect::<String>().to_ascii_lowercase();
        if head.starts_with("<svg") || ((head.starts_with("<?xml") || head.starts_with("<!")) && head.contains("<svg")) {
            return format(Kind::Svg, "SVG", "svg", false);
        }
        if head.starts_with("<!doctype html") || head.starts_with("<html") {
            return format(Kind::Xml, "HTML", "html", false);
        }
        return format(Kind::Xml, "XML", "xml", true);
    }
    TEXT
}

/// A file stored as base64 text, with or without a `data:` prefix. Only binary
/// formats count, so that ordinary words are never "decoded".
pub fn from_base64(text: &str) -> Option<Vec<u8>> {
    let t = text.trim();
    let (data, declared) = match t.strip_prefix("data:") {
        Some(rest) => (rest.split_once(";base64,")?.1, true),
        None => (t, false),
    };
    if !declared && data.len() < 64 {
        return None;
    }
    let alphabet = |c: u8| c.is_ascii_alphanumeric() || b"+/=\r\n".contains(&c);
    if !data.bytes().all(alphabet) {
        return None;
    }
    let clean: String = data.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = BASE64.decode(clean).ok()?;
    (declared || magic(&bytes).is_some()).then_some(bytes)
}

/// Indent valid JSON without touching keys, their order or the spelling of numbers.
pub fn pretty_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 5 / 4);
    let mut depth = 0usize;
    let mut chars = text.trim().chars().peekable();
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', depth.min(64) * 2));
    };
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                let mut escaped = false;
                for c in chars.by_ref() {
                    out.push(c);
                    if c == '"' && !escaped {
                        break;
                    }
                    escaped = c == '\\' && !escaped;
                }
            }
            '{' | '[' => {
                out.push(c);
                while chars.next_if(|c| c.is_whitespace()).is_some() {}
                let close = if c == '{' { '}' } else { ']' };
                if chars.next_if_eq(&close).is_some() {
                    out.push(close);
                } else {
                    depth += 1;
                    newline(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                newline(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    out
}

/// One element per line; an element holding only text stays on one line.
pub fn pretty_xml(text: &str) -> String {
    let t = text.trim();
    let mut parts: Vec<&str> = Vec::new();
    let mut rest = t;
    while !rest.is_empty() {
        let end = if rest.starts_with("<!--") {
            rest.find("-->").map(|i| i + 3)
        } else if rest.starts_with("<![CDATA[") {
            rest.find("]]>").map(|i| i + 3)
        } else if rest.starts_with('<') {
            tag_end(rest)
        } else {
            rest.find('<')
        };
        let (part, tail) = rest.split_at(end.unwrap_or(rest.len()));
        if !part.trim().is_empty() {
            parts.push(part.trim());
        }
        rest = tail;
    }

    let opening = |p: &str| {
        p.starts_with('<') && !p.starts_with("</") && !p.starts_with("<!") && !p.starts_with("<?") && !p.ends_with("/>")
    };
    let mut out = String::with_capacity(t.len() * 5 / 4);
    let mut depth = 0usize;
    let mut i = 0;
    while i < parts.len() {
        let part = parts[i];
        if part.starts_with("</") {
            depth = depth.saturating_sub(1);
        }
        out.extend(std::iter::repeat_n(' ', depth.min(64) * 2));
        out.push_str(part);
        if opening(part) {
            let closes = |p: Option<&&str>| p.is_some_and(|p| p.starts_with("</"));
            if closes(parts.get(i + 1)) {
                out.push_str(parts[i + 1]);
                i += 1;
            } else if parts.get(i + 1).is_some_and(|p| !p.starts_with('<')) && closes(parts.get(i + 2)) {
                out.push_str(parts[i + 1]);
                out.push_str(parts[i + 2]);
                i += 2;
            } else {
                depth += 1;
            }
        }
        out.push('\n');
        i += 1;
    }
    out.pop();
    out
}

/// Length of the tag at the start of `text`; `>` inside an attribute does not end it.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in text.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '>' => return Some(i + 1),
            None => {}
        }
    }
    None
}

/// Run a parser on untrusted bytes; a panic inside it becomes an error.
fn guarded<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err("The content is damaged or not supported.".into()))
}

pub struct Picture {
    pub pixels: ColorImage,
    /// Size of the original, before any scaling down.
    pub size: [u32; 2],
}

/// Decode a raster picture, turned the way its EXIF data says.
pub fn decode_image(bytes: &[u8], max_side: u32) -> Result<Picture, String> {
    guarded(|| {
        let reader = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|e| e.to_string())?;
        let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
        if decoder.total_bytes() > 512 * 1024 * 1024 {
            return Err("The picture is too large to show.".into());
        }
        let orientation = decoder.orientation().map_err(|e| e.to_string())?;
        let mut img = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
        img.apply_orientation(orientation);
        let size = [img.width(), img.height()];
        let max_side = max_side.min(MAX_SIDE);
        if img.width().max(img.height()) > max_side {
            img = img.thumbnail(max_side, max_side);
        }
        let rgba = img.into_rgba8();
        let pixels = ColorImage::from_rgba_unmultiplied(
            [rgba.width() as usize, rgba.height() as usize],
            rgba.as_raw(),
        );
        Ok(Picture { pixels, size })
    })
}

/// Draw an SVG. It may not read any file: only pictures embedded in it are used.
pub fn render_svg(bytes: &[u8], max_side: u32) -> Result<Picture, String> {
    use resvg::{tiny_skia, usvg};
    guarded(|| {
        let fonts = usvg::FontdbResolver::system();
        let resolvers = usvg::Resolvers {
            font: &fonts,
            image_href: usvg::ImageHrefResolver {
                resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
                resolve_string: Box::new(|_, _, _| None),
            },
        };
        let tree = usvg::Tree::from_data(bytes, &usvg::Options::default(), &resolvers)
            .map_err(|e| e.to_string())?;
        let (w, h) = (tree.size().width(), tree.size().height());
        // Small drawings are enlarged so that icons are visible.
        let target = max_side.min(MAX_SIDE).min(1200) as f32;
        let scale = target / w.max(h);
        let (pw, ph) = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
        let mut map = tiny_skia::Pixmap::new(pw.max(1), ph.max(1)).ok_or("Empty drawing.")?;
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(scale, scale),
            &mut map.as_mut(),
        );
        let pixels = ColorImage::from_rgba_premultiplied(
            [map.width() as usize, map.height() as usize],
            map.data(),
        );
        Ok(Picture {
            pixels,
            size: [w.round() as u32, h.round() as u32],
        })
    })
}

pub struct Pdf(hayro::hayro_syntax::Pdf);

impl Pdf {
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        guarded(|| {
            hayro::hayro_syntax::Pdf::new(bytes.to_vec())
                .map(Pdf)
                .map_err(|e| format!("Cannot read the PDF: {e:?}"))
        })
    }

    pub fn pages(&self) -> usize {
        self.0.pages().len()
    }

    pub fn render(&self, index: usize, max_side: u32) -> Result<Picture, String> {
        use hayro::vello_cpu::color::palette::css::WHITE;
        guarded(|| {
            let page = self.0.pages().get(index).ok_or("No such page.")?;
            let (w, h) = page.render_dimensions();
            let scale = PDF_SIDE.min(max_side as f32) / w.max(h).max(1.0);
            let map = hayro::render(
                page,
                &hayro::RenderCache::new(),
                &hayro::hayro_interpret::InterpreterSettings::default(),
                &hayro::RenderSettings::default(),
                &hayro::PixmapSettings {
                    x_scale: scale,
                    y_scale: scale,
                    bg_color: WHITE,
                },
            );
            let pixels = ColorImage::from_rgba_premultiplied(
                [usize::from(map.width()), usize::from(map.height())],
                map.data_as_u8_slice(),
            );
            Ok(Picture {
                pixels,
                size: [w.round() as u32, h.round() as u32],
            })
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Position inside the archive.
    pub index: usize,
    pub name: String,
    pub size: u64,
}

/// Files inside a ZIP.
pub fn zip_entries(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    guarded(|| {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(archive.len());
        for index in 0..archive.len() {
            let file = archive.by_index_raw(index).map_err(|e| e.to_string())?;
            if !file.is_dir() {
                out.push(Entry {
                    index,
                    name: file.name().to_string(),
                    size: file.size(),
                });
            }
        }
        Ok(out)
    })
}

pub fn zip_read(bytes: &[u8], index: usize) -> Result<Vec<u8>, String> {
    guarded(|| {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
        let file = archive.by_index(index).map_err(|e| e.to_string())?;
        read_capped(file)
    })
}

pub fn gunzip(bytes: &[u8]) -> Result<Vec<u8>, String> {
    guarded(|| read_capped(flate2::read::GzDecoder::new(bytes)))
}

fn read_capped(source: impl Read) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    source
        .take(MAX_UNPACKED + 1)
        .read_to_end(&mut out)
        .map_err(|e| e.to_string())?;
    if out.len() as u64 > MAX_UNPACKED {
        return Err("The unpacked file is larger than 200 MB.".into());
    }
    Ok(out)
}

/// A name that is safe as a file name: no folders, no reserved characters.
pub fn file_name(stem: &str, ext: &str) -> String {
    let clean: String = stem
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .take(100)
        .collect();
    let clean = clean.trim_matches([' ', '.']);
    let clean = if clean.is_empty() { "value" } else { clean };
    format!("{clean}.{ext}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zipped(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn png() -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(3, 2, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn recognises_formats() {
        assert_eq!(detect(&png()).ext, "png");
        assert_eq!(detect(b"\xff\xd8\xff\xe0\0\x10JFIF").label, "JPEG");
        assert_eq!(detect(b"%PDF-1.7\n").kind, Kind::Pdf);
        assert_eq!(detect(br#"{"a":1}"#).kind, Kind::Json);
        assert_eq!(detect(b"<root><a/></root>").kind, Kind::Xml);
        assert_eq!(detect(b"<svg xmlns='x'></svg>").kind, Kind::Svg);
        assert_eq!(detect(b"hello").kind, Kind::Text);
        assert_eq!(detect(&[0, 1, 2, 3, 4]).kind, Kind::Other);
        assert_eq!(detect(&zipped(&[("a.txt", b"x")])).ext, "zip");
        assert_eq!(detect(&zipped(&[("word/document.xml", b"x")])).ext, "docx");
        let macros = zipped(&[("xl/workbook.xml", b"x"), ("xl/vbaProject.bin", b"x")]);
        assert_eq!(detect(&macros).ext, "xlsm");
        assert!(!detect(&macros).openable);
    }

    #[test]
    fn reads_utf16_text() {
        let bytes: Vec<u8> = "Žltý kôň".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let ascii: Vec<u8> = "plain ascii".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(as_text(&ascii).as_deref(), Some("plain ascii"));
        let with_bom = [&[0xff, 0xfe][..], &bytes].concat();
        assert_eq!(as_text(&with_bom).as_deref(), Some("Žltý kôň"));
    }

    #[test]
    fn decodes_pictures() {
        let picture = decode_image(&png(), 4096).unwrap();
        assert_eq!(picture.size, [3, 2]);
        assert!(decode_image(b"\x89PNG\r\n\x1a\nbroken", 4096).is_err());
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10"/></svg>"#;
        assert_eq!(render_svg(svg, 4096).unwrap().size, [20, 10]);
    }

    #[test]
    fn renders_a_pdf_page() {
        let pdf = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF";
        let pdf = Pdf::open(pdf).unwrap();
        assert_eq!(pdf.pages(), 1);
        assert_eq!(pdf.render(0, 4096).unwrap().size, [200, 100]);
    }

    #[test]
    fn unpacks_archives() {
        let zip = zipped(&[("dir/a.txt", b"first"), ("b.bin", b"second")]);
        let entries = zip_entries(&zip).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(zip_read(&zip, entries[1].index).unwrap(), b"second");

        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(b"packed").unwrap();
        assert_eq!(gunzip(&gz.finish().unwrap()).unwrap(), b"packed");
    }

    #[test]
    fn finds_files_in_base64() {
        let encoded = format!("data:image/png;base64,{}", BASE64.encode(png()));
        assert_eq!(from_base64(&encoded), Some(png()));
        assert_eq!(from_base64(&"abcd".repeat(40)), None);
    }

    #[test]
    fn indents_without_changing_values() {
        let pretty = pretty_json(r#"{"z":1.00,"a":[],"big":123456789012345678901,"s":"a,{b}\""}"#);
        assert_eq!(
            pretty,
            "{\n  \"z\": 1.00,\n  \"a\": [],\n  \"big\": 123456789012345678901,\n  \"s\": \"a,{b}\\\"\"\n}"
        );
        assert_eq!(
            pretty_xml(r#"<a x=">"><b>text</b><c/><d></d></a>"#),
            "<a x=\">\">\n  <b>text</b>\n  <c/>\n  <d></d>\n</a>"
        );
    }

    #[test]
    fn file_names_cannot_leave_the_folder() {
        assert_eq!(file_name("../..\\evil:name", "bin"), "_.._evil_name.bin");
        assert_eq!(file_name("..", "txt"), "value.txt");
    }
}
