//! Client for searching and downloading VS Code themes from the Open VSX Registry.
use serde::Deserialize;
use std::time::Duration;

const MAX_VSIX_BYTES: u64 = 32 * 1024 * 1024;
const MAX_README_BYTES: u64 = 1024 * 1024;
const MAX_IMAGE_BYTES: u64 = 6 * 1024 * 1024;
const MAX_IMAGE_WIDTH: u32 = 900;
const MAX_IMAGE_HEIGHT: u32 = 700;
const MAX_README_IMAGES: usize = 6;
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SortBy {
    #[default]
    Downloads,
    Relevance,
    Rating,
    Recent,
}

impl SortBy {
    pub const ALL: [SortBy; 4] = [
        SortBy::Downloads,
        SortBy::Relevance,
        SortBy::Rating,
        SortBy::Recent,
    ];

    pub fn as_api_str(&self) -> &'static str {
        match self {
            SortBy::Downloads => "downloadCount",
            SortBy::Relevance => "relevance",
            SortBy::Rating => "rating",
            SortBy::Recent => "timestamp",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            SortBy::Downloads => "Most Popular",
            SortBy::Relevance => "Relevance",
            SortBy::Rating => "Highest Rated",
            SortBy::Recent => "Recently Updated",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OpenVsxThemeExt {
    pub namespace: String,
    pub name: String,
    pub display_name: String,
    pub description: String,
    pub version: String,
    pub download_count: u64,
    pub average_rating: Option<f64>,
    pub download_url: String,
    pub icon_url: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SearchPage {
    pub extensions: Vec<OpenVsxThemeExt>,
    pub total_size: usize,
}

impl OpenVsxThemeExt {
    pub fn extension_id(&self) -> String {
        format!("{}.{}", self.namespace, self.name)
    }
}

/// Heuristic to detect icon-only / product-icon packs so the UI can filter them out
/// when browsing color themes.
pub fn is_likely_icon_only(ext: &OpenVsxThemeExt) -> bool {
    let combined = format!(
        "{} {}",
        ext.name.to_ascii_lowercase(),
        ext.display_name.to_ascii_lowercase()
    );
    let has_icon_marker = combined.contains("icon-theme")
        || combined.contains("vscode-icons")
        || combined.contains("file-icons")
        || combined.contains("product-icon")
        || combined.contains("material-icon");
    if !has_icon_marker {
        return false;
    }
    let has_color_keyword = combined.contains("color theme")
        || combined.contains("color-theme")
        || combined.contains("colortheme");
    !has_color_keyword
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchResponse {
    #[serde(default)]
    total_size: usize,
    #[serde(default)]
    extensions: Vec<SearchExtension>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchExtension {
    #[serde(default)]
    namespace: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    download_count: Option<u64>,
    #[serde(default)]
    average_rating: Option<f64>,
    #[serde(default)]
    files: Option<ExtensionFiles>,
}

#[derive(Default, Deserialize)]
struct ExtensionFiles {
    #[serde(default)]
    download: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    readme: Option<String>,
}

#[derive(Deserialize)]
struct ExtensionMetadata {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    files: Option<ExtensionFiles>,
}

fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(HTTP_TIMEOUT))
        .build();
    ureq::Agent::new_with_config(config)
}

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push_str("%20"),
            _ => {
                out.push('%');
                out.push_str(&format!("{byte:02X}"));
            }
        }
    }
    out
}

