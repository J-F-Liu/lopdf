use crate::*;
use crate::{Dictionary, Stream};

#[cfg(feature = "embed_image")]
use image::{self, ColorType, ImageFormat};

#[cfg(feature = "embed_image")]
use std::path::Path;

#[cfg(feature = "embed_image")]
use crate::Result;

#[derive(Debug, Clone)]
pub struct PdfImage<'a> {
    pub id: ObjectId,
    pub width: i64,
    pub height: i64,
    pub color_space: Option<String>,
    pub filters: Option<Vec<String>>,
    pub bits_per_component: Option<i64>,
    /// Image Data
    pub content: &'a [u8],
    /// Origin Stream Dictionary
    pub origin_dict: &'a Dictionary,
}

pub fn form(boundingbox: Vec<f32>, matrix: Vec<f32>, content: Vec<u8>) -> Stream {
    let mut dict = Dictionary::new();
    dict.set("Type", Object::Name(b"XObject".to_vec()));
    dict.set("Subtype", Object::Name(b"Form".to_vec()));
    dict.set(
        "BBox",
        Object::Array(boundingbox.into_iter().map(Object::from).collect()),
    );
    dict.set("Matrix", Object::Array(matrix.into_iter().map(Object::from).collect()));
    let mut xobject = Stream::new(dict, content);
    // Ignore any compression error.
    let _ = xobject.compress();
    xobject
}

#[cfg(feature = "embed_image")]
pub fn image<P: AsRef<Path>>(path: P) -> Result<Stream> {
    use std::fs::File;
    use std::io::prelude::*;

    let mut file = File::open(&path)?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer)?;

    image_from(buffer)
}

#[cfg(feature = "embed_image")]
pub fn image_from(buffer: Vec<u8>) -> Result<Stream> {
    let ((width, height), color_type) = get_dimensions_and_color_type(&buffer)?;

    let (bpc, color_space) = match color_type {
        // 8-bit per channel types
        ColorType::L8 => (8, b"DeviceGray".to_vec()),
        ColorType::La8 => (8, b"DeviceGray".to_vec()),
        ColorType::Rgb8 => (8, b"DeviceRGB".to_vec()),
        ColorType::Rgba8 => (8, b"DeviceRGB".to_vec()),
        // 16-bit per channel types
        ColorType::L16 => (16, b"DeviceGray".to_vec()),
        ColorType::La16 => (16, b"DeviceGray".to_vec()),
        ColorType::Rgb16 => (16, b"DeviceRGB".to_vec()),
        ColorType::Rgba16 => (16, b"DeviceRGB".to_vec()),
        // f32 not supported, maybe JPXDecode?
        ColorType::Rgb32F => return Err(Error::Unimplemented("ColorType::Rgb32F is not supported")),
        ColorType::Rgba32F => return Err(Error::Unimplemented("ColorType::Rgba32F is not supported")),
        // The above ColorType is all the types currently supported by the image crate
        // But ColorType is #[non_exhaustive], there may be new types supported in the future
        _ => {
            return Err(Error::Unimplemented(
                "The image crate supports a new color type, but lopdf has not been updated yet",
            ));
        }
    };

    let mut dict = Dictionary::new();
    dict.set("Type", Object::Name(b"XObject".to_vec()));
    dict.set("Subtype", Object::Name(b"Image".to_vec()));
    dict.set("Width", width);
    dict.set("Height", height);
    dict.set("ColorSpace", Object::Name(color_space));
    dict.set("BitsPerComponent", bpc);

    let format = image::guess_format(&buffer)?;
    if format == ImageFormat::Jpeg {
        // The image crate reports a JPEG with four components as RGB, which it decodes it to.
        if let Some((4, inverted)) = jpeg_components(&buffer) {
            dict.set("ColorSpace", Object::Name(b"DeviceCMYK".to_vec()));
            if inverted {
                dict.set("Decode", [1, 0, 1, 0, 1, 0, 1, 0].map(Object::from).to_vec());
            }
        }
        // JPEG do not need to be decoded
        dict.set("Filter", Object::Name(b"DCTDecode".to_vec()));
        Ok(Stream::new(dict, buffer))
    } else {
        // Other formats need to be decoded
        let img = image::load_from_memory(&buffer)?;
        let content = match img.color() {
            // can be used directly
            ColorType::L8 => img.into_bytes(),
            // need to remove alpha channel
            ColorType::La8 => img
                .into_luma_alpha8()
                .pixels()
                .map(|pixel| on_white(pixel.0[0], pixel.0[1], u8::MAX) as u8)
                .collect(),
            // can be used directly
            ColorType::Rgb8 => img.into_bytes(),
            // need to remove alpha channel
            ColorType::Rgba8 => img
                .into_rgba8()
                .pixels()
                .flat_map(|&image::Rgba([r, g, b, a])| [r, g, b].map(|sample| on_white(sample, a, u8::MAX) as u8))
                .collect(),
            // need to convert each 16-bit pixel to big-endian bytes
            ColorType::L16 => img
                .into_luma16()
                .into_raw()
                .iter()
                .flat_map(|&pixel| pixel.to_be_bytes()) // convert each 16-bit pixel to big-endian bytes
                .collect(),
            // need to remove alpha channel, then convert each 16-bit pixel to big-endian bytes
            ColorType::La16 => img
                .into_luma_alpha16()
                .pixels()
                .map(|pixel| on_white(pixel.0[0], pixel.0[1], u16::MAX) as u16)
                .flat_map(u16::to_be_bytes) // convert each 16-bit pixel to big-endian bytes
                .collect(),
            // need to convert each 16-bit pixel to big-endian bytes
            ColorType::Rgb16 => img
                .into_rgb16()
                .into_raw()
                .iter()
                .flat_map(|&pixel| pixel.to_be_bytes()) // convert each 16-bit pixel to big-endian bytes
                .collect(),
            // need to remove alpha channel, then convert each 16-bit pixel to big-endian bytes
            ColorType::Rgba16 => img
                .into_rgba16()
                .pixels()
                .flat_map(|&image::Rgba([r, g, b, a])| [r, g, b].map(|sample| on_white(sample, a, u16::MAX) as u16))
                .flat_map(u16::to_be_bytes) // convert each 16-bit pixel to big-endian bytes
                .collect(),
            // f32 not supported, maybe JPXDecode?
            ColorType::Rgb32F => return Err(Error::Unimplemented("ColorType::Rgb32F is not supported")),
            ColorType::Rgba32F => return Err(Error::Unimplemented("ColorType::Rgba32F is not supported")),
            // The above ColorType is all the types currently supported by the image crate
            // But ColorType is #[non_exhaustive], there may be new types supported in the future
            _ => {
                return Err(Error::Unimplemented(
                    "The image library supports a new color type, but lopdf has not been updated yet",
                ));
            }
        };

        let mut img_object = Stream::new(dict, content);
        // Ignore any compression error.
        let _ = img_object.compress();
        Ok(img_object)
    }
}

