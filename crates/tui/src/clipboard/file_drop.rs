//! Prepare Windows CF_HDROP files only after the clipboard has been closed.
use super::ClipboardResult;
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};
use zevria_content::{
    UserPrompt,
    image_preparation::{self, IMAGE_FILE_HEADER_BYTES, MAX_IMAGE_SOURCE_BYTES, PreparedImage},
    prompt::MAX_PROMPT_IMAGES,
};
use zevria_foundation::windows_io;

pub(super) fn prepare(paths: Vec<PathBuf>) -> ClipboardResult {
    if paths.len() > MAX_PROMPT_IMAGES {
        return file_error(
            MAX_PROMPT_IMAGES + 1,
            "a paste may contain at most eight images",
        );
    }
    let mut images: Vec<PreparedImage> = Vec::with_capacity(paths.len());
    for (index, path) in paths.into_iter().enumerate() {
        let number = index + 1;
        let file = match open_file(&path) {
            Ok(file) => file,
            Err(error) => return file_error(number, open_error(error)),
        };
        let image = match prepare_source(file) {
            Ok(image) => image,
            Err(reason) => return file_error(number, reason),
        };
        images.push(image);
        if let Err(reason) = UserPrompt::validate_images(images.iter().map(|item| &item.image)) {
            return file_error(number, reason);
        }
    }
    ClipboardResult::FileImages(images)
}

fn file_error(index: usize, reason: impl std::fmt::Display) -> ClipboardResult {
    ClipboardResult::Error(format!("Clipboard file {index}: {reason}"))
}

fn open_file(path: &Path) -> io::Result<File> {
    let path = windows_io::normalize_disk_path(path)?;
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("expected a file path"));
    };
    let directory = windows_io::open_directory(parent)?;
    windows_io::open_relative(&directory, name, false, false)
}

fn open_error(error: io::Error) -> &'static str {
    // Never display the path or raw OS errors from an untrusted clipboard list.
    match error.kind() {
        io::ErrorKind::NotFound => "file no longer exists; copy it again or save a local copy",
        io::ErrorKind::PermissionDenied => {
            "file access was denied; save a readable local copy and retry"
        }
        _ => {
            "not a readable regular file on a local NTFS or ReFS drive; save a local copy and retry"
        }
    }
}

pub(super) fn prepare_source(mut file: impl Read) -> Result<PreparedImage, String> {
    const READ_ERROR: &str = "could not read the file; copy it again or save a readable local copy";
    let mut bytes = Vec::with_capacity(IMAGE_FILE_HEADER_BYTES);
    (&mut file)
        .take(IMAGE_FILE_HEADER_BYTES as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| READ_ERROR)?;
    image_preparation::file_header_mime(&bytes).map_err(|error| error.to_string())?;
    // Continue from the same protected handle. One extra byte detects an
    // oversized file even if its length changes while it is being read.
    file.take((MAX_IMAGE_SOURCE_BYTES + 1 - bytes.len()) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| READ_ERROR)?;
    image_preparation::prepare_file_bytes(bytes).map_err(|error| error.to_string())
}
