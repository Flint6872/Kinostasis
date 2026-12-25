use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};

use image::codecs::jpeg::JpegEncoder;
use image::imageops::{FilterType, resize};
use image::{ExtendedColorType, RgbImage};

use crate::error::{CoreError, CoreResult};
use crate::frame::{FramePacket, PixelFormat};
use crate::path::validate_relative_path;

pub const DEFAULT_JPEG_QUALITY: u8 = 94;
pub const DEFAULT_THUMB_WIDTH: u32 = 320;
pub const DEFAULT_THUMB_JPEG_QUALITY: u8 = 82;

/// Bounded permit pool to cap concurrent background JPEG encode/save jobs.
#[derive(Debug)]
pub struct EncodePermits {
    state: Arc<(Mutex<usize>, Condvar)>,
}

pub struct EncodePermitGuard {
    state: Arc<(Mutex<usize>, Condvar)>,
}

impl EncodePermits {
    pub fn new(max_jobs: usize) -> Self {
        let cap = max_jobs.max(1);
        Self {
            state: Arc::new((Mutex::new(cap), Condvar::new())),
        }
    }

    pub fn acquire(&self) -> CoreResult<EncodePermitGuard> {
        let (lock, cvar) = &*self.state;
        let mut available = lock
            .lock()
            .map_err(|_| CoreError::LockPoisoned("EncodePermits::acquire"))?;
        while *available == 0 {
            available = cvar
                .wait(available)
                .map_err(|_| CoreError::LockPoisoned("EncodePermits::acquire wait"))?;
        }
        *available -= 1;
        Ok(EncodePermitGuard {
            state: Arc::clone(&self.state),
        })
    }
}

impl Drop for EncodePermitGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.state;
        if let Ok(mut available) = lock.lock() {
            *available += 1;
            cvar.notify_one();
        }
    }
}

fn encode_rgb_jpeg(img: &RgbImage, quality: u8) -> CoreResult<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    encoder
        .encode(
            img.as_raw(),
            img.width(),
            img.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|err| CoreError::Io {
            path: std::path::PathBuf::from("<memory.jpg>"),
            source: std::io::Error::other(err.to_string()),
        })?;
    Ok(out)
}

pub fn encode_packet_to_jpeg(packet: &FramePacket, quality: u8) -> CoreResult<Vec<u8>> {
    if packet.format == PixelFormat::Mjpeg {
        return Ok(packet.data.to_vec());
    }
    let img = decode_packet_to_rgb8(packet)?;
    encode_rgb_jpeg(&img, quality)
}

pub fn generate_thumbnail_jpeg(
    packet: &FramePacket,
    max_width: u32,
    quality: u8,
) -> CoreResult<Vec<u8>> {
    let img = decode_packet_to_rgb8(packet)?;
    let target_img = if img.width() > max_width && max_width > 0 {
        let ratio = max_width as f32 / img.width() as f32;
        let new_h = ((img.height() as f32 * ratio).round() as u32).max(1);
        resize(&img, max_width, new_h, FilterType::Triangle)
    } else {
        img
    };
    encode_rgb_jpeg(&target_img, quality)
}

