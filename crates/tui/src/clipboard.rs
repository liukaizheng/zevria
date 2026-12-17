//! Explicit native reads only. OSC 52 writes and terminal paste remain separate.
//!
//! arboard 3.6.1 supports clipboard instances on non-main threads on macOS,
//! Windows, X11 and Wayland. Windows operations must not run concurrently.
//! The global permit survives UI/session replacement and timeout: a blocked
//! native call never allows another replacement thread to enter the backend.
#[cfg(windows)]
use std::path::PathBuf;
use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::mpsc;
use zevria_content::{
    PromptImage,
    image_preparation::{self, ImagePreparation},
};

#[cfg(any(windows, test))]
use zevria_content::image_preparation::PreparedImage;

#[cfg(windows)]
mod file_drop;

static NATIVE_ACTIVE: LazyLock<Arc<AtomicBool>> =
    LazyLock::new(|| Arc::new(AtomicBool::new(false)));
pub(crate) const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Clone, Copy)]
pub(crate) enum ClipboardRequest {
    Composer,
    SideChatExcerpt,
}

#[derive(Debug)]
pub(crate) enum ClipboardResult {
    Image(PromptImage),
    ResizedImage(PromptImage, ImagePreparation),
    #[cfg(any(windows, test))]
    FileImages(Vec<PreparedImage>),
    Text(String),
    Empty,
    Error(String),
}