/// Search Open VSX Registry for theme extensions.
pub fn search_themes(
    query: &str,
    sort: SortBy,
    size: usize,
    offset: usize,
) -> Result<SearchPage, String> {
    let encoded_query = url_encode(query.trim());
    let sort_str = sort.as_api_str();
    let url = format!(
        "https://open-vsx.org/api/-/search?category=Themes&query={encoded_query}&size={size}&offset={offset}&sortBy={sort_str}&sortOrder=desc"
    );

    let mut resp = agent()
        .get(&url)
        .header("Accept", "application/json")
        .header("User-Agent", "NightGit")
        .call()
        .map_err(|e| format!("Open VSX search failed: {e}"))?;

    let body = resp
        .body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("Failed to read Open VSX search response: {e}"))?;

    let parsed: SearchResponse = serde_json::from_str(&body)
        .map_err(|e| format!("Failed to parse Open VSX search JSON: {e}"))?;

    let results = parsed
        .extensions
        .into_iter()
        .filter_map(|ext| {
            if ext.namespace.is_empty() || ext.name.is_empty() {
                return None;
            }
            let version = ext.version.unwrap_or_default();
            let files = ext.files.unwrap_or_default();
            let download_url = files.download.filter(|s| !s.is_empty()).or_else(|| {
                if version.is_empty() {
                    None
                } else {
                    Some(format!(
                        "https://open-vsx.org/api/{}/{}/{version}/file/{}.{}-{version}.vsix",
                        ext.namespace, ext.name, ext.namespace, ext.name
                    ))
                }
            })?;

            let display_name = ext
                .display_name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| ext.name.clone());

            Some(OpenVsxThemeExt {
                namespace: ext.namespace,
                name: ext.name,
                display_name,
                description: ext.description.unwrap_or_default(),
                version,
                download_count: ext.download_count.unwrap_or(0),
                average_rating: ext.average_rating,
                download_url,
                icon_url: files.icon.filter(|s| !s.is_empty()),
            })
        })
        .collect();

    Ok(SearchPage {
        extensions: results,
        total_size: parsed.total_size,
    })
}

/// Download a `.vsix` package from Open VSX with a size guard.
pub fn download_vsix(url: &str) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://") {
        return Err("Refusing to download VSIX from non-HTTPS URL".to_string());
    }

    let mut resp = agent()
        .get(url)
        .header("User-Agent", "NightGit")
        .call()
        .map_err(|e| format!("VSIX download failed: {e}"))?;

    resp.body_mut()
        .with_config()
        .limit(MAX_VSIX_BYTES)
        .read_to_vec()
        .map_err(|e| format!("Failed to read VSIX payload: {e}"))
}

fn fetch_text_url(url: &str, max_bytes: u64) -> Result<String, String> {
    if !url.starts_with("https://") {
        return Err("Refusing to fetch text from non-HTTPS URL".to_string());
    }

    let mut resp = agent()
        .get(url)
        .header("User-Agent", "NightGit")
        .call()
        .map_err(|e| format!("HTTP GET failed for {url}: {e}"))?;

    resp.body_mut()
        .with_config()
        .limit(max_bytes)
        .read_to_string()
        .map_err(|e| format!("Failed to read response from {url}: {e}"))
}

/// Fetch an extension's README from Open VSX and return `(readme_markdown, base_file_url)`.
pub fn fetch_readme(namespace: &str, name: &str, version: &str) -> Result<(String, String), String> {
    let ns_enc = url_encode(namespace.trim());
    let name_enc = url_encode(name.trim());
    let meta_url = format!("https://open-vsx.org/api/{ns_enc}/{name_enc}");

    let mut resp = agent()
        .get(&meta_url)
        .header("Accept", "application/json")
        .header("User-Agent", "NightGit")
        .call()
        .map_err(|e| format!("Open VSX metadata request failed: {e}"))?;

    let body = resp
        .body_mut()
        .with_config()
        .limit(2 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("Failed to read Open VSX metadata response: {e}"))?;

    let meta: ExtensionMetadata = serde_json::from_str(&body)
        .map_err(|e| format!("Failed to parse Open VSX metadata JSON: {e}"))?;

    let ver = if version.trim().is_empty() {
        meta.version.unwrap_or_default()
    } else {
        version.trim().to_string()
    };
    let ver_enc = url_encode(&ver);
    let base_file_url = format!("https://open-vsx.org/api/{ns_enc}/{name_enc}/{ver_enc}/file/");

    let readme_url = meta
        .files
        .and_then(|f| f.readme)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if let Some(url) = readme_url {
        let text = fetch_text_url(&url, MAX_README_BYTES)?;
        return Ok((text, base_file_url));
    }

    if !ver.is_empty() {
        let fallback_url = format!("{base_file_url}README.md");
        if let Ok(text) = fetch_text_url(&fallback_url, MAX_README_BYTES) {
            return Ok((text, base_file_url));
        }
    }

    Ok((String::new(), base_file_url))
}

