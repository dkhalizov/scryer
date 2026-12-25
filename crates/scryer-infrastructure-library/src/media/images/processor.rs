use std::borrow::Cow;
use std::io::Cursor;
use std::sync::{Arc, LazyLock};

use super::{normalize_title_image_source_url, title_image_blob_digest};
use async_trait::async_trait;
use image::codecs::avif::AvifEncoder;
use image::{DynamicImage, ImageEncoder, ImageFormat, RgbaImage};
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE, ETAG, LAST_MODIFIED};
use scryer_application::{
    AppError, AppResult, TitleImageKind, TitleImageProcessor, TitleImageSourceResult,
    TitleImageVariantRecord, TitleImageVariantSpec,
};
use scryer_outbound_http::{
    OutboundHttpClient, OutboundHttpError, RateLimitRegistry, RequestPolicy,
    no_redirect_reqwest_client,
};

const MAX_SOURCE_BYTES: usize = 20 * 1024 * 1024;
/// fork (P70 review): what an artwork may occupy as RGBA. `max_alloc` bounds
/// only the decoder's own buffer, so a 16384x16384 greyscale PNG (256 MiB
/// decoded) would still become a 1 GiB RGBA copy in `to_rgba8`.
const MAX_ARTWORK_RGBA_BYTES: u64 = 256 * 1024 * 1024;
/// fork (P141): speed 9 takes a sixth of the time of speed 4 for about 0.3 dB of
/// PSNR and a few percent of size; speed 10 loses more and adds another 13% of size.
const AVIF_SPEED: u8 = 9;
const AVIF_QUALITY: u8 = 85;
const PROXY_AVIF_SPEED: u8 = 10;
const PROXY_AVIF_QUALITY: u8 = 60;

fn artwork_pool(workers: usize) -> AppResult<rayon::ThreadPool> {
    if !(1..=4).contains(&workers) {
        return Err(AppError::validation_refused(
            crate::error_reasons::MEDIA_ARTWORK_WORKER_COUNT_INVALID,
            "artwork worker count must be between one and four",
        ));
    }
    // fork (P63, 1f9d16e34): never more threads than the host has cores.
    let workers = workers.min(std::thread::available_parallelism().map_or(1, |n| n.get()));
    let (ready, results) = std::sync::mpsc::channel();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .thread_name(|index| format!("scryer-artwork-{index}"))
        .start_handler(move |index| {
            let result = scryer_application::background_worker_priority();
            match &result {
                Ok(()) => tracing::debug!(index, "artwork worker priority initialized"),
                Err(error) => tracing::error!(index, %error, "artwork worker priority failed"),
            }
            let _ = ready.send(result);
        })
        .build()
        .map_err(|error| AppError::Repository(format!("artwork pool creation failed: {error}")))?;
    for _ in 0..workers {
        results
            .recv()
            .map_err(|error| {
                AppError::Repository(format!("artwork worker startup failed: {error}"))
            })?
            .map_err(|error| {
                AppError::Repository(format!("artwork worker priority failed: {error}"))
            })?;
    }
    tracing::info!(workers, "dedicated artwork pool ready");
    Ok(pool)
}

#[derive(Clone)]
pub struct HttpTitleImageProcessor {
    outbound_http: OutboundHttpClient,
    max_source_bytes: usize,
    avif_enabled: bool,
    encoding_pool: Arc<tokio::sync::RwLock<Option<Arc<rayon::ThreadPool>>>>,
}

impl HttpTitleImageProcessor {
    pub fn new() -> Self {
        Self {
            outbound_http: OutboundHttpClient::new(
                no_redirect_reqwest_client(),
                RateLimitRegistry::new(),
            ),
            max_source_bytes: MAX_SOURCE_BYTES,
            avif_enabled: true,
            encoding_pool: Arc::new(tokio::sync::RwLock::new(None)),
        }
    }

    #[cfg(test)]
    pub fn new_for_tests(avif_enabled: bool) -> Self {
        Self {
            outbound_http: OutboundHttpClient::new(
                no_redirect_reqwest_client(),
                RateLimitRegistry::new(),
            ),
            max_source_bytes: MAX_SOURCE_BYTES,
            avif_enabled,
            encoding_pool: Arc::new(tokio::sync::RwLock::new(None)),
        }
    }

