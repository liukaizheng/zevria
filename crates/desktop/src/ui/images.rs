//! Native image ingress shared by the main and Side Chat composers.
use super::{style, theme::palette};
use crate::controller::{
    ImageAttachmentTarget, SessionController, check_image_bytes, check_image_count,
};
use gpui_kit::{
    assets::IconName as Lucide,
    component::{
        Disableable, Sizable,
        button::{Button, ButtonVariants},
        resolve_icon_path,
    },
    *,
};
use std::{
    io::{Cursor, Read},
    path::PathBuf,
};
use zevria_content::{
    PromptImage,
    image_preparation::{MAX_IMAGE_SOURCE_BYTES, prepare_file_bytes, prepare_rgba},
    prompt::{MAX_IMAGE_PIXELS, MAX_PROMPT_IMAGES},
};
use zevria_foundation::SideChatId;

pub(super) type Target = Option<SideChatId>;

enum Source {
    File(PathBuf),
    Clipboard(Vec<u8>),
}

pub(super) fn attach_button(id: &'static str, editable: bool, cx: &App) -> Button {
    let t = palette(cx);
    let ink = if editable {
        t.text.secondary
    } else {
        t.text.muted.alpha(0.55)
    };
    Button::new(id)
        .ghost()
        .xsmall()
        .size(px(super::composer::ICON_ACTION_SIZE))
        .tooltip("Attach images")
        .accessibility_label("Attach images")
        .disabled(!editable)
        .child(
            svg()
                .path(resolve_icon_path(Lucide::Paperclip.path(), cx))
                .text_color(ink)
                .size(px(style::ICON_INLINE))
                .with_transformation(Transformation::rotate(radians(
                    -std::f32::consts::FRAC_PI_4,
                ))),
        )
}

pub(super) fn choose(controller: Entity<SessionController>, target: Target, cx: &mut App) {
    let Some(attachment) = controller.update(cx, |c, cx| c.begin_image_dialog(target, cx)) else {
        return;
    };
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some("Attach images".into()),
    });
    let controller = controller.downgrade();
    cx.spawn(async move |cx| {
        let paths = paths.await;
        let Some(controller) = controller.upgrade() else {
            return;
        };
        if !controller.update(cx, |c, cx| c.finish_image_dialog(attachment, cx)) {
            return;
        }
        match paths {
            Ok(Ok(Some(paths))) => {
                cx.update(|cx| {
                    prepare(
                        controller,
                        attachment,
                        paths.into_iter().map(Source::File).collect(),
                        cx,
                    )
                });
            }
            Ok(Err(error)) => {
                controller.update(cx, |c, cx| {
                    c.finish_image_attachment(
                        attachment,
                        Err(format!("Could not open the image picker: {error}")),
                        cx,
                    )
                });
            }
            _ => {}
        }
    })
    .detach();
}

pub(super) fn paste(
    controller: &Entity<SessionController>,
    target: Target,
    clipboard: &ClipboardItem,
    cx: &mut App,
) -> bool {
    let Some(attachment) = controller.read(cx).image_attachment_target(target) else {
        return false;
    };
    let mut sources = Vec::new();
    for entry in clipboard.entries() {
        match entry {
            ClipboardEntry::Image(image) => {
                if let Err(error) = check_source_bytes(image.bytes.len()) {
                    controller.update(cx, |c, cx| {
                        c.finish_image_attachment(
                            attachment,
                            Err(format!("Clipboard {error}.")),
                            cx,
                        )
                    });
                    return true;
                }
                sources.push(Source::Clipboard(image.bytes.clone()));
            }
            ClipboardEntry::ExternalPaths(paths) => sources.extend(
                paths
                    .0
                    .iter()
                    .filter(|path| {
                        path.extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| {
                                matches!(
                                    ext.to_ascii_lowercase().as_str(),
                                    "png"
                                        | "jpg"
                                        | "jpeg"
                                        | "webp"
                                        | "gif"
                                        | "tiff"
                                        | "tif"
                                        | "bmp"
                                )
                            })
                    })
                    .cloned()
                    .map(Source::File),
            ),
            ClipboardEntry::String(_) => {}
        }
        if sources.len() > MAX_PROMPT_IMAGES {
            break;
        }
    }
    if sources.is_empty() {
        return false;
    }
    prepare(controller.clone(), attachment, sources, cx);
    true
}

pub(super) fn drop_paths(
    controller: &Entity<SessionController>,
    target: Target,
    paths: Vec<PathBuf>,
    cx: &mut App,
) {
    if let Some(attachment) = controller.read(cx).image_attachment_target(target) {
        prepare(
            controller.clone(),
            attachment,
            paths.into_iter().map(Source::File).collect(),
            cx,
        );
    }
}