fn is_badge_or_svg_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let path_part = lower.split(['?', '#']).next().unwrap_or(&lower);
    if path_part.ends_with(".svg") {
        return true;
    }
    if lower.contains("shields.io") || lower.contains("badgen.net") || lower.contains("travis-ci") {
        return true;
    }
    if lower.contains("github.com/") && lower.contains("/badge") {
        return true;
    }
    false
}

fn normalize_github_blob_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("https://github.com/") {
        let parts: Vec<&str> = rest.splitn(4, '/').collect();
        if parts.len() == 4
            && !parts[0].is_empty()
            && !parts[1].is_empty()
            && parts[2] == "blob"
            && !parts[3].is_empty()
        {
            let tail = parts[3].strip_suffix("?raw=true").unwrap_or(parts[3]);
            return format!("https://raw.githubusercontent.com/{}/{}/{}", parts[0], parts[1], tail);
        }
    }
    url.to_string()
}

fn resolve_image_url(raw: &str, base_url: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("data:") {
        return None;
    }

    let resolved = if trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.starts_with("http://") {
        return None;
    } else if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else {
        let base = base_url.trim().trim_end_matches('/');
        if base.is_empty() || !base.starts_with("https://") {
            return None;
        }
        let mut rel = trimmed;
        loop {
            if let Some(stripped) = rel.strip_prefix("./") {
                rel = stripped;
            } else if let Some(stripped) = rel.strip_prefix('/') {
                rel = stripped;
            } else {
                break;
            }
        }
        if rel.is_empty() {
            return None;
        }
        format!("{base}/{rel}")
    };

    let normalized = normalize_github_blob_url(&resolved);
    if !normalized.starts_with("https://") || is_badge_or_svg_url(&normalized) {
        return None;
    }
    Some(normalized)
}

fn extract_html_attr(tag: &str, attr_name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{attr_name}=");
    let mut search_start = 0;
    while let Some(pos) = lower[search_start..].find(&needle) {
        let abs_pos = search_start + pos;
        let prev_ok = abs_pos == 0
            || tag[..abs_pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_whitespace());
        if !prev_ok {
            search_start = abs_pos + needle.len();
            continue;
        }
        let after_eq = tag[abs_pos + needle.len()..].trim_start();
        if let Some(quote) = after_eq.chars().next().filter(|&c| c == '"' || c == '\'') {
            let value_start = &after_eq[quote.len_utf8()..];
            if let Some(end_idx) = value_start.find(quote) {
                return Some(value_start[..end_idx].to_string());
            }
        } else {
            let end_idx = after_eq
                .find(|c: char| c.is_ascii_whitespace() || c == '>')
                .unwrap_or(after_eq.len());
            if end_idx > 0 {
                return Some(after_eq[..end_idx].to_string());
            }
        }
        break;
    }
    None
}

fn extract_html_img_tags(html: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(start) = lower[pos..].find("<img") {
        let abs_start = pos + start;
        let after = &lower[abs_start + 4..];
        let next_char_ok = after
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_whitespace() || c == '/' || c == '>');
        if !next_char_ok {
            pos = abs_start + 4;
            continue;
        }
        let Some(end_rel) = html[abs_start..].find('>') else {
            break;
        };
        let tag = &html[abs_start..=abs_start + end_rel];
        if let Some(src) = extract_html_attr(tag, "src") {
            let alt = extract_html_attr(tag, "alt").unwrap_or_default();
            out.push((src, alt));
        }
        pos = abs_start + end_rel + 1;
    }
    out
}