pub(crate) struct Bitmap {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}
pub(crate) trait ClipboardBackend {
    #[cfg(windows)]
    fn file_list(&mut self) -> Result<Vec<PathBuf>, ()>;
    fn image(&mut self) -> Result<Option<Bitmap>, ()>;
    fn text(&mut self) -> Result<Option<String>, ()>;
}
struct Native(arboard::Clipboard);
impl ClipboardBackend for Native {
    #[cfg(windows)]
    fn file_list(&mut self) -> Result<Vec<PathBuf>, ()> {
        // arboard opens and closes the Windows clipboard within this get.
        match self.0.get().file_list() {
            Ok(paths) => Ok(paths),
            Err(arboard::Error::ContentNotAvailable) => Ok(Vec::new()),
            Err(_) => Err(()),
        }
    }
    fn image(&mut self) -> Result<Option<Bitmap>, ()> {
        match self.0.get_image() {
            Ok(image) => Ok(Some(Bitmap {
                width: image.width,
                height: image.height,
                rgba: image.bytes.into_owned(),
            })),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(_) => Err(()),
        }
    }
    fn text(&mut self) -> Result<Option<String>, ()> {
        match self.0.get_text() {
            Ok(text) => Ok(Some(text)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(_) => Err(()),
        }
    }
}
fn read(backend: &mut impl ClipboardBackend, request: ClipboardRequest) -> ClipboardResult {
    let files_inaccessible = match request {
        #[cfg(windows)]
        ClipboardRequest::Composer => match backend.file_list() {
            Ok(paths) if !paths.is_empty() => return file_drop::prepare(paths),
            Ok(_) => false,
            Err(()) => true,
        },
        _ => false,
    };
    let image = backend.image();
    if let Ok(Some(bitmap)) = image {
        return match image_preparation::prepare_rgba(bitmap.width, bitmap.height, &bitmap.rgba) {
            Ok(prepared) => match prepared.preparation {
                Some(metadata) => ClipboardResult::ResizedImage(prepared.image, metadata),
                None => ClipboardResult::Image(prepared.image),
            },
            Err(error) => ClipboardResult::Error(error.to_string()),
        };
    }
    match backend.text() {
        Ok(Some(text)) if !text.is_empty() => ClipboardResult::Text(text),
        Ok(_) if image.is_ok() && !files_inaccessible => ClipboardResult::Empty,
        _ => ClipboardResult::Error("Could not read image or text from the native clipboard. Check desktop/SSH access and retry.".into()),
    }
}

pub(crate) struct ClipboardService {
    active: Arc<AtomicBool>,
    sender: mpsc::Sender<(u64, ClipboardResult)>,
    pub receiver: mpsc::Receiver<(u64, ClipboardResult)>,
}
impl ClipboardService {
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::channel(1);
        Self {
            active: NATIVE_ACTIVE.clone(),
            sender,
            receiver,
        }
    }
    pub fn start(&self, id: u64, request: ClipboardRequest) -> bool {
        self.start_operation(id, move || match arboard::Clipboard::new() {
            Ok(clipboard) => read(&mut Native(clipboard), request),
            Err(_) => ClipboardResult::Error(
                "Native clipboard is unavailable in this desktop session.".into(),
            ),
        })
    }
    fn start_operation(
        &self,
        id: u64,
        operation: impl FnOnce() -> ClipboardResult + Send + 'static,
    ) -> bool {
        if self
            .active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let active = self.active.clone();
        let sender = self.sender.clone();
        let result = std::thread::Builder::new()
            .name("zevria-clipboard".into())
            .spawn(move || {
                struct Permit(Arc<AtomicBool>);
                impl Drop for Permit {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::Release);
                    }
                }
                let _permit = Permit(active);
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation))
                    .unwrap_or_else(|_| {
                        ClipboardResult::Error("Native clipboard operation failed.".into())
                    });
                let _ = sender.try_send((id, result));
            });
        if result.is_err() {
            self.active.store(false, Ordering::Release);
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fake {
        #[cfg(windows)]
        files: Result<Vec<PathBuf>, ()>,
        #[cfg(windows)]
        file_reads: usize,
        image: Result<Option<Bitmap>, ()>,
        image_reads: usize,
        text: Result<Option<String>, ()>,
        text_reads: usize,
    }
    impl Default for Fake {
        fn default() -> Self {
            Self {
                #[cfg(windows)]
                files: Ok(Vec::new()),
                #[cfg(windows)]
                file_reads: 0,
                image: Ok(None),
                image_reads: 0,
                text: Ok(None),
                text_reads: 0,
            }
        }
    }
    impl ClipboardBackend for Fake {
        #[cfg(windows)]
        fn file_list(&mut self) -> Result<Vec<PathBuf>, ()> {
            self.file_reads += 1;
            std::mem::replace(&mut self.files, Ok(Vec::new()))
        }
        fn image(&mut self) -> Result<Option<Bitmap>, ()> {
            self.image_reads += 1;
            std::mem::replace(&mut self.image, Ok(None))
        }
        fn text(&mut self) -> Result<Option<String>, ()> {
            self.text_reads += 1;
            self.text.clone()
        }
    }
    fn paste(fake: &mut Fake) -> ClipboardResult {
        read(fake, ClipboardRequest::Composer)
    }

    #[test]
    fn image_preferred_and_validation_does_not_fall_back() {
        let mut fake = Fake {
            image: Ok(Some(Bitmap {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
            })),
            text: Ok(Some("text".into())),
            ..Fake::default()
        };
        assert!(matches!(paste(&mut fake), ClipboardResult::Image(_)));
        assert_eq!(fake.text_reads, 0);
        fake.image = Ok(Some(Bitmap {
            width: 0,
            height: 1,
            rgba: vec![],
        }));
        assert!(matches!(paste(&mut fake), ClipboardResult::Error(_)));
        assert_eq!(fake.text_reads, 0);
    }
    #[test]
    fn oversized_bitmap_succeeds_without_text_fallback() {
        let mut fake = Fake {
            image: Ok(Some(Bitmap {
                width: 1300,
                height: 1100,
                rgba: zevria_content::test_support::entropy_rgba(1300, 1100),
            })),
            text: Ok(Some("must not replace the image".into())),
            ..Fake::default()
        };
        let ClipboardResult::ResizedImage(image, metadata) = paste(&mut fake) else {
            panic!("oversized clipboard must be prepared")
        };
        assert_eq!(fake.text_reads, 0);
        assert_eq!(metadata.original_dimensions, (1300, 1100));
        assert!(image.dimensions().0 < 1300);
        assert!(image_preparation::fits_transport(image.encoded_len()));
    }

    #[tokio::test]
    async fn blocked_backend_retains_the_single_permit_after_receiver_replacement() {
        let mut service = ClipboardService::new();
        service.active = Arc::new(AtomicBool::new(false));
        let (release, wait) = std::sync::mpsc::channel();
        assert!(service.start_operation(1, move || {
            wait.recv().unwrap();
            ClipboardResult::Text("late".into())
        }));
        assert!(!service.start_operation(2, || panic!("second backend must not start")));
        let active = service.active.clone();
        drop(service); // Session retirement/timeout does not free the native permit.
        let mut replacement = ClipboardService::new();
        replacement.active = active.clone();
        assert!(!replacement.start_operation(3, || panic!("old backend still active")));
        release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while active.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(replacement.start_operation(4, || ClipboardResult::Empty));
        let (id, result) = replacement.receiver.recv().await.unwrap();
        assert_eq!(id, 4);
        assert!(matches!(result, ClipboardResult::Empty));
    }

    #[test]
    fn text_fallback_after_absence_and_error() {
        for image in [Ok(None), Err(())] {
            let mut fake = Fake {
                image,
                text: Ok(Some("/path/is/text".into())),
                ..Fake::default()
            };
            assert!(
                matches!(paste(&mut fake), ClipboardResult::Text(text) if text == "/path/is/text")
            );
            assert_eq!(fake.text_reads, 1);
        }
        let mut fake = Fake::default();
        assert!(matches!(paste(&mut fake), ClipboardResult::Empty));
        fake.image = Err(());
        assert!(matches!(paste(&mut fake), ClipboardResult::Error(_)));
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use std::{fs, io, io::Read as _, os::windows::fs::OpenOptionsExt as _};
        use zevria_content::{
            image_preparation::{IMAGE_FILE_HEADER_BYTES, MAX_IMAGE_SOURCE_BYTES},
            prompt::MAX_PROMPT_IMAGES,
            test_support::{oversized_animated_gif, padded_png, two_frame_gif},
        };
        use zevria_foundation::windows_process;

        fn file_images(result: ClipboardResult) -> Vec<PreparedImage> {
            let ClipboardResult::FileImages(images) = result else {
                panic!("expected file images, got {result:?}");
            };
            images
        }

        fn file_error(result: ClipboardResult, index: usize, reason: &str) {
            let ClipboardResult::Error(error) = result else {
                panic!("expected whole-batch rejection, got {result:?}");
            };
            assert!(
                error.starts_with(&format!("Clipboard file {index}: ")),
                "{error}"
            );
            assert!(error.contains(reason), "{error}");
            assert!(!error.contains("private-name"), "diagnostic leaked a path");
        }

        fn bitmap() -> Bitmap {
            Bitmap {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
            }
        }

        #[test]
        fn file_drop_only_keeps_both_gif_frames_and_original_bytes() {
            let dir = tempfile::tempdir().unwrap();
            let gif = two_frame_gif();
            let paths = ["动图", "animated.gif"].map(|name| {
                let path = dir.path().join(name);
                fs::write(&path, &gif).unwrap();
                path
            });
            let mut fake = Fake {
                files: Ok(paths.into()),
                ..Fake::default()
            };
            let images = file_images(paste(&mut fake));
            assert_eq!(images.len(), 2);
            for prepared in images {
                assert_eq!(prepared.image.mime_type(), "image/gif");
                assert_eq!(prepared.image.encoded_bytes(), gif);
                assert!(prepared.preparation.is_none());
            }
            assert_eq!(
                (fake.file_reads, fake.image_reads, fake.text_reads),
                (1, 0, 0)
            );
        }

        #[test]
        fn file_drop_beats_preview_and_text_and_preserves_order_and_duplicates() {
            let dir = tempfile::tempdir().unwrap();
            let png = PromptImage::from_rgba(1, 1, &[1, 2, 3, 255]).unwrap();
            let gif = two_frame_gif();
            let a = dir.path().join("png.tmp");
            let b = dir.path().join("animation.gif");
            fs::write(&a, png.encoded_bytes()).unwrap();
            fs::write(&b, &gif).unwrap();
            let mut fake = Fake {
                files: Ok(vec![a.clone(), b, a]),
                image: Ok(Some(bitmap())),
                text: Ok(Some("accompanying path or prose".into())),
                ..Fake::default()
            };
            let images = file_images(paste(&mut fake));
            let originals = [png.encoded_bytes(), gif.as_slice(), png.encoded_bytes()];
            assert_eq!(
                images
                    .iter()
                    .map(|item| item.image.encoded_bytes())
                    .collect::<Vec<_>>(),
                originals
            );
            assert_eq!(images[0].image.mime_type(), "image/png");
            assert_eq!(
                (fake.file_reads, fake.image_reads, fake.text_reads),
                (1, 0, 0)
            );
        }

        #[test]
        fn empty_or_inaccessible_drop_falls_back_but_access_error_is_not_empty() {
            let mut fake = Fake {
                files: Err(()),
                ..Fake::default()
            };
            assert!(matches!(paste(&mut fake), ClipboardResult::Error(_)));
            assert!(matches!(paste(&mut fake), ClipboardResult::Empty));
            fake.files = Err(());
            fake.image = Ok(Some(bitmap()));
            fake.text = Ok(Some("text".into()));
            assert!(matches!(paste(&mut fake), ClipboardResult::Image(_)));
            fake.files = Err(());
            assert!(matches!(paste(&mut fake), ClipboardResult::Text(text) if text == "text"));
        }

        #[test]
        fn side_chat_excerpt_never_queries_file_drop() {
            let mut fake = Fake {
                files: Ok(vec![PathBuf::from(r"C:\private-name.gif")]),
                text: Ok(Some("excerpt".into())),
                ..Fake::default()
            };
            assert!(
                matches!(read(&mut fake, ClipboardRequest::SideChatExcerpt), ClipboardResult::Text(text) if text == "excerpt")
            );
            assert_eq!(fake.file_reads, 0);
        }

        #[test]
        fn mixed_corrupt_stale_and_nonregular_files_reject_the_entire_drop() {
            let dir = tempfile::tempdir().unwrap();
            let good = dir.path().join("good");
            fs::write(&good, two_frame_gif()).unwrap();
            let bad = dir.path().join("private-name.png");
            let truncated = dir.path().join("private-name.gif");
            fs::write(&bad, b"not an image").unwrap();
            fs::write(&truncated, b"GIF89a").unwrap();
            let unreadable = dir.path().join("private-name-busy.gif");
            fs::write(&unreadable, two_frame_gif()).unwrap();
            let _exclusive = fs::File::options()
                .read(true)
                .share_mode(0)
                .open(&unreadable)
                .unwrap();
            for (path, reason) in [
                (bad, "unsupported image format"),
                (truncated, "invalid image header"),
                (dir.path().join("private-name-missing"), "copy it again"),
                (unreadable, "retry"),
                (dir.path().to_owned(), "retry"),
            ] {
                let mut fake = Fake {
                    files: Ok(vec![good.clone(), path]),
                    image: Ok(Some(bitmap())),
                    text: Ok(Some("fake fallback".into())),
                    ..Fake::default()
                };
                file_error(paste(&mut fake), 2, reason);
                assert_eq!((fake.image_reads, fake.text_reads), (0, 0));
            }
        }

        #[test]
        fn network_device_stream_and_relative_paths_are_not_opened() {
            for path in [
                r"\\file-drop-test.invalid\share\private-name.png",
                r"\\?\UNC\file-drop-test.invalid\share\private-name.png",
                r"\\.\pipe\private-name",
                r"C:\private-name.gif:stream",
                r"C:\NUL.png",
                r"C:\fixture\..\private-name.gif",
                r"C:private-name.gif",
                "private-name.gif",
            ] {
                file_error(
                    file_drop::prepare(vec![path.into()]),
                    1,
                    "local NTFS or ReFS",
                );
            }
        }

        #[test]
        fn directory_reparse_point_is_not_followed() {
            let dir = tempfile::tempdir().unwrap();
            let real = dir.path().join("real");
            fs::create_dir(&real).unwrap();
            fs::write(real.join("private-name.gif"), two_frame_gif()).unwrap();
            let junction = dir.path().join("junction");
            // Junction fixtures work without symlink privileges and stay local.
            let mut command =
                std::process::Command::new(windows_process::system_executable("cmd.exe").unwrap());
            command
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&junction)
                .arg(&real);
            windows_process::configure_captured_std_command(&mut command);
            assert!(
                command.output().unwrap().status.success(),
                "junction fixture setup failed"
            );
            let result = file_drop::prepare(vec![junction.join("private-name.gif")]);
            fs::remove_dir(&junction).unwrap();
            file_error(result, 1, "save a local copy");
        }

        #[test]
        fn count_is_checked_before_open_and_duplicates_count_toward_prepared_bytes() {
            file_error(
                file_drop::prepare(vec!["private-name.invalid".into(); MAX_PROMPT_IMAGES + 1]),
                MAX_PROMPT_IMAGES + 1,
                "at most eight images",
            );
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("private-name.png");
            fs::write(&path, padded_png(3 * 1024 * 1024)).unwrap();
            file_error(file_drop::prepare(vec![path; 7]), 7, "20 MiB");
        }

        #[test]
        fn oversized_animated_file_is_not_flattened_or_changed() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("private-name.gif");
            let gif = oversized_animated_gif();
            fs::write(&path, gif.encoded_bytes()).unwrap();
            file_error(
                file_drop::prepare(vec![path.clone()]),
                1,
                "without losing animation",
            );
            assert_eq!(fs::read(&path).unwrap(), gif.encoded_bytes());
        }

        #[test]
        fn source_reader_stops_at_the_header_or_the_source_limit_plus_one() {
            struct Counted<R> {
                source: R,
                consumed: usize,
            }
            impl<R: io::Read> io::Read for Counted<R> {
                fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                    let count = self.source.read(buffer)?;
                    self.consumed += count;
                    Ok(count)
                }
            }
            for (header, limit, reason) in [
                (
                    b"not an image".as_slice(),
                    IMAGE_FILE_HEADER_BYTES,
                    "unsupported image format",
                ),
                (b"GIF89a".as_slice(), MAX_IMAGE_SOURCE_BYTES + 1, "32 MiB"),
            ] {
                let mut reader = Counted {
                    source: header.chain(io::repeat(0)),
                    consumed: 0,
                };
                let error = file_drop::prepare_source(&mut reader).unwrap_err();
                assert!(error.contains(reason), "{error}");
                assert_eq!(reader.consumed, limit);
            }
        }
    }
}