    async fn fetch_source(
        &self,
        kind: TitleImageKind,
        source_url: &str,
    ) -> AppResult<(String, Vec<u8>, Option<String>, Option<String>)> {
        let source_url = normalize_title_image_source_url(source_url)?;
        let target = scryer_outbound_http::prepare_untrusted_public_http_target(
            &download_url(kind, &source_url),
            "title image",
        )
        .await
        .map_err(|error| {
            AppError::validation_refused(
                crate::error_reasons::MEDIA_IMAGE_SOURCE_REJECTED,
                error.to_string(),
            )
        })?;
        let scope = title_image_scope(&source_url);
        let response = self
            .outbound_http
            .send(
                // Redirect hops would escape the DNS-pinned target client, so
                // this untrusted fetch must never auto-follow.
                RequestPolicy::safe_read(scope, "title_image_fetch")
                    .without_redirects()
                    .with_max_retries(2)
                    .with_backoff(
                        std::time::Duration::from_millis(500),
                        std::time::Duration::from_secs(10),
                    ),
                || target.client().get(target.url().clone()),
            )
            .await
            .map_err(|error| match error {
                OutboundHttpError::DispatchRejected => {
                    AppError::canceled("outbound dispatch is closed")
                }
                OutboundHttpError::RateLimited(rate_limited) => AppError::Repository(
                    match rate_limited.retry_after.filter(|delay| !delay.is_zero()) {
                        Some(delay) => format!(
                            "title image fetch was rate limited; retry after {}s",
                            delay.as_secs()
                        ),
                        None => "title image fetch was rate limited".to_string(),
                    },
                ),
                OutboundHttpError::Transport { source, .. } => {
                    AppError::Repository(format!("failed to fetch title image: {source}"))
                }
            })?;

        if response.status().is_redirection() {
            return Err(AppError::validation_refused(
                crate::error_reasons::MEDIA_TITLE_IMAGE_REDIRECT_FORBIDDEN,
                "title image redirects are not allowed",
            ));
        }

        if !response.status().is_success() {
            return Err(AppError::Repository(format!(
                "title image fetch failed with status {}",
                response.status()
            )));
        }

        if let Some(length) = response
            .headers()
            .get(CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<usize>().ok())
            && length > self.max_source_bytes
        {
            return Err(AppError::validation_refused(
                crate::error_reasons::MEDIA_TITLE_IMAGE_TOO_LARGE,
                format!(
                    "title image exceeds max size of {} bytes",
                    self.max_source_bytes
                ),
            ));
        }

        if let Some(content_type) = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            && !content_type.starts_with("image/")
        {
            return Err(AppError::validation_refused(
                crate::error_reasons::MEDIA_TITLE_IMAGE_CONTENT_TYPE_UNSUPPORTED,
                format!("unsupported title image content type: {content_type}"),
            ));
        }

        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let last_modified = response
            .headers()
            .get(LAST_MODIFIED)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);

        let bytes = response.bytes().await.map_err(|err| {
            AppError::Repository(format!("failed to read title image bytes: {err}"))
        })?;
        if bytes.len() > self.max_source_bytes {
            return Err(AppError::validation_refused(
                crate::error_reasons::MEDIA_TITLE_IMAGE_TOO_LARGE,
                format!(
                    "title image exceeds max size of {} bytes",
                    self.max_source_bytes
                ),
            ));
        }

        Ok((source_url, bytes.into(), etag, last_modified))
    }

    fn process_bytes(
        &self,
        kind: TitleImageKind,
        source_url: &str,
        bytes: &[u8],
        source_etag: Option<String>,
        source_last_modified: Option<String>,
        variant_specs: Vec<TitleImageVariantSpec>,
    ) -> AppResult<TitleImageSourceResult> {
        // fork (P63, 60321c048): decoding moved to decode_artwork_with_format,
        // which refuses the JPEG layouts the decoder panics on.
        let (source_format, rgba) = decode_artwork_with_format(bytes)?;
        let (source_width, source_height) = rgba.dimensions();

        let variants = if self.avif_enabled {
            build_requested_variants(rgba, &variant_specs)?
        } else {
            Vec::new()
        };

        Ok(TitleImageSourceResult {
            kind,
            requested_source_url: source_url.to_string(),
            source_url: source_url.to_string(),
            source_etag,
            source_last_modified,
            source_format: source_format.as_str().to_string(),
            source_width: source_width as i32,
            source_height: source_height as i32,
            variants,
        })
    }

    #[cfg(test)]
    pub fn process_bytes_for_tests(
        &self,
        kind: TitleImageKind,
        source_url: &str,
        bytes: &[u8],
        variant_specs: Vec<TitleImageVariantSpec>,
    ) -> AppResult<TitleImageSourceResult> {
        artwork_pool(2)?
            .install(|| self.process_bytes(kind, source_url, bytes, None, None, variant_specs))
    }
}

/// Decode artwork the way the poster pipeline does: detected format, EXIF
/// orientation applied, as RGBA.
#[cfg(test)]
pub(crate) fn decode_artwork(bytes: &[u8]) -> AppResult<RgbaImage> {
    decode_artwork_with_format(bytes).map(|(_, rgba)| rgba)
}

fn decode_artwork_with_format(bytes: &[u8]) -> AppResult<(SupportedImageFormat, RgbaImage)> {
    let guessed_format = image::guess_format(bytes).map_err(|err| {
        AppError::validation_refused(
            crate::error_reasons::MEDIA_IMAGE_FORMAT_DETECTION_FAILED,
            format!("failed to detect image format: {err}"),
        )
    })?;
    let source_format =
        SupportedImageFormat::from_image_format(guessed_format).ok_or_else(|| {
            AppError::validation_refused(
                crate::error_reasons::MEDIA_IMAGE_FORMAT_UNSUPPORTED,
                "unsupported image format".to_string(),
            )
        })?;
    if guessed_format == ImageFormat::Jpeg {
        super::jpeg_sampling::refuse_unsupported_jpeg_sampling(bytes)?;
    }
    // fork (P70, 60321c048): bound what a header may claim before the decoder
    // allocates; 256 MiB keeps a 7680x4320 fanart (133 MiB as RGBA) decodable.
    // fork (P70 review): the RGBA copy is bounded too, from the header alone.
    let (header_width, header_height) =
        image::ImageReader::with_format(Cursor::new(bytes), guessed_format)
            .into_dimensions()
            .map_err(|err| {
                AppError::validation_refused(
                    crate::error_reasons::MEDIA_IMAGE_DECODE_FAILED,
                    format!("failed to decode image: {err}"),
                )
            })?;
    refuse_oversized_rgba(header_width, header_height)?;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), guessed_format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|err| {
        AppError::validation_refused(
            crate::error_reasons::MEDIA_IMAGE_DECODE_FAILED,
            format!("failed to decode image: {err}"),
        )
    })?;
    let rgba = apply_orientation(decoded, read_exif_orientation(bytes).unwrap_or(1)).into_rgba8();
    if rgba.width() == 0 || rgba.height() == 0 {
        return Err(AppError::validation_refused(
            crate::error_reasons::MEDIA_IMAGE_DIMENSIONS_EMPTY,
            "image dimensions must be non-zero".to_string(),
        ));
    }
    Ok((source_format, rgba))
}