/// Extract up to 6 unique screenshot image `(url, alt)` pairs from Markdown/HTML,
/// resolving relative paths against `base_url` and filtering out badges and SVGs.
pub fn extract_markdown_images(md: &str, base_url: &str) -> Vec<(String, String)> {
    use pulldown_cmark::{Event, Parser, Tag, TagEnd};
    use std::collections::HashSet;

    let mut results = Vec::new();
    let mut seen = HashSet::new();

    let mut push_candidate = |raw_url: &str, alt: String| {
        if results.len() >= MAX_README_IMAGES {
            return;
        }
        if let Some(url) = resolve_image_url(raw_url, base_url)
            && seen.insert(url.clone())
        {
            results.push((url, alt));
        }
    };

    let mut current_image_url: Option<String> = None;
    let mut current_alt = String::new();

    for event in Parser::new(md) {
        match event {
            Event::Start(Tag::Image { dest_url, .. }) => {
                current_image_url = Some(dest_url.into_string());
                current_alt.clear();
            }
            Event::Text(text) | Event::Code(text) if current_image_url.is_some() => {
                current_alt.push_str(&text);
            }
            Event::End(TagEnd::Image) => {
                if let Some(url) = current_image_url.take() {
                    let alt = std::mem::take(&mut current_alt).trim().to_string();
                    push_candidate(&url, alt);
                }
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                for (src, alt) in extract_html_img_tags(&html) {
                    push_candidate(&src, alt.trim().to_string());
                }
            }
            _ => {}
        }
    }

    results
}