fn prepare(
    controller: Entity<SessionController>,
    attachment: ImageAttachmentTarget,
    sources: Vec<Source>,
    cx: &mut App,
) {
    if sources.is_empty() {
        return;
    }
    let job = cx
        .background_executor()
        .spawn(async move { decode(sources) });
    let controller = controller.downgrade();
    cx.spawn(async move |cx| {
        let result = job.await;
        let _ = controller.update(cx, |c, cx| {
            c.finish_image_attachment(attachment, result, cx)
        });
    })
    .detach();
}

fn decode(sources: Vec<Source>) -> Result<Vec<PromptImage>, String> {
    check_image_count(sources.len())?;
    let mut images = Vec::with_capacity(sources.len());
    let mut total = 0;
    for source in sources {
        let (name, bytes) = match source {
            Source::File(path) => {
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                if !path.is_file() {
                    return Err(format!("{name} is not a regular file."));
                }
                let mut bytes = Vec::new();
                std::fs::File::open(&path)
                    .and_then(|file| {
                        file.take(MAX_IMAGE_SOURCE_BYTES as u64 + 1)
                            .read_to_end(&mut bytes)
                    })
                    .map_err(|error| format!("Could not read {name}: {error}"))?;
                (name, bytes)
            }
            Source::Clipboard(bytes) => ("clipboard image".into(), bytes),
        };
        let image =
            decode_image(bytes).map_err(|error| format!("Could not attach {name}: {error}"))?;
        total += image.encoded_len();
        check_image_bytes(total)?;
        images.push(image);
    }
    Ok(images)
}

fn check_source_bytes(len: usize) -> Result<(), String> {
    if len > MAX_IMAGE_SOURCE_BYTES {
        return Err(format!(
            "image exceeds {} MiB",
            MAX_IMAGE_SOURCE_BYTES / (1024 * 1024)
        ));
    }
    Ok(())
}

fn check_pixels(width: u32, height: u32) -> anyhow::Result<()> {
    anyhow::ensure!(
        u64::from(width) * u64::from(height) <= MAX_IMAGE_PIXELS,
        "image has too many pixels"
    );
    Ok(())
}

fn decode_image(bytes: Vec<u8>) -> anyhow::Result<PromptImage> {
    check_source_bytes(bytes.len()).map_err(anyhow::Error::msg)?;
    match image::guess_format(&bytes) {
        Ok(format @ (image::ImageFormat::Tiff | image::ImageFormat::Bmp)) => {
            let (w, h) =
                image::ImageReader::with_format(Cursor::new(&bytes), format).into_dimensions()?;
            check_pixels(w, h)?;
            let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
            let mut limits = image::Limits::default();
            limits.max_alloc = Some(MAX_IMAGE_PIXELS * size_of::<[u8; 4]>() as u64);
            reader.limits(limits);
            let rgba = reader.decode()?.into_rgba8();
            Ok(prepare_rgba(w as usize, h as usize, rgba.as_raw())?.image)
        }
        _ => Ok(prepare_file_bytes(bytes)?.image),
    }
}

#[cfg(test)]
mod tests {
    use super::{Cursor, decode_image};

    #[test]
    fn attachment_limits_are_inclusive_and_keep_their_messages() {
        assert!(super::check_image_count(8).is_ok());
        assert_eq!(
            super::check_image_count(9).unwrap_err(),
            "Attach at most 8 images per message."
        );
        assert!(super::check_image_bytes(20 * 1024 * 1024).is_ok());
        assert_eq!(
            super::check_image_bytes(20 * 1024 * 1024 + 1).unwrap_err(),
            "Images exceed the 20 MiB per-message limit."
        );
        assert!(super::check_source_bytes(32 * 1024 * 1024).is_ok());
        assert_eq!(
            super::check_source_bytes(32 * 1024 * 1024 + 1).unwrap_err(),
            "image exceeds 32 MiB"
        );
        assert!(super::check_pixels(8000, 5000).is_ok());
        assert_eq!(
            super::check_pixels(8000, 5001).unwrap_err().to_string(),
            "image has too many pixels"
        );
    }

    #[test]
    fn native_clipboard_rasters_are_prepared_for_prompt_storage() {
        let raster = image::DynamicImage::new_rgba8(3, 2);
        for format in [image::ImageFormat::Tiff, image::ImageFormat::Bmp] {
            let mut bytes = Cursor::new(Vec::new());
            raster.write_to(&mut bytes, format).unwrap();
            let image = decode_image(bytes.into_inner()).unwrap();
            assert_eq!(image.dimensions(), (3, 2));
            assert_eq!(image.mime_type(), "image/png");
        }
    }
}