/// A sample of a pixel with the given alpha, painted on white. The image has no alpha channel in
/// the PDF, and the color stored for a transparent pixel is arbitrary, often black.
#[cfg(feature = "embed_image")]
fn on_white(sample: impl Into<u32>, alpha: impl Into<u32>, max: impl Into<u32>) -> u32 {
    let (sample, alpha, max) = (sample.into(), alpha.into(), max.into());
    (sample * alpha + max * (max - alpha) + max / 2) / max
}

/// The number of components in the frame header of a JPEG, and whether an Adobe marker (APP14)
/// comes before it. Adobe writes CMYK samples inverted, so that 0 is full ink.
#[cfg(feature = "embed_image")]
fn jpeg_components(jpeg: &[u8]) -> Option<(u8, bool)> {
    let mut adobe = false;
    // The segments start after the SOI marker.
    let mut rest = jpeg.get(2..)?;
    while let [0xFF, marker, tail @ ..] = rest {
        if *marker == 0xFF {
            // A marker can have fill bytes before it.
            rest = &rest[1..];
            continue;
        }
        let length = usize::from(u16::from_be_bytes([*tail.first()?, *tail.get(1)?]));
        let segment = tail.get(2..length)?;
        match marker {
            // DHT, JPG and DAC, the others in this range are frame headers.
            0xC4 | 0xC8 | 0xCC => {}
            0xC0..=0xCF => return segment.get(5).map(|&components| (components, adobe)),
            0xEE => adobe |= segment.starts_with(b"Adobe"),
            _ => {}
        }
        rest = &tail[length..];
    }
    None
}

/// Get the `dimensions` and `color type` without decode, for performance
#[cfg(feature = "embed_image")]
fn get_dimensions_and_color_type(buffer: &Vec<u8>) -> Result<((u32, u32), ColorType)> {
    use image::{ImageDecoder, ImageReader};

    let reader = ImageReader::new(std::io::Cursor::new(buffer));
    let decoder = reader.with_guessed_format()?.into_decoder()?;

    let dimensions = decoder.dimensions();
    let color_type = decoder.color_type();

    Ok((dimensions, color_type))
}

#[cfg(all(feature = "embed_image", not(feature = "async")))]
#[test]
fn insert_image() {
    use super::xobject;
    let mut doc = Document::load("assets/example.pdf").unwrap();
    let pages = doc.get_pages();
    let page_id = *pages.get(&1).expect(&format!("Page {} not exist.", 1));
    let img = xobject::image("assets/pdf_icon.jpg").unwrap();
    doc.insert_image(page_id, img, (100.0, 210.0), (400.0, 225.0)).unwrap();
    doc.save("test_5_image.pdf").unwrap();
}

#[cfg(all(feature = "embed_image", feature = "async"))]
#[tokio::test]
async fn insert_image() {
    use super::xobject;
    let mut doc = Document::load("assets/example.pdf").await.unwrap();
    let pages = doc.get_pages();
    let page_id = *pages.get(&1).unwrap_or_else(|| panic!("Page {} not exist.", 1));
    let img = xobject::image("assets/pdf_icon.jpg").unwrap();
    doc.insert_image(page_id, img, (100.0, 210.0), (400.0, 225.0)).unwrap();
    doc.save("test_5_image.pdf").unwrap();
}