/// Download an HTTPS image (up to 6 MiB), decode it, downscale if larger than 900x700,
/// and return `(rgba_bytes, width, height)`.
pub fn fetch_image_rgba(url: &str) -> Result<(Vec<u8>, u32, u32), String> {
    if !url.starts_with("https://") {
        return Err("Refusing to download image from non-HTTPS URL".to_string());
    }

    let mut resp = agent()
        .get(url)
        .header("User-Agent", "NightGit")
        .call()
        .map_err(|e| format!("Image download failed: {e}"))?;

    let bytes = resp
        .body_mut()
        .with_config()
        .limit(MAX_IMAGE_BYTES)
        .read_to_vec()
        .map_err(|e| format!("Failed to read image payload: {e}"))?;

    let mut img =
        image::load_from_memory(&bytes).map_err(|e| format!("Failed to decode image: {e}"))?;

    if img.width() > MAX_IMAGE_WIDTH || img.height() > MAX_IMAGE_HEIGHT {
        img = img.resize(
            MAX_IMAGE_WIDTH,
            MAX_IMAGE_HEIGHT,
            image::imageops::FilterType::Triangle,
        );
    }

    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((rgba.into_raw(), w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_markdown_images_resolves_relative_paths() {
        let md = "\
![Dark](images/preview.png)
![Light](./assets/dark.png)
![Root](/screenshots/main.jpg)
";
        let base = "https://open-vsx.org/api/dracula/theme-dracula/2.24.2/file/";
        let imgs = extract_markdown_images(md, base);
        assert_eq!(
            imgs,
            vec![
                (
                    "https://open-vsx.org/api/dracula/theme-dracula/2.24.2/file/images/preview.png"
                        .to_string(),
                    "Dark".to_string()
                ),
                (
                    "https://open-vsx.org/api/dracula/theme-dracula/2.24.2/file/assets/dark.png"
                        .to_string(),
                    "Light".to_string()
                ),
                (
                    "https://open-vsx.org/api/dracula/theme-dracula/2.24.2/file/screenshots/main.jpg"
                        .to_string(),
                    "Root".to_string()
                ),
            ]
        );
    }

    #[test]
    fn extract_markdown_images_filters_badges_and_svgs() {
        let md = "\
![Build](https://img.shields.io/badge/build-passing-brightgreen)
![Badgen](https://badgen.net/vs-marketplace/v/ns.name)
![Travis](https://travis-ci.org/user/repo.png)
![GHBadge](https://github.com/user/repo/actions/workflows/ci.yml/badge.svg)
![GHBadgeNoExt](https://github.com/user/repo/workflows/ci/badge)
![Vector](assets/logo.svg?sanitize=true)
![Real](https://example.com/screen.png)
";
        let base = "https://open-vsx.org/api/ns/name/1.0.0/file/";
        let imgs = extract_markdown_images(md, base);
        assert_eq!(
            imgs,
            vec![(
                "https://example.com/screen.png".to_string(),
                "Real".to_string()
            )]
        );
    }

    #[test]
    fn extract_markdown_images_converts_github_blob_and_dedups_and_caps() {
        let md = "\
![Shot1](https://github.com/user/repo/blob/main/img1.png)
![Shot1Dup](https://raw.githubusercontent.com/user/repo/main/img1.png)
![Shot2](https://example.com/2.png)
![Shot3](https://example.com/3.png)
<img src=\"https://example.com/4.png\" alt=\"Shot4\" />
![Shot5](https://example.com/5.png)
![Shot6](https://example.com/6.png)
![Shot7](https://example.com/7.png)
";
        let imgs = extract_markdown_images(md, "https://open-vsx.org/api/ns/name/1.0.0/file/");
        assert_eq!(imgs.len(), 6);
        assert_eq!(
            imgs[0],
            (
                "https://raw.githubusercontent.com/user/repo/main/img1.png".to_string(),
                "Shot1".to_string()
            )
        );
        assert_eq!(
            imgs[3],
            ("https://example.com/4.png".to_string(), "Shot4".to_string())
        );
        assert_eq!(
            imgs[5],
            ("https://example.com/6.png".to_string(), "Shot6".to_string())
        );
    }

    #[test]
    fn sort_by_api_and_labels() {
        assert_eq!(SortBy::Downloads.as_api_str(), "downloadCount");
        assert_eq!(SortBy::Relevance.as_api_str(), "relevance");
        assert_eq!(SortBy::Rating.as_api_str(), "rating");
        assert_eq!(SortBy::Recent.as_api_str(), "timestamp");
        assert_eq!(SortBy::Downloads.label(), "Most Popular");
        assert_eq!(SortBy::Relevance.label(), "Relevance");
        assert_eq!(SortBy::Rating.label(), "Highest Rated");
        assert_eq!(SortBy::Recent.label(), "Recently Updated");
    }

    #[test]
    fn icon_only_detection() {
        let mk = |name: &str, display: &str| OpenVsxThemeExt {
            namespace: "pub".into(),
            name: name.into(),
            display_name: display.into(),
            description: String::new(),
            version: "1.0.0".into(),
            download_count: 100,
            average_rating: None,
            download_url: "https://example.com/a.vsix".into(),
            icon_url: None,
        };
        assert!(is_likely_icon_only(&mk("material-icon-theme", "Material Icon Theme")));
        assert!(is_likely_icon_only(&mk("vscode-icons", "vscode-icons")));
        assert!(is_likely_icon_only(&mk("file-icons", "File Icons")));
        assert!(is_likely_icon_only(&mk("fluent-product-icon-theme", "Fluent Icons")));
        assert!(!is_likely_icon_only(&mk("catppuccin-vsc", "Catppuccin for VSCode")));
        assert!(!is_likely_icon_only(&mk("one-dark-color-theme", "One Dark Color Theme")));
        assert!(!is_likely_icon_only(&mk("material-icon-and-color-theme", "Material Icon & Color Theme")));
    }
}
