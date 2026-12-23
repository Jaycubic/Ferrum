// SPDX-License-Identifier: AGPL-3.0-only
//! Pictures. An upload is decoded and drawn anew, which drops everything that is
//! not a pixel: camera data, places, comments, and files hidden inside files.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::webp::WebPEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ExtendedColorType, ImageDecoder as _, ImageFormat, ImageReader, Limits};
use lynerrum_db::TenantTx;
use uuid::Uuid;

use crate::{CatalogError, Media, check};

/// The largest upload, in bytes.
pub const MAX_UPLOAD: usize = 10 * 1024 * 1024;
/// A small file can unpack to an enormous picture, so this is checked first.
pub const MAX_PIXELS: u64 = 40_000_000;
/// The most memory one decoder may ask for.
const MAX_MEMORY: u64 = 320 * 1024 * 1024;
/// The widths made of each picture, as far as it is that wide.
pub const WIDTHS: [u32; 4] = [320, 640, 1280, 2000];
const JPEG_QUALITY: u8 = 82;

/// A picture ready to store.
pub struct Picture {
    content_type: &'static str,
    width: i32,
    height: i32,
    files: Vec<(i32, Vec<u8>)>,
}

/// Reads an upload and makes the files to serve. This takes long, so call it on a
/// thread for blocking work, and never inside a transaction.
pub fn process(upload: &[u8]) -> Result<Picture, CatalogError> {
    let format = image::guess_format(upload).map_err(|_| CatalogError::NotAPicture)?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return Err(CatalogError::NotAPicture);
    }
    let reader = || ImageReader::with_format(Cursor::new(upload), format);
    let (width, height) = reader()
        .into_dimensions()
        .map_err(|_| CatalogError::NotAPicture)?;
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(CatalogError::TooManyPixels);
    }
    let mut decoder = reader()
        .into_decoder()
        .map_err(|_| CatalogError::NotAPicture)?;
    let mut limits = Limits::no_limits();
    limits.max_alloc = Some(MAX_MEMORY);
    decoder
        .set_limits(limits)
        .map_err(|_| CatalogError::TooManyPixels)?;
    // Phones store a turned picture and a note to turn it back. The note is about
    // to be dropped, so turn it now.
    let turn = decoder
        .orientation()
        .map_err(|_| CatalogError::NotAPicture)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|_| CatalogError::NotAPicture)?;
    picture.apply_orientation(turn);

    // JPEG is far smaller for photographs, but it cannot be see-through.
    let see_through =
        picture.color().has_alpha() && picture.to_rgba8().pixels().any(|pixel| pixel.0[3] < 255);
    let picture = if see_through {
        DynamicImage::ImageRgba8(picture.into_rgba8())
    } else {
        DynamicImage::ImageRgb8(picture.into_rgb8())
    };
    let full = picture.width();
    let largest = full.min(WIDTHS[WIDTHS.len() - 1]);
    let mut widths: Vec<u32> = WIDTHS.into_iter().filter(|w| *w < largest).collect();
    widths.push(largest);

    let mut files = Vec::with_capacity(widths.len());
    let mut size = (0, 0);
    for width in widths {
        let resized;
        let shown = if width == full {
            &picture
        } else {
            // At least one row, however wide and low the picture is.
            let height = u64::from(picture.height()) * u64::from(width) / u64::from(full);
            let height = u32::try_from(height.max(1)).map_err(|_| CatalogError::Encoding)?;
            resized = picture.resize_exact(width, height, FilterType::CatmullRom);
            &resized
        };
        size = (whole(shown.width())?, whole(shown.height())?);
        files.push((size.0, encode(shown)?));
    }
    Ok(Picture {
        content_type: if see_through {
            "image/webp"
        } else {
            "image/jpeg"
        },
        width: size.0,
        height: size.1,
        files,
    })
}

fn whole(n: u32) -> Result<i32, CatalogError> {
    i32::try_from(n).map_err(|_| CatalogError::Encoding)
}

fn encode(picture: &DynamicImage) -> Result<Vec<u8>, CatalogError> {
    let mut out = Vec::new();
    let (width, height) = (picture.width(), picture.height());
    match picture {
        DynamicImage::ImageRgba8(pixels) => WebPEncoder::new_lossless(&mut out).encode(
            pixels,
            width,
            height,
            ExtendedColorType::Rgba8,
        ),
        DynamicImage::ImageRgb8(pixels) => JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
            .encode(pixels, width, height, ExtendedColorType::Rgb8),
        _ => return Err(CatalogError::Encoding),
    }
    .map_err(|_| CatalogError::Encoding)?;
    Ok(out)
}

/// The address of a picture's largest file.
pub(crate) fn describe(
    id: Uuid,
    content_type: &str,
    alt: String,
    width: i32,
    height: i32,
) -> Media {
    let extension = if content_type == "image/webp" {
        "webp"
    } else {
        "jpg"
    };
    Media {
        id,
        url: format!("/media/{id}-{width}.{extension}"),
        alt,
        width,
        height,
    }
}

pub async fn store_media(
    tx: &mut TenantTx,
    picture: &Picture,
    alt: &str,
) -> Result<Media, CatalogError> {
    if !alt.is_empty() {
        check::text("`alt`", alt, 300)?;
    }
    let tenant = tx.tenant().0;
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO catalog.media (tenant_id, id, content_type, alt, width, height)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(tenant)
    .bind(id)
    .bind(picture.content_type)
    .bind(alt)
    .bind(picture.width)
    .bind(picture.height)
    .execute(tx.conn())
    .await?;
    for (width, bytes) in &picture.files {
        sqlx::query(
            "INSERT INTO catalog.media_file (tenant_id, media_id, width, bytes)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(tenant)
        .bind(id)
        .bind(width)
        .bind(bytes)
        .execute(tx.conn())
        .await?;
    }
    Ok(describe(
        id,
        picture.content_type,
        alt.to_owned(),
        picture.width,
        picture.height,
    ))
}

/// Descriptions of these pictures, in no order. Unknown ids are left out.
pub async fn media(tx: &mut TenantTx, ids: &[Uuid]) -> Result<Vec<Media>, CatalogError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, String, String, i32, i32)> = sqlx::query_as(
        "SELECT id, content_type, alt, width, height FROM catalog.media
         WHERE tenant_id = $1 AND id = ANY ($2)",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, kind, alt, width, height)| describe(id, &kind, alt, width, height))
        .collect())
}

pub struct File {
    pub content_type: String,
    pub bytes: Vec<u8>,
}

/// The smallest file at least `width` wide, or else the largest there is.
pub async fn media_file(
    tx: &mut TenantTx,
    id: Uuid,
    width: i32,
) -> Result<Option<File>, CatalogError> {
    let tenant = tx.tenant().0;
    let row: Option<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT m.content_type, f.bytes
         FROM catalog.media AS m
         JOIN catalog.media_file AS f ON f.tenant_id = $1 AND f.media_id = m.id
         WHERE m.tenant_id = $1 AND m.id = $2
           AND f.width = (
               SELECT coalesce(min(width) FILTER (WHERE width >= $3), max(width))
               FROM catalog.media_file WHERE tenant_id = $1 AND media_id = $2)",
    )
    .bind(tenant)
    .bind(id)
    .bind(width)
    .fetch_optional(tx.conn())
    .await?;
    Ok(row.map(|(content_type, bytes)| File {
        content_type,
        bytes,
    }))
}
