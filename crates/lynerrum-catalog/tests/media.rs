// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Cursor;

use image::{DynamicImage, GenericImageView as _, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use lynerrum_catalog::{CatalogError, media_file, process, store_media};
use lynerrum_db::test_support;

fn bytes(picture: &DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    picture.write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn photo(width: u32, height: u32) -> DynamicImage {
    let shade = |n: u32| u8::try_from(n % 256).unwrap();
    RgbImage::from_fn(width, height, |x, y| Rgb([shade(x), shade(y), 90])).into()
}

#[tokio::test]
async fn pictures_are_drawn_anew_in_several_widths() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    // A comment in the file, as a camera or an attacker might leave one.
    let mut upload = bytes(&photo(900, 600), ImageFormat::Jpeg);
    let secret = b"GPS 12.9716 <script>alert(1)</script>";
    let length = u16::try_from(secret.len() + 2).unwrap().to_be_bytes();
    let comment = [&[0xff, 0xfe], &length[..], secret].concat();
    upload.splice(2..2, comment);
    let picture = process(&upload).unwrap();

    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    let media = store_media(&mut tx, &picture, "A photo").await.unwrap();
    assert_eq!((media.width, media.height), (900, 600));
    assert_eq!(media.url, format!("/media/{}-900.jpg", media.id));
    for (asked, given) in [(1, 320), (320, 320), (321, 640), (900, 900), (2_000, 900)] {
        let file = media_file(&mut tx, media.id, asked).await.unwrap().unwrap();
        assert_eq!(file.content_type, "image/jpeg");
        assert_eq!(image::load_from_memory(&file.bytes).unwrap().width(), given);
        assert!(!file.bytes.windows(secret.len()).any(|w| w == secret));
    }
}

#[tokio::test]
async fn see_through_pictures_stay_see_through() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    let logo: DynamicImage = RgbaImage::from_pixel(50, 40, Rgba([200, 0, 0, 90])).into();
    let picture = process(&bytes(&logo, ImageFormat::WebP)).unwrap();
    let media = store_media(&mut tx, &picture, "").await.unwrap();
    assert!(media.url.ends_with("-50.webp"));
    let file = media_file(&mut tx, media.id, 50).await.unwrap().unwrap();
    assert_eq!(file.content_type, "image/webp");
    let shown = image::load_from_memory_with_format(&file.bytes, ImageFormat::WebP).unwrap();
    assert_eq!(shown.get_pixel(0, 0), Rgba([200, 0, 0, 90]));

    // Alpha that hides nothing is dropped, because JPEG is smaller.
    let solid: DynamicImage = RgbaImage::from_pixel(50, 40, Rgba([200, 0, 0, 255])).into();
    let picture = process(&bytes(&solid, ImageFormat::Png)).unwrap();
    let media = store_media(&mut tx, &picture, "").await.unwrap();
    assert!(media.url.ends_with(".jpg"));
}

#[test]
fn other_files_are_refused() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;
    let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;";
    let mut cut = bytes(&photo(40, 40), ImageFormat::Png);
    cut.truncate(60);
    for bad in [&svg[..], gif, &cut, b"", b"<html>"] {
        assert!(matches!(process(bad), Err(CatalogError::NotAPicture)));
    }
}

/// A PNG of a few bytes that claims to be 60,000 pixels wide and high.
#[test]
fn a_picture_bomb_is_refused_before_it_is_unpacked() {
    let mut bomb = bytes(&photo(1, 1), ImageFormat::Png);
    let side = 60_000_u32.to_be_bytes();
    bomb.splice(16..24, [side, side].concat());
    let crc = crc32(&bomb[12..29]).to_be_bytes();
    bomb.splice(29..33, crc);
    assert!(matches!(process(&bomb), Err(CatalogError::TooManyPixels)));
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}