/// Atomically writes bytes to `target_path` via a sibling temp file + rename.
pub fn write_bytes_atomic(target_path: &Path, bytes: &[u8]) -> CoreResult<()> {
    let parent = target_path.parent().ok_or_else(|| CoreError::InvalidPath {
        path: target_path.display().to_string(),
        reason: "target path has no parent directory",
    })?;
    fs::create_dir_all(parent).map_err(|source| CoreError::Io {
        path: parent.to_path_buf(),
        source,
    })?;

    let file_name = target_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("asset");
    let tmp_path = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));

    let write_res = (|| -> CoreResult<()> {
        let mut file = File::create(&tmp_path).map_err(|source| CoreError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        file.write_all(bytes).map_err(|source| CoreError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        file.sync_all().map_err(|source| CoreError::Io {
            path: tmp_path.clone(),
            source,
        })?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    fs::rename(&tmp_path, target_path).map_err(|source| {
        let _ = fs::remove_file(&tmp_path);
        CoreError::Io {
            path: target_path.to_path_buf(),
            source,
        }
    })
}

/// Validates relative paths and atomically saves both full frame (Q94) and 320px thumbnail.
pub fn save_frame_assets(
    root_dir: &Path,
    packet: &FramePacket,
    image_rel: &str,
    thumb_rel: &str,
) -> CoreResult<()> {
    validate_relative_path(image_rel)?;
    validate_relative_path(thumb_rel)?;

    let frame_jpg = encode_packet_to_jpeg(packet, DEFAULT_JPEG_QUALITY)?;
    let thumb_jpg =
        generate_thumbnail_jpeg(packet, DEFAULT_THUMB_WIDTH, DEFAULT_THUMB_JPEG_QUALITY)?;

    write_bytes_atomic(&root_dir.join(image_rel), &frame_jpg)?;
    write_bytes_atomic(&root_dir.join(thumb_rel), &thumb_jpg)?;
    Ok(())
}

fn nv12_to_rgb8(packet: &FramePacket) -> CoreResult<RgbImage> {
    let w = packet.width as usize;
    let h = packet.height as usize;
    let y_stride = if packet.stride_y > 0 {
        packet.stride_y
    } else {
        w
    };
    let uv_stride = if packet.stride_uv > 0 {
        packet.stride_uv
    } else {
        w
    };
    let y_plane_len = y_stride * h;
    let uv_rows = h.div_ceil(2);
    let required = y_plane_len + uv_stride * uv_rows;

    if packet.data.len() < required {
        return Err(CoreError::NotImplemented(
            "NV12 buffer shorter than expected",
        ));
    }

    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        let y_row = y * y_stride;
        let uv_row = y_plane_len + (y / 2) * uv_stride;
        for x in 0..w {
            let luma = packet.data[y_row + x];
            let uv_idx = uv_row + (x / 2) * 2;
            let u = packet.data[uv_idx];
            let v = packet.data[uv_idx + 1];
            rgb.extend_from_slice(&yuv_to_rgb(luma, u, v));
        }
    }

    RgbImage::from_raw(packet.width, packet.height, rgb)
        .ok_or(CoreError::NotImplemented("failed to build NV12 RGB buffer"))
}

fn yuy2_to_rgb8(packet: &FramePacket) -> CoreResult<RgbImage> {
    let w = packet.width as usize;
    let h = packet.height as usize;
    let stride = if packet.stride_y > 0 {
        packet.stride_y
    } else {
        w * 2
    };
    if packet.data.len() < stride * h {
        return Err(CoreError::NotImplemented(
            "YUY2 buffer shorter than expected",
        ));
    }

    let mut rgb = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        let row = &packet.data[y * stride..y * stride + w * 2];
        for pair in row.chunks_exact(4) {
            let y0 = pair[0];
            let u = pair[1];
            let y1 = pair[2];
            let v = pair[3];
            rgb.extend_from_slice(&yuv_to_rgb(y0, u, v));
            rgb.extend_from_slice(&yuv_to_rgb(y1, u, v));
        }
        // Handle odd width gracefully if it ever occurs.
        if w % 2 == 1 && row.len() >= 2 {
            let y_last = row[row.len() - 2];
            rgb.extend_from_slice(&yuv_to_rgb(y_last, 128, 128));
        }
    }

    RgbImage::from_raw(packet.width, packet.height, rgb)
        .ok_or(CoreError::NotImplemented("failed to build YUY2 RGB buffer"))
}

/// Decodes any supported `FramePacket` (`Nv12`, `Yuy2`, `Rgba8`, `Bgra8`, `Mjpeg`) into RGB8.
pub fn decode_packet_to_rgb8(packet: &FramePacket) -> CoreResult<RgbImage> {
    let w = packet.width as usize;
    let h = packet.height as usize;
    if w == 0 || h == 0 {
        return Err(CoreError::NotImplemented("zero-sized frame"));
    }

    match packet.format {
        PixelFormat::Nv12 => nv12_to_rgb8(packet),
        PixelFormat::Yuy2 => yuy2_to_rgb8(packet),
        PixelFormat::Mjpeg => {
            image::load_from_memory_with_format(&packet.data, image::ImageFormat::Jpeg)
                .map(|img| img.to_rgb8())
                .map_err(|err| CoreError::Io {
                    path: std::path::PathBuf::from("<mjpeg-frame>"),
                    source: std::io::Error::other(err.to_string()),
                })
        }
        PixelFormat::Rgba8 | PixelFormat::Bgra8 => {
            let swap_rb = packet.format == PixelFormat::Bgra8;
            let mut rgb = Vec::with_capacity(w * h * 3);
            for y in 0..h {
                let row_start = y * packet.stride_y;
                let row_end = row_start + w * 4;
                let Some(row) = packet.data.get(row_start..row_end) else {
                    return Err(CoreError::NotImplemented(
                        "frame buffer shorter than stride",
                    ));
                };
                for px in row.chunks_exact(4) {
                    if swap_rb {
                        rgb.extend_from_slice(&[px[2], px[1], px[0]]);
                    } else {
                        rgb.extend_from_slice(&[px[0], px[1], px[2]]);
                    }
                }
            }
            RgbImage::from_raw(packet.width, packet.height, rgb).ok_or(CoreError::NotImplemented(
                "failed to build RGB image buffer",
            ))
        }
    }
}

/// Fast nearest-neighbor preview sampler (`grid_w` x `grid_h`) without decoding
/// the full frame for `Nv12`, `Yuy2`, `Rgba8`, or `Bgra8`.
pub fn sample_packet_grid(
    packet: &FramePacket,
    grid_w: u32,
    grid_h: u32,
) -> CoreResult<Vec<[u8; 3]>> {
    if grid_w == 0 || grid_h == 0 || packet.width == 0 || packet.height == 0 {
        return Ok(Vec::new());
    }

    if packet.format == PixelFormat::Mjpeg {
        let img = decode_packet_to_rgb8(packet)?;
        let mut out = Vec::with_capacity((grid_w * grid_h) as usize);
        for gy in 0..grid_h {
            let sy = (gy * img.height() / grid_h).min(img.height() - 1);
            for gx in 0..grid_w {
                let sx = (gx * img.width() / grid_w).min(img.width() - 1);
                out.push(img.get_pixel(sx, sy).0);
            }
        }
        return Ok(out);
    }

    let w = packet.width as usize;
    let h = packet.height as usize;
    let mut out = Vec::with_capacity((grid_w * grid_h) as usize);
    for gy in 0..grid_h as usize {
        let sy = (gy * h / grid_h as usize).min(h - 1);
        for gx in 0..grid_w as usize {
            let sx = (gx * w / grid_w as usize).min(w - 1);
            let px = match packet.format {
                PixelFormat::Nv12 => {
                    let y_stride = if packet.stride_y > 0 {
                        packet.stride_y
                    } else {
                        w
                    };
                    let uv_stride = if packet.stride_uv > 0 {
                        packet.stride_uv
                    } else {
                        w
                    };
                    let y_idx = sy * y_stride + sx;
                    let uv_idx = y_stride * h + (sy / 2) * uv_stride + (sx / 2) * 2;
                    let y = packet.data.get(y_idx).copied().unwrap_or(0);
                    let u = packet.data.get(uv_idx).copied().unwrap_or(128);
                    let v = packet.data.get(uv_idx + 1).copied().unwrap_or(128);
                    yuv_to_rgb(y, u, v)
                }
                PixelFormat::Yuy2 => {
                    let stride = if packet.stride_y > 0 {
                        packet.stride_y
                    } else {
                        w * 2
                    };
                    let base = sy * stride + (sx / 2) * 4;
                    let y_off = if sx % 2 == 0 { base } else { base + 2 };
                    let y = packet.data.get(y_off).copied().unwrap_or(0);
                    let u = packet.data.get(base + 1).copied().unwrap_or(128);
                    let v = packet.data.get(base + 3).copied().unwrap_or(128);
                    yuv_to_rgb(y, u, v)
                }
                PixelFormat::Rgba8 => {
                    let base = sy * packet.stride_y + sx * 4;
                    [
                        packet.data.get(base).copied().unwrap_or(0),
                        packet.data.get(base + 1).copied().unwrap_or(0),
                        packet.data.get(base + 2).copied().unwrap_or(0),
                    ]
                }
                PixelFormat::Bgra8 => {
                    let base = sy * packet.stride_y + sx * 4;
                    [
                        packet.data.get(base + 2).copied().unwrap_or(0),
                        packet.data.get(base + 1).copied().unwrap_or(0),
                        packet.data.get(base).copied().unwrap_or(0),
                    ]
                }
                PixelFormat::Mjpeg => [0, 0, 0],
            };
            out.push(px);
        }
    }
    Ok(out)
}

#[inline]
fn yuv_to_rgb(y: u8, u: u8, v: u8) -> [u8; 3] {
    let y = y as i32;
    let u = (u as i32) - 128;
    let v = (v as i32) - 128;

    // Full-range BT.601 YUV -> RGB
    let r = (y + ((359 * v) >> 8)).clamp(0, 255) as u8;
    let g = (y - ((88 * u + 183 * v) >> 8)).clamp(0, 255) as u8;
    let b = (y + ((454 * u) >> 8)).clamp(0, 255) as u8;
    [r, g, b]
}

#[inline]
fn yuv_to_rgba(y: u8, u: u8, v: u8) -> [u8; 4] {
    let [r, g, b] = yuv_to_rgb(y, u, v);
    [r, g, b, 255]
}

/// Decodes `packet` directly into a tightly packed **RGBA8** buffer (expected by `image::RgbaImage`)
/// scaled down to at most `max_width` pixels wide.
pub fn decode_packet_to_bgra_resized(
    packet: &FramePacket,
    max_width: u32,
) -> CoreResult<(u32, u32, Vec<u8>)> {
    decode_packet_to_bgra_resized_adj(packet, max_width, &ColorAdjustments::default())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorAdjustments {
    /// Gain / exposure multiplier (0.5x to 3.0x, default 1.0).
    pub gain: f32,
    /// Brightness offset (-128 to 128, default 0.0).
    pub brightness: f32,
    /// Contrast multiplier (0.5 to 2.0, default 1.0).
    pub contrast: f32,
}

impl Default for ColorAdjustments {
    fn default() -> Self {
        Self {
            gain: 1.0,
            brightness: 0.0,
            contrast: 1.0,
        }
    }
}

#[inline]
fn apply_adjustments(r: u8, g: u8, b: u8, adj: &ColorAdjustments) -> [u8; 3] {
    if adj.gain == 1.0 && adj.brightness == 0.0 && adj.contrast == 1.0 {
        return [r, g, b];
    }

    let apply_channel = |val: u8| -> u8 {
        let mut f = val as f32;
        // 1. Gain (Exposure boost)
        f *= adj.gain;
        // 2. Brightness offset
        f += adj.brightness;
        // 3. Contrast around mid-gray 128
        if adj.contrast != 1.0 {
            f = (f - 128.0) * adj.contrast + 128.0;
        }
        f.clamp(0.0, 255.0).round() as u8
    };

    [apply_channel(r), apply_channel(g), apply_channel(b)]
}

#[inline]
fn yuv_to_rgb_adj(y: u8, u: u8, v: u8, adj: &ColorAdjustments) -> [u8; 3] {
    let y = y as i32;
    let u = (u as i32) - 128;
    let v = (v as i32) - 128;

    let r = (y + ((359 * v) >> 8)).clamp(0, 255) as u8;
    let g = (y - ((88 * u + 183 * v) >> 8)).clamp(0, 255) as u8;
    let b = (y + ((454 * u) >> 8)).clamp(0, 255) as u8;

    apply_adjustments(r, g, b, adj)
}

#[inline]
fn yuv_to_rgba_adj(y: u8, u: u8, v: u8, adj: &ColorAdjustments) -> [u8; 4] {
    let [r, g, b] = yuv_to_rgb_adj(y, u, v, adj);
    [r, g, b, 255]
}

/// Decodes `packet` into an **RGBA8** buffer with color adjustments applied.
pub fn decode_packet_to_bgra_resized_adj(
    packet: &FramePacket,
    max_width: u32,
    adj: &ColorAdjustments,
) -> CoreResult<(u32, u32, Vec<u8>)> {
    let src_w = packet.width;
    let src_h = packet.height;
    if src_w == 0 || src_h == 0 {
        return Err(CoreError::NotImplemented("zero-sized frame"));
    }

    if packet.format == PixelFormat::Mjpeg {
        let img = decode_packet_to_rgb8(packet)?;
        let resized = if max_width > 0 && img.width() > max_width {
            let ratio = max_width as f32 / img.width() as f32;
            let new_h = ((img.height() as f32 * ratio).round() as u32).max(1);
            resize(&img, max_width, new_h, FilterType::Triangle)
        } else {
            img
        };
        let (w, h) = (resized.width(), resized.height());
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for px in resized.pixels() {
            let [r, g, b] = apply_adjustments(px[0], px[1], px[2], adj);
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
        return Ok((w, h, rgba));
    }

    let (dst_w, dst_h) = if max_width > 0 && src_w > max_width {
        let ratio = max_width as f32 / src_w as f32;
        (max_width, ((src_h as f32 * ratio).round() as u32).max(1))
    } else {
        (src_w, src_h)
    };

    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = Vec::with_capacity(dw * dh * 4);

    for dy in 0..dh {
        let sy = (dy * sh / dh).min(sh - 1);
        for dx in 0..dw {
            let sx = (dx * sw / dw).min(sw - 1);
            let px = match packet.format {
                PixelFormat::Nv12 => {
                    let y_stride = if packet.stride_y > 0 {
                        packet.stride_y
                    } else {
                        sw
                    };
                    let uv_stride = if packet.stride_uv > 0 {
                        packet.stride_uv
                    } else {
                        sw
                    };
                    let y_idx = sy * y_stride + sx;
                    let uv_idx = y_stride * sh + (sy / 2) * uv_stride + (sx / 2) * 2;
                    let y = packet.data.get(y_idx).copied().unwrap_or(0);
                    let u = packet.data.get(uv_idx).copied().unwrap_or(128);
                    let v = packet.data.get(uv_idx + 1).copied().unwrap_or(128);
                    yuv_to_rgba_adj(y, u, v, adj)
                }
                PixelFormat::Yuy2 => {
                    let stride = if packet.stride_y > 0 {
                        packet.stride_y
                    } else {
                        sw * 2
                    };
                    let base = sy * stride + (sx / 2) * 4;
                    let y_off = if sx % 2 == 0 { base } else { base + 2 };
                    let y = packet.data.get(y_off).copied().unwrap_or(0);
                    let u = packet.data.get(base + 1).copied().unwrap_or(128);
                    let v = packet.data.get(base + 3).copied().unwrap_or(128);
                    yuv_to_rgba_adj(y, u, v, adj)
                }
                PixelFormat::Rgba8 => {
                    let base = sy * packet.stride_y + sx * 4;
                    let r = packet.data.get(base).copied().unwrap_or(0);
                    let g = packet.data.get(base + 1).copied().unwrap_or(0);
                    let b = packet.data.get(base + 2).copied().unwrap_or(0);
                    let [r, g, b] = apply_adjustments(r, g, b, adj);
                    [r, g, b, 255]
                }
                PixelFormat::Bgra8 => {
                    let base = sy * packet.stride_y + sx * 4;
                    let b = packet.data.get(base).copied().unwrap_or(0);
                    let g = packet.data.get(base + 1).copied().unwrap_or(0);
                    let r = packet.data.get(base + 2).copied().unwrap_or(0);
                    let [r, g, b] = apply_adjustments(r, g, b, adj);
                    [r, g, b, 255]
                }
                PixelFormat::Mjpeg => [0, 0, 0, 255],
            };
            out.extend_from_slice(&px);
        }
    }

    Ok((dst_w, dst_h, out))
}
