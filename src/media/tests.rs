use super::*;
use image::{ColorType, ImageEncoder, codecs::png::PngEncoder};

fn png(width: u32, height: u32, color: ColorType, pixels: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes).write_image(pixels, width, height, color.into()).unwrap();
    bytes
}

#[test]
fn thumbnails_preserve_alpha_without_expanding_opaque_pixels() {
    let rgb = png(1, 1, ColorType::Rgb8, &[18, 40, 60]);
    let Some(Pixels::Rgb(opaque)) = decode(&rgb, false) else { panic!("expected RGB thumbnail"); };
    assert_eq!(opaque.as_bytes(), [18, 40, 60]);

    let rgba = png(1, 1, ColorType::Rgba8, &[18, 40, 60, 32]);
    let Some(Pixels::Rgba(alpha)) = decode(&rgba, false) else { panic!("expected RGBA thumbnail"); };
    assert_eq!(alpha.as_bytes(), [18, 40, 60, 32]);
}

#[test]
fn large_renditions_are_only_accepted_for_the_preview() {
    let rgb = png(1200, 1, ColorType::Rgb8, &[128; 3600]);
    assert!(decode(&rgb, false).is_none());
    let Some(Pixels::Rgb(preview)) = decode(&rgb, true) else { panic!("expected resized preview"); };
    assert_eq!((preview.width(), preview.height()), (1120, 1));
}