#[cfg(feature = "embed_image")]
#[test]
fn cmyk_jpeg_is_embedded_as_cmyk() {
    let decode = |stream: &Stream| stream.dict.get(b"Decode").and_then(Object::as_array).ok().cloned();
    let inverted: Vec<Object> = [1, 0, 1, 0, 1, 0, 1, 0].map(Object::from).to_vec();

    // Four squares in cyan, magenta, yellow and black, written by Pillow with an Adobe marker.
    let mut jpeg = std::fs::read("assets/supported_color_type/Cmyk8.jpg").unwrap();
    let image = image_from(jpeg.clone()).unwrap();
    assert_eq!(image.dict.get(b"ColorSpace").unwrap(), &Object::from("DeviceCMYK"));
    assert_eq!(decode(&image), Some(inverted));
    assert_eq!(image.content, jpeg);

    // Without the marker the samples are as PDF reads them.
    assert_eq!(jpeg[2..11], *b"\xFF\xEE\x00\x0EAdobe");
    jpeg.drain(2..18);
    let image = image_from(jpeg).unwrap();
    assert_eq!(image.dict.get(b"ColorSpace").unwrap(), &Object::from("DeviceCMYK"));
    assert_eq!(decode(&image), None);

    let image = xobject::image("assets/supported_color_type/Rgb8.jpg").unwrap();
    assert_eq!(image.dict.get(b"ColorSpace").unwrap(), &Object::from("DeviceRGB"));
    assert_eq!(decode(&image), None);
}

#[cfg(feature = "embed_image")]
#[test]
fn transparent_pixels_are_embedded_as_white() {
    use image::{DynamicImage, ImageBuffer};

    fn samples(image: impl Into<DynamicImage>) -> Vec<u8> {
        let mut png = std::io::Cursor::new(Vec::new());
        image.into().write_to(&mut png, ImageFormat::Png).unwrap();
        image_from(png.into_inner()).unwrap().get_plain_content().unwrap()
    }

    // A transparent, a half transparent and an opaque pixel, all stored as black, and an opaque red.
    let rgba = vec![0, 0, 0, 0, 0, 0, 0, 128, 0, 0, 0, 255, 200, 10, 20, 255];
    let rgb = [255, 255, 255, 127, 127, 127, 0, 0, 0, 200, 10, 20];
    let image: image::RgbaImage = ImageBuffer::from_raw(4, 1, rgba.clone()).unwrap();
    assert_eq!(samples(image), rgb);

    // The same with 16 bits per sample: 0x8080 for 128.
    let rgba16 = rgba.iter().map(|&sample| u16::from(sample) * 0x101).collect();
    let image: ImageBuffer<image::Rgba<u16>, Vec<u16>> = ImageBuffer::from_raw(4, 1, rgba16).unwrap();
    assert_eq!(samples(image), rgb.map(|sample| [sample; 2]).as_flattened());

    let image: image::GrayAlphaImage = ImageBuffer::from_raw(3, 1, vec![0, 0, 0, 128, 90, 255]).unwrap();
    assert_eq!(samples(image), [255, 127, 90]);

    let image: ImageBuffer<image::LumaA<u16>, Vec<u16>> =
        ImageBuffer::from_raw(3, 1, vec![0, 0, 0, 0x8080, 0x1234, 0xFFFF]).unwrap();
    assert_eq!(samples(image), [0xFF, 0xFF, 0x7F, 0x7F, 0x12, 0x34]);
}

#[cfg(feature = "embed_image")]
#[test]
fn embed_supported_color_type() -> Result<()> {
    use content::{Content, Operation};
    use image::GenericImageView;

    let mut img_paths = std::fs::read_dir("assets/supported_color_type")?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    // sort by file name
    img_paths.sort_by(|a, b| a.file_name().cmp(&b.file_name()));

    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut page_ids = vec![];

    for img_path in img_paths {
        let img = image::open(&img_path)?;
        let (width, height) = img.dimensions();

        let image_stream = xobject::image(img_path)?;

        let img_id = doc.add_object(image_stream);
        let img_name = format!("X{}", img_id.0);

        let cm_operation = Operation::new(
            "cm",
            vec![width.into(), 0.into(), 0.into(), height.into(), 0.into(), 0.into()],
        );

        let do_operation = Operation::new("Do", vec![Object::Name(img_name.as_bytes().to_vec())]);
        let content = Content {
            operations: vec![cm_operation, do_operation],
        };

        let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode()?));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "MediaBox" => vec![0.into(), 0.into(), width.into(), height.into()],
        });

        doc.add_xobject(page_id, img_name.as_bytes(), img_id)?;
        // add page to doc
        page_ids.push(page_id);
    }

    let pages_dict = dictionary! {
        "Type" => "Pages",
        "Count" => page_ids.len() as u32,
        "Kids" => page_ids.into_iter().map(Object::Reference).collect::<Vec<_>>(),
    };
    doc.objects.insert(pages_id, Object::Dictionary(pages_dict));

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    doc.compress();

    doc.save("supported_color_type.pdf")?;
    Ok(())
}