fn refuse_oversized_rgba(width: u32, height: u32) -> AppResult<()> {
    if u64::from(width) * u64::from(height) * 4 > MAX_ARTWORK_RGBA_BYTES {
        return Err(AppError::validation_refused(
            crate::error_reasons::MEDIA_IMAGE_DECODE_FAILED,
            format!("failed to decode image: {width}x{height} is too large"),
        ));
    }
    Ok(())
}

/// Where to download a normalized source from. A TMDB poster original is up to
/// 2000x3000; the CDN's 780 px rendition is over three times the widest poster we
/// keep. Backdrops have no rendition between 1280 px, which we keep, and the original.
fn download_url(kind: TitleImageKind, source_url: &str) -> Cow<'_, str> {
    match source_url.strip_prefix("https://image.tmdb.org/t/p/original/") {
        Some(asset) if kind == TitleImageKind::Poster => {
            format!("https://image.tmdb.org/t/p/w780/{asset}").into()
        }
        _ => source_url.into(),
    }
}

fn title_image_scope(source_url: &str) -> String {
    match reqwest::Url::parse(source_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
    {
        Some(host) => format!("title_image:{host}"),
        None => "title_image:unknown".to_string(),
    }
}

impl Default for HttpTitleImageProcessor {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl TitleImageProcessor for HttpTitleImageProcessor {
    async fn encode_cached_jpeg(&self, bytes: Vec<u8>, width: u32) -> AppResult<Vec<u8>> {
        let pool = self.encoding_pool.read().await.clone().ok_or_else(|| {
            AppError::Repository("artwork workers have not been configured".into())
        })?;
        let (send, receive) = tokio::sync::oneshot::channel();
        pool.spawn(move || {
            if send.is_closed() {
                return;
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                encode_proxy_jpeg(&bytes, width)
            }))
            .unwrap_or_else(|_| Err(AppError::Repository("cached JPEG task panicked".into())));
            let _ = send.send(result);
        });
        receive
            .await
            .map_err(|error| AppError::Repository(format!("cached JPEG task failed: {error}")))?
    }

    async fn configure_encoding_workers(&self, workers: usize) -> AppResult<()> {
        let pool = tokio::task::spawn_blocking(move || artwork_pool(workers))
            .await
            .map_err(|error| {
                AppError::Repository(format!("artwork pool startup failed: {error}"))
            })??;
        *self.encoding_pool.write().await = Some(Arc::new(pool));
        Ok(())
    }

    async fn fetch_and_process_image(
        &self,
        kind: TitleImageKind,
        source_url: &str,
        variants: Vec<TitleImageVariantSpec>,
    ) -> AppResult<TitleImageSourceResult> {
        let requested_source_url = source_url.to_string();
        let (source_url, bytes, etag, last_modified) = self.fetch_source(kind, source_url).await?;
        let this = self.clone();
        let pool = self.encoding_pool.read().await.clone().ok_or_else(|| {
            AppError::Repository("artwork workers have not been configured".into())
        })?;
        let (send, receive) = tokio::sync::oneshot::channel();
        pool.spawn(move || {
            // Keep a panic confined to this image instead of Rayon aborting the process.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                this.process_bytes(kind, &source_url, &bytes, etag, last_modified, variants)
            }))
            .unwrap_or_else(|_| Err(AppError::Repository("image encode task panicked".into())));
            let _ = send.send(result);
        });
        let mut result = receive
            .await
            .map_err(|err| AppError::Repository(format!("image encode task failed: {err}")))??;
        result.requested_source_url = requested_source_url;
        Ok(result)
    }
}

fn encode_proxy_jpeg(bytes: &[u8], width: u32) -> AppResult<Vec<u8>> {
    if bytes.len() > MAX_SOURCE_BYTES || width == 0 || width > 1280 {
        return Err(AppError::validation_refused(
            crate::error_reasons::MEDIA_CACHED_JPEG_DIMENSIONS_INVALID,
            "invalid cached JPEG size or target width",
        ));
    }
    if image::guess_format(bytes).ok() != Some(ImageFormat::Jpeg) {
        return Err(AppError::validation_refused(
            crate::error_reasons::MEDIA_CACHED_IMAGE_NOT_JPEG,
            "cached image is not a JPEG",
        ));
    }
    // fork (P63, 60321c048): refuse the layouts the decoder panics on.
    super::jpeg_sampling::refuse_unsupported_jpeg_sampling(bytes)?;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|error| {
        AppError::validation_refused(
            crate::error_reasons::MEDIA_CACHED_JPEG_DECODE_FAILED,
            format!("failed to decode cached JPEG: {error}"),
        )
    })?;
    let rgba = apply_orientation(decoded, read_exif_orientation(bytes).unwrap_or(1)).into_rgba8();
    let resized = resize_to_width(&rgba, width);
    drop(rgba);
    encode_avif(&resized, PROXY_AVIF_SPEED, PROXY_AVIF_QUALITY)
}

