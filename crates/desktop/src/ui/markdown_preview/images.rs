//! Resolve every preview image before GPUI's ambient asset/HTTP loader sees it.
use super::{MAX_RASTER_PIXELS, MAX_RASTER_SIDE, svg};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui_kit::{App, ImageCacheError, ImageSource, RenderImage, SharedUri, SvgRenderer};
use image::{DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, Limits};
use pulldown_cmark::{Event, Options, Parser, Tag};
use std::{
    collections::HashMap,
    io::Cursor,
    path::Path,
    sync::{Arc, RwLock},
};
use zevria_presentation::markdown_doc::{
    LocalImageKind, MAX_PREVIEW_IMAGE_BYTES, MAX_PREVIEW_IMAGES_PER_DOC, MarkdownImageRef,
    classify_image_url, extract_image_urls, load_workspace_image,
};

const MAX_DOCUMENT_RASTER_BYTES: usize = 32 * 1024 * 1024;
// The decoder may need scratch space in addition to the final frame.
const MAX_DECODER_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq, Hash)]
enum Key {
    Local(String),
    Data(String),
}

type CachedImage = Result<Arc<RenderImage>, &'static str>;

#[derive(Default)]
pub(super) struct PreviewImageStore(RwLock<Option<HashMap<Key, CachedImage>>>);

impl PreviewImageStore {
    pub fn load(&self, root: &Path, path: &str, source: &str, renderer: SvgRenderer, scale: f32) {
        // The offset parser covers multiline images/references; the portable
        // scan also finds inline HTML images accepted by Kit.
        let opts =
            Options::ENABLE_YAML_STYLE_METADATA_BLOCKS | Options::ENABLE_GFM | Options::ENABLE_MATH;
        let mut result = HashMap::new();
        let parsed = Parser::new_ext(source, opts).filter_map(|event| match event {
            Event::Start(Tag::Image { dest_url, .. }) => Some(dest_url.into_string()),
            _ => None,
        });
        let mut bytes = 0;
        for url in parsed.chain(extract_image_urls(source)) {
            let key = match classify_image_url(path, &url) {
                MarkdownImageRef::WorkspaceRelative(path) => Key::Local(path),
                MarkdownImageRef::DataUri => Key::Data(url.trim().to_owned()),
                _ => continue,
            };
            if result.len() == MAX_PREVIEW_IMAGES_PER_DOC {
                break;
            }
            if result.contains_key(&key) {
                continue;
            }
            let value = if bytes >= MAX_DOCUMENT_RASTER_BYTES {
                Err("Document image limit reached")
            } else {
                let decoded =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &key {
                        Key::Local(path) => {
                            load_workspace_image(root, path).ok().and_then(|image| {
                                decode(image.kind, &image.bytes, renderer.clone(), scale)
                            })
                        }
                        Key::Data(uri) => decode_data(uri, renderer.clone(), scale),
                    }))
                    .ok()
                    .flatten();
                match decoded {
                    Some(image) => {
                        let len = image.as_bytes(0).map_or(0, <[u8]>::len);
                        if bytes + len <= MAX_DOCUMENT_RASTER_BYTES {
                            bytes += len;
                            Ok(image)
                        } else {
                            Err("Document image limit reached")
                        }
                    }
                    None => Err("Image is unavailable or exceeds the preview limit"),
                }
            };
            result.insert(key, value);
        }
        *self.0.write().unwrap() = Some(result);
    }

    pub fn resolve(&self, path: &str, url: &SharedUri) -> ImageSource {
        let key = match classify_image_url(path, url.as_ref()) {
            MarkdownImageRef::DataUri => Key::Data(url.trim().to_owned()),
            MarkdownImageRef::WorkspaceRelative(path) => Key::Local(path),
            MarkdownImageRef::BlockedRemote => return failed("Remote images are blocked"),
            MarkdownImageRef::Unsupported => {
                return failed("Only workspace images and image data URLs are allowed");
            }
        };
        match self.0.read().unwrap().as_ref() {
            None => ImageSource::Custom(Arc::new(|_, _| None)),
            Some(loaded) => match loaded.get(&key) {
                Some(Ok(image)) => ImageSource::Render(image.clone()),
                Some(Err(message)) => failed(message),
                None => failed("Image not available in this preview"),
            },
        }
    }

    pub fn release(&self, cx: &mut App) {
        if let Some(images) = self.0.write().unwrap().take() {
            for image in images.into_values().flatten() {
                cx.drop_image(image, None);
            }
        }
    }
}

fn failed(message: &'static str) -> ImageSource {
    let error = Arc::new(anyhow::anyhow!(message));
    ImageSource::Custom(Arc::new(move |_, _| {
        Some(Err(ImageCacheError::Other(error.clone())))
    }))
}

fn decode_data(uri: &str, renderer: SvgRenderer, scale: f32) -> Option<Arc<RenderImage>> {
    let (_, rest) = uri.split_once(':')?;
    let (header, data) = rest.split_once(',')?;
    const MAX_DATA_HEADER_BYTES: usize = 64;
    const MAX_BASE64_BYTES: usize = 4 * MAX_PREVIEW_IMAGE_BYTES.div_ceil(3);
    if header.len() > MAX_DATA_HEADER_BYTES || data.len() > MAX_BASE64_BYTES {
        return None;
    }
    let header = header.to_ascii_lowercase();
    let kind = match header.strip_suffix(";base64")? {
        "image/png" => LocalImageKind::Png,
        "image/jpeg" | "image/jpg" => LocalImageKind::Jpeg,
        "image/gif" => LocalImageKind::Gif,
        "image/webp" => LocalImageKind::Webp,
        "image/bmp" => LocalImageKind::Bmp,
        "image/tiff" => LocalImageKind::Tiff,
        "image/svg+xml" => LocalImageKind::Svg,
        _ => return None,
    };
    let bytes = STANDARD.decode(data).ok()?;
    (bytes.len() <= MAX_PREVIEW_IMAGE_BYTES)
        .then(|| decode(kind, &bytes, renderer, scale))
        .flatten()
}

fn decode(
    kind: LocalImageKind,
    bytes: &[u8],
    renderer: SvgRenderer,
    scale: f32,
) -> Option<Arc<RenderImage>> {
    let format = match kind {
        LocalImageKind::Png => ImageFormat::Png,
        LocalImageKind::Jpeg => ImageFormat::Jpeg,
        LocalImageKind::Gif => ImageFormat::Gif,
        LocalImageKind::Webp => ImageFormat::WebP,
        LocalImageKind::Bmp => ImageFormat::Bmp,
        LocalImageKind::Tiff => ImageFormat::Tiff,
        LocalImageKind::Svg => return svg::render(bytes, renderer, scale, true),
    };
    // Decode a bounded still frame directly rather than passing untrusted
    // compressed bytes to GPUI's animated asset decoder (all frames in memory).
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_RASTER_SIDE);
    limits.max_image_height = Some(MAX_RASTER_SIDE);
    limits.max_alloc = Some(MAX_DECODER_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > MAX_RASTER_PIXELS || w == 0 || h == 0 {
        return None;
    }
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    let mut rgba = image.into_rgba8();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([Frame::new(rgba)])))
}
