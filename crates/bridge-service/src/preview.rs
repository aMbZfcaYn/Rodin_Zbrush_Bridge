use std::fs;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::Path;

use image::codecs::png::PngEncoder;
use image::imageops;
use image::{ExtendedColorType, ImageBuffer, ImageEncoder, ImageReader, Limits, Rgba};

const MAX_SOURCE_DIMENSION: u32 = 16_384;
const MAX_ALLOCATION: u64 = 256 * 1024 * 1024;
const PREVIEW_EDGE: u32 = 512;

#[derive(Debug)]
pub enum PreviewError {
    Io(io::Error),
    Image(image::ImageError),
    InvalidOutput,
}

impl From<io::Error> for PreviewError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<image::ImageError> for PreviewError {
    fn from(value: image::ImageError) -> Self {
        Self::Image(value)
    }
}

pub fn generate_preview(input: &Path, output: &Path) -> Result<(), PreviewError> {
    let source = fs::File::open(input)?;
    let mut reader = ImageReader::new(BufReader::new(source)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_DIMENSION);
    limits.max_image_height = Some(MAX_SOURCE_DIMENSION);
    limits.max_alloc = Some(MAX_ALLOCATION);
    reader.limits(limits);
    let image = reader.decode()?;
    let thumbnail = image.thumbnail(PREVIEW_EDGE, PREVIEW_EDGE).to_rgba8();
    let mut preview = ImageBuffer::from_pixel(PREVIEW_EDGE, PREVIEW_EDGE, Rgba([32, 32, 32, 255]));
    let offset_x = i64::from((PREVIEW_EDGE - thumbnail.width()) / 2);
    let offset_y = i64::from((PREVIEW_EDGE - thumbnail.height()) / 2);
    imageops::overlay(&mut preview, &thumbnail, offset_x, offset_y);

    let parent = output.parent().ok_or(PreviewError::InvalidOutput)?;
    fs::create_dir_all(parent)?;
    let temporary = output.with_extension("preview.tmp");
    let file = fs::File::create(&temporary)?;
    let mut writer = BufWriter::new(file);
    PngEncoder::new(&mut writer).write_image(
        preview.as_raw(),
        preview.width(),
        preview.height(),
        ExtendedColorType::Rgba8,
    )?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    drop(writer);
    if output.exists() {
        fs::remove_file(output)?;
    }
    fs::rename(temporary, output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GenericImageView, ImageBuffer, Rgb};

    #[test]
    fn preview_is_bounded_and_invalid_images_fail() {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "rodin-preview-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).expect("create temp root");
        let input = root.join("input.png");
        let output = root.join("output.png");
        ImageBuffer::from_pixel(1_024, 256, Rgb([1_u8, 2, 3]))
            .save(&input)
            .expect("save input");
        generate_preview(&input, &output).expect("generate preview");
        let preview = image::open(&output).expect("open preview");
        assert_eq!((preview.width(), preview.height()), (512, 512));
        assert_eq!(preview.get_pixel(0, 0), Rgba([32, 32, 32, 255]));
        assert_eq!(preview.get_pixel(256, 256), Rgba([1, 2, 3, 255]));

        let invalid = root.join("invalid.png");
        fs::write(&invalid, b"not an image").expect("write invalid image");
        assert!(generate_preview(&invalid, &output).is_err());
        fs::remove_dir_all(root).expect("remove temp root");
    }
}