fn build_requested_variants(
    rgba: RgbaImage,
    variant_specs: &[TitleImageVariantSpec],
) -> AppResult<Vec<TitleImageVariantRecord>> {
    let resized = variant_specs
        .iter()
        .map(|spec| resize_to_width(&rgba, spec.width))
        .collect::<Vec<_>>();
    // Encoding takes most of the time and does not need the source pixels (a 4K
    // picture holds 32 MiB of them).
    drop(rgba);
    variant_specs
        .iter()
        .zip(resized)
        .map(|(spec, image)| build_width_variant(&image, &spec.variant_key))
        .collect()
}

fn resize_to_width(rgba: &RgbaImage, target_width: u32) -> RgbaImage {
    let (source_width, source_height) = rgba.dimensions();
    if source_width <= target_width {
        return rgba.clone();
    }
    let height = scaled_height(source_width, source_height, target_width);
    resize_rgba_linear_box(rgba, target_width, height)
}

fn build_width_variant(image: &RgbaImage, variant_key: &str) -> AppResult<TitleImageVariantRecord> {
    let bytes = encode_avif(image, AVIF_SPEED, AVIF_QUALITY)?;
    Ok(TitleImageVariantRecord {
        variant_key: variant_key.to_string(),
        format: SupportedImageFormat::Avif.as_str().to_string(),
        width: image.width() as i32,
        height: image.height() as i32,
        digest: title_image_blob_digest(&bytes),
        bytes,
    })
}

/// Shrinks by averaging, in linear light and weighted by alpha, the source area
/// each target pixel covers. Works row by row: a 4K picture as linear floats
/// would take 127 MiB.
fn resize_rgba_linear_box(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let (linear, srgb) = (&*SRGB_TO_LINEAR, &*LINEAR_TO_SRGB);
    let (source_width, source_height) = image.dimensions();
    let pixels = image.as_raw().as_chunks::<4>().0;
    let columns = (0..width)
        .map(|x| covered_source(source_width, width, x))
        .collect::<Vec<_>>();
    let area = source_width as f32 * source_height as f32;
    let mut sums = vec![[0.0_f32; 4]; width as usize];
    let mut out = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        sums.fill([0.0; 4]);
        let (first_row, row_weights) = covered_source(source_height, height, y);
        let rows = pixels.chunks_exact(source_width as usize).skip(first_row);
        for (row, row_weight) in rows.zip(row_weights) {
            for (sum, (first, weights)) in sums.iter_mut().zip(&columns) {
                let mut part = [0.0_f32; 4];
                for (pixel, weight) in row[*first..].iter().zip(weights) {
                    let alpha = weight * f32::from(pixel[3]);
                    part[0] += linear[usize::from(pixel[0])] * alpha;
                    part[1] += linear[usize::from(pixel[1])] * alpha;
                    part[2] += linear[usize::from(pixel[2])] * alpha;
                    part[3] += alpha;
                }
                for (sum, part) in sum.iter_mut().zip(part) {
                    *sum += part * row_weight;
                }
            }
        }
        for [red, green, blue, alpha] in &sums {
            let scale = if *alpha > 0.0 { 65535.0 / alpha } else { 0.0 };
            for colour in [red, green, blue] {
                out.push(srgb[usize::from((colour * scale).round() as u16)]);
            }
            out.push((alpha / area).round() as u8);
        }
    }
    RgbaImage::from_raw(width, height, out).expect("the resize fills every target pixel")
}

/// The first of the `source` pixels that target pixel `index` covers, and how much
/// of each it covers, in `target`ths of a source pixel.
fn covered_source(source: u32, target: u32, index: u32) -> (usize, Vec<f32>) {
    let (source, target) = (u64::from(source), u64::from(target));
    let start = u64::from(index) * source;
    let end = start + source;
    let first = start / target;
    let weights = (first..end.div_ceil(target))
        .map(|pixel| (end.min((pixel + 1) * target) - start.max(pixel * target)) as f32)
        .collect();
    (first as usize, weights)
}

static SRGB_TO_LINEAR: LazyLock<[f32; 256]> =
    LazyLock::new(|| std::array::from_fn(|value| srgb_to_linear(value as u8)));

/// Indexed by linear light in 65535ths, twenty steps per sRGB level where the curve
/// is steepest.
static LINEAR_TO_SRGB: LazyLock<Vec<u8>> = LazyLock::new(|| {
    (0..=u16::MAX)
        .map(|value| linear_to_srgb_u8(f32::from(value) / 65535.0))
        .collect()
});

fn srgb_to_linear(value: u8) -> f32 {
    let channel = value as f32 / 255.0;
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb_u8(value: f32) -> u8 {
    let channel = if value <= 0.0031308 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    };
    (channel.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn encode_avif(image: &RgbaImage, speed: u8, quality: u8) -> AppResult<Vec<u8>> {
    // fork (P63, 1f9d16e34): a Rayon worker of the artwork pool, so rav1e's
    // nested work stays there.
    if rayon::current_thread_index().is_none()
        || !std::thread::current()
            .name()
            .is_some_and(|name| name.starts_with("scryer-artwork-"))
    {
        return Err(AppError::Repository(
            "AVIF encoding requires an artwork worker".into(),
        ));
    }
    let mut bytes = Vec::new();
    AvifEncoder::new_with_speed_quality(&mut bytes, speed, quality)
        // None keeps ravif/rav1e's nested Rayon work in our current pool.
        .with_num_threads(None)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ColorType::Rgba8.into(),
        )
        .map_err(|err| AppError::Repository(format!("failed to encode AVIF image: {err}")))?;
    Ok(bytes)
}

fn scaled_height(source_width: u32, source_height: u32, target_width: u32) -> u32 {
    if target_width >= source_width {
        source_height
    } else {
        ((source_height as u64 * target_width as u64) / source_width as u64).max(1) as u32
    }
}

fn read_exif_orientation(bytes: &[u8]) -> Option<u16> {
    let mut cursor = Cursor::new(bytes);
    let reader = exif::Reader::new().read_from_container(&mut cursor).ok()?;
    reader
        .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|field| field.value.get_uint(0))
        .map(|value| value as u16)
}

