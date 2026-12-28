use super::{Command, Event, Locale, Worker, background, files, gettext, plain_metadata};
use crate::backend::picture_edit;
use crate::model::{DecodedImage, PictureOrigin, PictureSource};
use crate::paths::AccountDirs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const MAX_PICTURE_BYTES: u64 = 128 * 1024 * 1024;

pub(super) fn command(w: &Worker<'_>, cmd: Command) -> Option<Command> {
    match cmd {
        Command::PrepareClipboardImage(path) => background(w, move |locale| {
            Some(Event::ClipboardImage(
                clipboard_image(&path).map_err(|error| picture_error(locale, &error)),
            ))
        }),
        Command::PreparePicturePreview {
            target,
            width,
            height,
            rgba,
        } => background(w, move |_| {
            Some(Event::PicturePreviewReady {
                target,
                image: picture_edit::preview(width, height, &rgba),
            })
        }),
        Command::InspectPicture { target, path } => background(w, move |locale| {
            Some(Event::PictureInspected {
                target,
                result: read_picture(&path)
                    .and_then(picture_edit::inspect)
                    .map_err(|error| picture_error(locale, &error)),
            })
        }),
        Command::SamplePicture { target, mut origin } => background(w, move |locale| {
            Some(Event::PictureSampled {
                target,
                result: load_origin(&mut origin)
                    .and_then(|()| picture_edit::sample(&origin))
                    .map_err(|error| picture_error(locale, &error)),
            })
        }),
        Command::ApplyPictureEdit { target, mut origin } => {
            let dirs = w.dirs.clone();
            background(w, move |locale| {
                Some(Event::PictureEdited {
                    target,
                    result: dirs
                        .as_ref()
                        .ok_or_else(super::unavailable_directory)
                        .and_then(|dirs| write_edit(&mut origin, dirs))
                        .map_err(|error| picture_error(locale, &error)),
                })
            });
        }
        Command::PicturePreviewReady { target, image } => {
            w.ui.emit(Event::PicturePreviewReady { target, image });
        }
        Command::PictureInspected { target, result } => w.ui.emit(Event::PictureInspected {
            target,
            result: result.map_err(|error| picture_error(w.locale, &error)),
        }),
        Command::PictureSampled { target, result } => {
            w.ui.emit(Event::PictureSampled { target, result });
        }
        Command::PictureEdited { target, result } => w.ui.emit(Event::PictureEdited {
            target,
            result: result.map_err(|error| picture_error(w.locale, &error)),
        }),
        cmd => return Some(cmd),
    }
    None
}

fn clipboard_image(path: &Path) -> Result<DecodedImage, String> {
    let bytes = read_picture(path)?;
    let pixels = crate::bounded_image::decode_photo(&bytes)
        .map_err(|error| format!("This picture could not be read: {error}"))?
        .into_rgba8();
    let (width, height) = pixels.dimensions();
    Ok(DecodedImage {
        width: width as usize,
        height: height as usize,
        bytes: pixels.into_raw(),
    })
}

fn read_picture(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    files::open_file(path)
        .and_then(|file| file.take(MAX_PICTURE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_PICTURE_BYTES {
        return Err("This picture could not be read".into());
    }
    Ok(bytes)
}

fn load_origin(origin: &mut PictureOrigin) -> Result<(), String> {
    if origin.file.is_none()
        && let PictureSource::File(path) = &origin.source
    {
        origin.file = Some(picture_edit::inspect(read_picture(path)?)?.file);
    }
    Ok(())
}

fn write_edit(origin: &mut PictureOrigin, dirs: &AccountDirs) -> Result<PathBuf, String> {
    load_origin(origin)?;
    let media = dirs.media_cache_dir();
    let edited = media.join("edited");
    let prepare = || -> std::io::Result<_> {
        if !plain_metadata(&dirs.cache)?.is_dir() {
            return Err(std::io::Error::from(std::io::ErrorKind::NotADirectory));
        }
        files::ensure_plain_directory(&media)?;
        files::ensure_plain_directory(&edited)?;
        tempfile::tempdir_in(&edited)
    };
    let staging = prepare().map_err(|error| error.to_string())?;
    let staged = picture_edit::write(origin, staging.path())?;
    let name = staged
        .file_name()
        .ok_or_else(super::unavailable_directory)?;
    let target = edited.join(name);
    files::publish_file(&staged, &target).map_err(|error| error.to_string())?;
    Ok(target)
}

pub(super) fn import_wallpaper(source: &Path, state: &Path) -> Result<PathBuf, String> {
    if !plain_metadata(state).is_ok_and(|info| info.is_dir()) {
        return Err(super::unavailable_directory());
    }
    // Read a bounded snapshot of the selected file before handing it to the
    // existing importer. It detects the image format from the contents.
    let bytes = read_picture(source)?;
    let mut staging = tempfile::NamedTempFile::new_in(state).map_err(|error| error.to_string())?;
    staging
        .write_all(&bytes)
        .map_err(|error| error.to_string())?;
    drop(bytes);
    crate::wallpaper::import(staging.path(), state)
}

fn picture_error(locale: Locale, error: &str) -> String {
    match error {
        "This picture could not be read" => {
            gettext(locale, "This picture could not be read").into_owned()
        }
        "This picture is too large to draw on" => {
            gettext(locale, "This picture is too large to draw on").into_owned()
        }
        error => error.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_decodes_the_content_even_without_a_file_extension() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image");
        let pixels = image::RgbaImage::from_pixel(2, 1, image::Rgba([1, 2, 3, 255]));
        pixels
            .save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        let decoded = clipboard_image(&path).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 1));
        assert_eq!(decoded.bytes, [1, 2, 3, 255, 1, 2, 3, 255]);
    }
}