fn apply_orientation(image: DynamicImage, orientation: u16) -> DynamicImage {
    match orientation {
        2 => image.fliph(),
        3 => image.rotate180(),
        4 => image.flipv(),
        5 => image.rotate90().fliph(),
        6 => image.rotate90(),
        7 => image.rotate270().fliph(),
        8 => image.rotate270(),
        _ => image,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SupportedImageFormat {
    Jpeg,
    Png,
    Webp,
    Avif,
}

impl SupportedImageFormat {
    fn from_image_format(format: ImageFormat) -> Option<Self> {
        match format {
            ImageFormat::Jpeg => Some(Self::Jpeg),
            ImageFormat::Png => Some(Self::Png),
            ImageFormat::WebP => Some(Self::Webp),
            ImageFormat::Avif => Some(Self::Avif),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Jpeg => "jpeg",
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Avif => "avif",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::images::synthesize_local_title_image_url;
    use std::collections::HashMap;

    #[tokio::test]
    async fn avif_nested_work_stays_on_background_pool_when_global_pool_is_busy() {
        // Nextest runs this test in its own process. A blocked, normal-priority global
        // worker detects accidental fallback anywhere in image -> ravif -> rav1e.
        rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build_global()
            .unwrap();
        let (release, wait) = std::sync::mpsc::channel();
        let (started, ready) = std::sync::mpsc::channel();
        rayon::spawn(move || {
            started.send(()).unwrap();
            let _ = wait.recv();
        });
        ready.recv().unwrap();
        let encode = tokio::task::spawn_blocking(|| {
            for workers in [2, 4] {
                let pool = artwork_pool(workers).unwrap();
                let workers = workers.min(std::thread::available_parallelism().unwrap().get());
                let names = pool.broadcast(|_| {
                    // Reapplying and reading back QoS is checked on macOS by this helper.
                    scryer_application::background_worker_priority().unwrap();
                    std::thread::current().name().unwrap().to_string()
                });
                assert_eq!(names.len(), workers);
                assert!(names.iter().all(|name| name.starts_with("scryer-artwork-")));
                pool.install(|| {
                    for alpha in [255, 96] {
                        let mut pixels = RgbaImage::new(64, 96);
                        for (x, y, pixel) in pixels.enumerate_pixels_mut() {
                            *pixel = image::Rgba([x as u8, y as u8, 180, alpha]);
                        }
                        let bytes = encode_avif(&pixels, AVIF_SPEED, AVIF_QUALITY).unwrap();
                        assert!(!bytes.is_empty());
                        assert_eq!(image::guess_format(&bytes).unwrap(), ImageFormat::Avif);
                        // ravif's color/alpha join and all nested parallel operations
                        // share this pool's fixed total worker budget.
                        assert_eq!(rayon::current_num_threads(), workers);
                    }
                });
            }
        });
        // Only a deadlock bound: low-priority AVIF encoding on a loaded runner
        // can take tens of seconds.
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(120), encode).await;
        let _ = release.send(());
        outcome
            .expect("AVIF must finish without the global pool")
            .unwrap();
    }

    #[tokio::test]
    async fn cached_jpeg_uses_fast_avif_and_bounds_dimensions_without_upscaling() {
        let processor = HttpTitleImageProcessor::new();
        processor.configure_encoding_workers(2).await.unwrap();
        for (w, h, target, expected) in [
            (600, 900, 300, (300, 450)),
            (300, 450, 300, (300, 450)),
            (40, 60, 300, (40, 60)),
            (1600, 900, 1280, (1280, 720)),
        ] {
            let rgb = image::RgbImage::from_pixel(w, h, image::Rgb([45, 89, 120]));
            let mut jpeg = Vec::new();
            image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
                .write_image(rgb.as_raw(), w, h, image::ExtendedColorType::Rgb8)
                .unwrap();
            let encoded = processor.encode_cached_jpeg(jpeg, target).await.unwrap();
            assert_eq!(image::guess_format(&encoded).unwrap(), ImageFormat::Avif);
            let ispe = encoded.windows(4).position(|v| v == b"ispe").unwrap();
            let width = u32::from_be_bytes(encoded[ispe + 8..ispe + 12].try_into().unwrap());
            let height = u32::from_be_bytes(encoded[ispe + 12..ispe + 16].try_into().unwrap());
            assert_eq!((width, height), expected);
        }
        assert!(
            processor
                .encode_cached_jpeg(b"not a JPEG".to_vec(), 300)
                .await
                .is_err()
        );
        assert_eq!((AVIF_SPEED, AVIF_QUALITY), (9, 85));
        assert_eq!((PROXY_AVIF_SPEED, PROXY_AVIF_QUALITY), (10, 60));
    }

    fn test_image() -> RgbaImage {
        let mut image = RgbaImage::new(800, 1200);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            let red = (x % 255) as u8;
            let green = (y % 255) as u8;
            *pixel = image::Rgba([red, green, 180, 255]);
        }
        image
    }

    fn encode_test_image(format: ImageFormat) -> Vec<u8> {
        let dynamic = DynamicImage::ImageRgba8(test_image());
        let mut bytes = Vec::new();
        dynamic
            .write_to(&mut Cursor::new(&mut bytes), format)
            .expect("test image should encode");
        bytes
    }

    // fork (P70): a header past 16384 px in either direction is refused, not allocated.
    #[test]
    fn artwork_decode_refuses_an_image_over_the_dimension_limit() {
        for (width, height) in [(20_000, 1), (1, 20_000)] {
            let mut bytes = Vec::new();
            DynamicImage::ImageRgba8(RgbaImage::new(width, height))
                .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
                .expect("png encodes");
            let refused = decode_artwork(&bytes).expect_err("over the limit");
            assert_eq!(
                refused.validation_reason(),
                Some(crate::error_reasons::MEDIA_IMAGE_DECODE_FAILED),
                "{width}x{height}"
            );
        }
        // At the limit it still decodes.
        let mut bytes = Vec::new();
        DynamicImage::ImageRgba8(RgbaImage::new(16_384, 1))
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .expect("png encodes");
        assert_eq!(
            decode_artwork(&bytes).expect("at the limit").width(),
            16_384
        );
    }

    // fork (P70 review): the RGBA copy is bounded, not just the decoder's buffer: a
    // 16384x16384 greyscale image decodes to 256 MiB but would widen to 1 GiB.
    #[test]
    fn artwork_decode_refuses_an_image_whose_rgba_copy_is_over_budget() {
        let refused = refuse_oversized_rgba(16_384, 16_384).expect_err("1 GiB as RGBA");
        assert_eq!(
            refused.validation_reason(),
            Some(crate::error_reasons::MEDIA_IMAGE_DECODE_FAILED)
        );
        // A 7680x4320 fanart (133 MiB as RGBA) and the dimension-limit edge pass.
        refuse_oversized_rgba(7_680, 4_320).expect("8K fanart");
        refuse_oversized_rgba(16_384, 1).expect("one row at the limit");
    }

    #[test]
    fn orientation_transform_rotates_image() {
        let mut image = RgbaImage::new(2, 1);
        image.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        image.put_pixel(1, 0, image::Rgba([0, 255, 0, 255]));

        let rotated = apply_orientation(DynamicImage::ImageRgba8(image), 6).to_rgba8();

        assert_eq!(rotated.dimensions(), (1, 2));
        assert_eq!(rotated.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(rotated.get_pixel(0, 1).0, [0, 255, 0, 255]);
    }

    #[test]
    fn synthesize_local_url_honors_base_path() {
        assert_eq!(
            synthesize_local_title_image_url(
                "/scryer",
                "title-1",
                TitleImageKind::Poster,
                "w500",
                "abcdef0123456789"
            ),
            "/scryer/images/titles/title-1/poster/w500?v=abcdef0123456789"
        );
    }

    #[test]
    fn avif_pipeline_generates_expected_variants() {
        let processor = HttpTitleImageProcessor::new_for_tests(true);
        let bytes = encode_test_image(ImageFormat::Png);
        let processed = processor
            .process_bytes_for_tests(
                TitleImageKind::Poster,
                "https://example.com/poster.png",
                &bytes,
                vec![
                    TitleImageVariantSpec {
                        variant_key: "w250".to_string(),
                        width: 250,
                    },
                    TitleImageVariantSpec {
                        variant_key: "w70".to_string(),
                        width: 70,
                    },
                ],
            )
            .expect("processing should succeed");

        assert_eq!(processed.source_format, "png");
        assert_eq!(processed.source_width, 800);
        assert_eq!(processed.source_height, 1200);

        let widths = processed
            .variants
            .iter()
            .map(|variant| (variant.variant_key.clone(), (variant.width, variant.height)))
            .collect::<HashMap<_, _>>();
        assert_eq!(widths.get("w250"), Some(&(250, 375)));
        assert_eq!(widths.get("w70"), Some(&(70, 105)));
        assert!(
            processed
                .variants
                .iter()
                .all(|variant| variant.digest.starts_with("blake3:"))
        );
    }

    #[test]
    fn fanart_avif_pipeline_generates_w1280_variant_without_upscaling() {
        let processor = HttpTitleImageProcessor::new_for_tests(true);
        let bytes = encode_test_image(ImageFormat::Png);

        let processed = processor
            .process_bytes_for_tests(
                TitleImageKind::Fanart,
                "https://example.com/fanart.png",
                &bytes,
                vec![TitleImageVariantSpec {
                    variant_key: "w1280".to_string(),
                    width: 1280,
                }],
            )
            .expect("processing should succeed");

        assert_eq!(processed.source_format, "png");

        let widths = processed
            .variants
            .iter()
            .map(|variant| (variant.variant_key.clone(), (variant.width, variant.height)))
            .collect::<HashMap<_, _>>();
        assert_eq!(widths.get("w1280"), Some(&(800, 1200)));
    }

    #[test]
    fn no_variants_are_stored_when_avif_disabled() {
        let processor = HttpTitleImageProcessor::new_for_tests(false);
        let bytes = encode_test_image(ImageFormat::Jpeg);
        let processed = processor
            .process_bytes_for_tests(
                TitleImageKind::Poster,
                "https://example.com/poster.jpg",
                &bytes,
                vec![TitleImageVariantSpec {
                    variant_key: "w250".to_string(),
                    width: 250,
                }],
            )
            .expect("processing should succeed");

        assert_eq!(processed.source_format, "jpeg");
        assert!(processed.variants.is_empty());
    }

    #[test]
    fn poster_variants_do_not_upscale_small_images() {
        let processor = HttpTitleImageProcessor::new_for_tests(true);
        let mut image = RgbaImage::new(120, 180);
        for pixel in image.pixels_mut() {
            *pixel = image::Rgba([32, 96, 160, 255]);
        }
        let bytes = {
            let dynamic = DynamicImage::ImageRgba8(image);
            let mut bytes = Vec::new();
            dynamic
                .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
                .expect("test image should encode");
            bytes
        };

        let processed = processor
            .process_bytes_for_tests(
                TitleImageKind::Poster,
                "https://example.com/poster-small.png",
                &bytes,
                vec![
                    TitleImageVariantSpec {
                        variant_key: "w250".to_string(),
                        width: 250,
                    },
                    TitleImageVariantSpec {
                        variant_key: "w70".to_string(),
                        width: 70,
                    },
                ],
            )
            .expect("processing should succeed");

        let widths = processed
            .variants
            .iter()
            .map(|variant| (variant.variant_key.clone(), (variant.width, variant.height)))
            .collect::<HashMap<_, _>>();
        assert_eq!(widths.get("w250"), Some(&(120, 180)));
        assert_eq!(widths.get("w70"), Some(&(70, 105)));
    }

    #[test]
    fn normalize_title_image_source_url_expands_relative_tvdb_paths() {
        assert_eq!(
            normalize_title_image_source_url(
                "/banners/movies/147325/backgrounds//5vyMUvxy6W0xU9Unnh5M7WXkh4l.jpg"
            )
            .expect("relative TVDB path should normalize"),
            "https://artworks.thetvdb.com/banners/movies/147325/backgrounds/5vyMUvxy6W0xU9Unnh5M7WXkh4l.jpg"
        );
    }

    #[test]
    fn normalize_title_image_source_url_collapses_duplicate_path_separators() {
        assert_eq!(
            normalize_title_image_source_url(
                "https://artworks.thetvdb.com/banners/posters//example.jpg"
            )
            .expect("absolute TVDB URL should normalize"),
            "https://artworks.thetvdb.com/banners/posters/example.jpg"
        );
    }

    #[test]
    fn only_a_tmdb_poster_original_is_downloaded_at_a_smaller_size() {
        use TitleImageKind::{Fanart, Poster};
        let original = "https://image.tmdb.org/t/p/original/invented.jpg";
        assert_eq!(
            download_url(Poster, original),
            "https://image.tmdb.org/t/p/w780/invented.jpg"
        );
        for (kind, url) in [
            (Fanart, original),
            (Poster, "https://image.tmdb.org/t/p/w500/invented.jpg"),
            (Poster, "https://artworks.thetvdb.com/banners/invented.jpg"),
        ] {
            assert_eq!(download_url(kind, url), url);
        }
    }

    #[tokio::test]
    async fn title_image_untrusted_fetch_blocks_local_and_private_addresses() {
        for raw in [
            "http://127.0.0.1/poster.jpg",
            "http://10.0.0.5/poster.jpg",
            "http://172.16.0.5/poster.jpg",
            "http://192.168.1.5/poster.jpg",
            "http://169.254.1.1/poster.jpg",
            "http://224.0.0.1/poster.jpg",
            "http://[::1]/poster.jpg",
            "http://[fd00::1]/poster.jpg",
            "http://[fe80::1]/poster.jpg",
            "http://[ff02::1]/poster.jpg",
        ] {
            assert!(
                scryer_outbound_http::prepare_untrusted_public_http_target(raw, "title image")
                    .await
                    .is_err(),
                "{raw} should be blocked"
            );
        }
    }

    #[tokio::test]
    async fn title_image_untrusted_fetch_allows_public_addresses() {
        scryer_outbound_http::prepare_untrusted_public_http_target(
            "http://93.184.216.34/poster.jpg",
            "title image",
        )
        .await
        .expect("literal public IP should be allowed");
    }

    #[test]
    fn cached_progressive_jpeg_sampled_finer_across_than_its_first_component_is_refused() {
        use crate::media::images::jpeg_sampling::tests::{Coding, synthetic_jpeg};
        let refused = synthetic_jpeg(7, 9, &[(1, 1), (2, 2), (1, 1)], Coding::Progressive);
        let error = encode_proxy_jpeg(&refused, 7).expect_err("finer chroma is refused");
        assert_eq!(
            error.validation_reason(),
            Some(crate::error_reasons::MEDIA_IMAGE_JPEG_SAMPLING_UNSUPPORTED)
        );

        let supported = synthetic_jpeg(7, 9, &[(2, 2), (1, 1), (1, 1)], Coding::Progressive);
        artwork_pool(2)
            .expect("artwork pool")
            .install(|| encode_proxy_jpeg(&supported, 7))
            .expect("4:2:0 still encodes");
    }

    #[test]
    fn pipeline_decodes_supported_formats() {
        let processor = HttpTitleImageProcessor::new_for_tests(false);
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let bytes = encode_test_image(format);
            let processed = processor
                .process_bytes_for_tests(
                    TitleImageKind::Poster,
                    "https://example.com/poster",
                    &bytes,
                    Vec::new(),
                )
                .expect("supported image should decode");
            assert_eq!(processed.source_width, 800);
            assert_eq!(processed.source_height, 1200);
        }
    }

    /// Opaque, graded and fully transparent pixels, with colour behind the
    /// transparent ones.
    fn graded_alpha_image(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            let alpha = match (x + y) % 7 {
                0 => 0,
                1 => 255,
                n => (n * 37 + x) as u8,
            };
            image::Rgba([(x * 5) as u8, (y * 3) as u8, ((x ^ y) * 7) as u8, alpha])
        })
    }

    /// The premultiplied-alpha box resample for an integer downscale factor,
    /// worked out in f64 independently of the code under test: sRGB to
    /// linear, multiply by alpha once, average each block, divide by the
    /// averaged alpha once, back to sRGB.
    fn reference_box_downscale(image: &RgbaImage, factor: u32) -> Vec<[f64; 4]> {
        fn to_linear(value: u8) -> f64 {
            let channel = f64::from(value) / 255.0;
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        }
        fn to_srgb_levels(value: f64) -> f64 {
            let channel = if value <= 0.0031308 {
                value * 12.92
            } else {
                1.055 * value.powf(1.0 / 2.4) - 0.055
            };
            channel.clamp(0.0, 1.0) * 255.0
        }
        let (width, height) = (image.width() / factor, image.height() / factor);
        let count = f64::from(factor * factor);
        let mut out = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let mut sums = [0.0f64; 4];
                for dy in 0..factor {
                    for dx in 0..factor {
                        let pixel = image.get_pixel(x * factor + dx, y * factor + dy).0;
                        let alpha = f64::from(pixel[3]) / 255.0;
                        for channel in 0..3 {
                            sums[channel] += to_linear(pixel[channel]) * alpha;
                        }
                        sums[3] += alpha;
                    }
                }
                let alpha = sums[3] / count;
                let colour = |sum: f64| {
                    if alpha > 0.0 {
                        to_srgb_levels(sum / count / alpha)
                    } else {
                        0.0
                    }
                };
                out.push([
                    colour(sums[0]),
                    colour(sums[1]),
                    colour(sums[2]),
                    alpha * 255.0,
                ]);
            }
        }
        out
    }

    /// The largest distance, in 8-bit levels, between `actual` and the
    /// reference over every channel of every pixel.
    fn worst_level_error(actual: &RgbaImage, reference: &[[f64; 4]]) -> f64 {
        actual
            .pixels()
            .zip(reference)
            .flat_map(|(pixel, expected)| {
                (0..4).map(move |channel| (f64::from(pixel.0[channel]) - expected[channel]).abs())
            })
            .fold(0.0, f64::max)
    }

    #[test]
    fn resize_applies_alpha_once_like_a_premultiplied_box_resample() {
        let source = graded_alpha_image(48, 72);
        for factor in [2, 3, 4] {
            let (width, height) = (48 / factor, 72 / factor);
            let reference = reference_box_downscale(&source, factor);
            let resized = resize_rgba_linear_box(&source, width, height);
            let error = worst_level_error(&resized, &reference);
            assert!(error <= 1.0, "factor {factor}: off by {error} levels");
        }
    }

    #[test]
    fn resize_shares_a_source_pixel_between_the_targets_it_straddles() {
        // Three pixels to two: each target covers one pixel and half of the middle one.
        assert_eq!(covered_source(3, 2, 0), (0, vec![2.0, 1.0]));
        assert_eq!(covered_source(3, 2, 1), (1, vec![1.0, 2.0]));
        let source = RgbaImage::from_fn(3, 3, |x, _| image::Rgba([[0, 255, 0][x as usize]; 4]));
        let resized = resize_rgba_linear_box(&source, 2, 2);
        assert!(resized.pixels().all(|pixel| pixel.0 == [255, 255, 255, 85]));

        let opaque = RgbaImage::from_fn(3, 3, |x, _| {
            let grey = [0, 255, 0][x as usize];
            image::Rgba([grey, grey, grey, 255])
        });
        let resized = resize_rgba_linear_box(&opaque, 2, 2);
        // A third of full linear light is sRGB level 156.
        assert!(
            resized
                .pixels()
                .all(|pixel| pixel.0 == [156, 156, 156, 255])
        );
    }

    #[test]
    fn transparent_pixels_contribute_no_colour() {
        // Left column fully transparent with bright red behind it, right
        // column opaque blue: the result is pure blue at half alpha.
        let split = RgbaImage::from_fn(4, 4, |x, _| {
            if x % 2 == 0 {
                image::Rgba([255, 0, 0, 0])
            } else {
                image::Rgba([0, 0, 255, 255])
            }
        });
        let resized = resize_rgba_linear_box(&split, 2, 2);
        for pixel in resized.pixels() {
            assert_eq!(pixel.0, [0, 0, 255, 128]);
        }

        // All transparent: zero colour and zero alpha, never NaN noise.
        let clear = RgbaImage::from_pixel(9, 7, image::Rgba([200, 100, 50, 0]));
        for (width, height) in [(3, 2), (4, 3), (9, 7)] {
            let resized = resize_rgba_linear_box(&clear, width, height);
            assert!(resized.pixels().all(|pixel| pixel.0 == [0, 0, 0, 0]));
        }
    }
}
