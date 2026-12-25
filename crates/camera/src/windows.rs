#![cfg(target_os = "windows")]
// Media Foundation / UVC implementation will live here.
use std::ffi::c_void;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use kinostasis_core::error::{CoreError, CoreResult};
use kinostasis_core::frame::{FramePacket, LatestFrameMailbox, PixelFormat};
use kinostasis_core::model::RotationDeg;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaSource, IMFMediaType, IMFSample, IMFSourceReader, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_E_NO_MORE_TYPES,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_SUBTYPE, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_STREAMTICK, MF_VERSION, MFCreateAttributes,
    MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFSTARTUP_LITE, MFShutdown,
    MFStartup, MFVideoFormat_MJPG, MFVideoFormat_NV12, MFVideoFormat_YUY2,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::{GUID, PWSTR};

const FIRST_VIDEO_STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

#[derive(Debug, Clone)]
pub struct CameraDeviceInfo {
    pub index: usize,
    pub name: String,
    pub symbolic_link: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NegotiatedFormat {
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub stride_y: usize,
    pub stride_uv: usize,
}

fn mf_err(context: &str, err: impl std::fmt::Display) -> CoreError {
    CoreError::Io {
        path: PathBuf::from("<media-foundation>"),
        source: io::Error::other(format!("{context}: {err}")),
    }
}

/// RAII guard for COM + Media Foundation lifetime on the current thread.
struct ComMfGuard {
    uninit_com: bool,
    mf_started: bool,
}

impl ComMfGuard {
    fn new() -> CoreResult<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let uninit_com = if hr.is_ok() {
            true
        } else if hr == RPC_E_CHANGED_MODE {
            // Thread already initialized COM in another apartment mode; safe to continue.
            false
        } else {
            return Err(mf_err("CoInitializeEx failed", hr));
        };

        if let Err(err) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) } {
            if uninit_com {
                unsafe { CoUninitialize() };
            }
            return Err(mf_err("MFStartup failed", err));
        }

        Ok(Self {
            uninit_com,
            mf_started: true,
        })
    }
}

impl Drop for ComMfGuard {
    fn drop(&mut self) {
        if self.mf_started {
            let _ = unsafe { MFShutdown() };
        }
        if self.uninit_com {
            unsafe { CoUninitialize() };
        }
    }
}

/// Holds the raw `IMFActivate` array allocated by `MFEnumDeviceSources`.
struct DeviceList {
    ptr: *mut Option<IMFActivate>,
    count: u32,
}

impl DeviceList {
    fn enumerate() -> CoreResult<Self> {
        let mut attrs = None;
        unsafe { MFCreateAttributes(&mut attrs, 1) }
            .map_err(|e| mf_err("MFCreateAttributes failed", e))?;
        let attrs = attrs.ok_or_else(|| mf_err("MFCreateAttributes returned None", ""))?;

        unsafe {
            attrs.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
        }
        .map_err(|e| mf_err("SetGUID(VIDCAP) failed", e))?;

        let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;
        unsafe { MFEnumDeviceSources(&attrs, &mut ptr, &mut count) }
            .map_err(|e| mf_err("MFEnumDeviceSources failed", e))?;

        Ok(Self { ptr, count })
    }

    fn as_slice(&self) -> &[Option<IMFActivate>] {
        if self.ptr.is_null() || self.count == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.ptr, self.count as usize) }
        }
    }
}

impl Drop for DeviceList {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // Drop each COM interface pointer before freeing the backing allocation.
            let slice = unsafe { std::slice::from_raw_parts_mut(self.ptr, self.count as usize) };
            for slot in slice {
                let _ = slot.take();
            }
            unsafe { CoTaskMemFree(Some(self.ptr as *const c_void)) };
        }
    }
}

fn read_allocated_string(activate: &IMFActivate, key: &GUID) -> CoreResult<String> {
    let mut pwstr = PWSTR::null();
    let mut len: u32 = 0;
    unsafe { activate.GetAllocatedString(key, &mut pwstr, &mut len) }
        .map_err(|e| mf_err("GetAllocatedString failed", e))?;

    let result = if pwstr.is_null() {
        Ok(String::new())
    } else {
        let s = unsafe { pwstr.to_string() }.map_err(|e| mf_err("UTF-16 conversion failed", e));
        unsafe { CoTaskMemFree(Some(pwstr.0 as *const c_void)) };
        s
    };
    result
}

/// Enumerates attached Windows video capture (UVC) devices.
pub fn list_cameras() -> CoreResult<Vec<CameraDeviceInfo>> {
    let _guard = ComMfGuard::new()?;
    let list = DeviceList::enumerate()?;
    let mut devices = Vec::with_capacity(list.count as usize);

    for (index, slot) in list.as_slice().iter().enumerate() {
        let Some(activate) = slot else {
            continue;
        };
        let name = read_allocated_string(activate, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
            .unwrap_or_else(|_| format!("Camera {index}"));
        let symbolic_link =
            read_allocated_string(activate, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)
                .unwrap_or_default();
        devices.push(CameraDeviceInfo {
            index,
            name,
            symbolic_link,
        });
    }

    Ok(devices)
}

fn format_priority(subtype: GUID) -> Option<(PixelFormat, u8)> {
    if subtype == MFVideoFormat_NV12 {
        Some((PixelFormat::Nv12, 0))
    } else if subtype == MFVideoFormat_MJPG {
        Some((PixelFormat::Mjpeg, 1))
    } else if subtype == MFVideoFormat_YUY2 {
        Some((PixelFormat::Yuy2, 2))
    } else {
        None
    }
}

fn default_strides(format: PixelFormat, width: u32) -> (usize, usize) {
    match format {
        PixelFormat::Nv12 => (width as usize, width as usize),
        PixelFormat::Yuy2 => ((width as usize) * 2, 0),
        PixelFormat::Mjpeg => (0, 0),
        PixelFormat::Rgba8 | PixelFormat::Bgra8 => ((width as usize) * 4, 0),
    }
}

fn describe_media_type(mt: &IMFMediaType, format: PixelFormat) -> CoreResult<NegotiatedFormat> {
    let packed_size = unsafe { mt.GetUINT64(&MF_MT_FRAME_SIZE) }
        .map_err(|e| mf_err("GetUINT64(MF_MT_FRAME_SIZE) failed", e))?;
    let width = (packed_size >> 32) as u32;
    let height = (packed_size & 0xFFFF_FFFF) as u32;

    let (default_y, default_uv) = default_strides(format, width);
    let stride_y = match unsafe { mt.GetUINT32(&MF_MT_DEFAULT_STRIDE) } {
        Ok(raw) => (raw as i32).unsigned_abs() as usize,
        Err(_) => default_y,
    };
    let stride_uv = match format {
        PixelFormat::Nv12 => stride_y,
        _ => default_uv,
    };

    Ok(NegotiatedFormat {
        format,
        width,
        height,
        stride_y,
        stride_uv,
    })
}

/// Negotiates `Nv12` -> `Mjpeg` -> `Yuy2`, preferring the highest pixel count within the best format.
fn negotiate_format(reader: &IMFSourceReader) -> CoreResult<NegotiatedFormat> {
    let mut best: Option<(u8, u64, IMFMediaType, PixelFormat)> = None;
    let mut idx: u32 = 0;

    loop {
        let mt = match unsafe { reader.GetNativeMediaType(FIRST_VIDEO_STREAM, idx) } {
            Ok(mt) => mt,
            Err(err) if err.code() == MF_E_NO_MORE_TYPES => break,
            Err(_) => {
                idx = idx.saturating_add(1);
                continue;
            }
        };
        idx = idx.saturating_add(1);

        let Ok(subtype) = (unsafe { mt.GetGUID(&MF_MT_SUBTYPE) }) else {
            continue;
        };
        let Some((fmt, rank)) = format_priority(subtype) else {
            continue;
        };
        let Ok(packed_size) = (unsafe { mt.GetUINT64(&MF_MT_FRAME_SIZE) }) else {
            continue;
        };
        let width = packed_size >> 32;
        let height = packed_size & 0xFFFF_FFFF;
        let pixels = width * height;

        let replace = match &best {
            None => true,
            Some((best_rank, best_pixels, _, _)) => {
                rank < *best_rank || (rank == *best_rank && pixels > *best_pixels)
            }
        };
        if replace {
            best = Some((rank, pixels, mt, fmt));
        }
    }

    let Some((_, _, chosen_mt, chosen_fmt)) = best else {
        return Err(mf_err(
            "no supported format found (wanted Nv12, Mjpeg, or Yuy2)",
            "",
        ));
    };

    unsafe { reader.SetCurrentMediaType(FIRST_VIDEO_STREAM, None, &chosen_mt) }
        .map_err(|e| mf_err("SetCurrentMediaType failed", e))?;

    let active_mt = unsafe { reader.GetCurrentMediaType(FIRST_VIDEO_STREAM) }
        .map_err(|e| mf_err("GetCurrentMediaType failed", e))?;
    describe_media_type(&active_mt, chosen_fmt)
}

fn copy_sample_to_packet(sample: &IMFSample, fmt: NegotiatedFormat) -> CoreResult<FramePacket> {
    let buffer = unsafe { sample.ConvertToContiguousBuffer() }
        .map_err(|e| mf_err("ConvertToContiguousBuffer failed", e))?;

    let mut data_ptr: *mut u8 = std::ptr::null_mut();
    let mut cur_len: u32 = 0;
    unsafe { buffer.Lock(&mut data_ptr, None, Some(&mut cur_len)) }
        .map_err(|e| mf_err("IMFMediaBuffer::Lock failed", e))?;

    let data: Arc<[u8]> = if data_ptr.is_null() || cur_len == 0 {
        Arc::from([])
    } else {
        let slice = unsafe { std::slice::from_raw_parts(data_ptr, cur_len as usize) };
        Arc::from(slice)
    };

    let _ = unsafe { buffer.Unlock() };

    Ok(FramePacket {
        width: fmt.width,
        height: fmt.height,
        stride_y: fmt.stride_y,
        stride_uv: fmt.stride_uv,
        rotation_deg: RotationDeg::D0,
        format: fmt.format,
        data,
    })
}

pub struct WindowsCamera {
    format: NegotiatedFormat,
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl WindowsCamera {
    /// Opens `device_index`, negotiates `Nv12` -> `Mjpeg` -> `Yuy2`, and starts
    /// pushing live frames into `mailbox` on a dedicated capture thread.
    pub fn start(device_index: usize, mailbox: Arc<LatestFrameMailbox>) -> CoreResult<Self> {
        let (init_tx, init_rx) = std::sync::mpsc::channel::<CoreResult<NegotiatedFormat>>();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop_flag);

        let worker = thread::Builder::new()
            .name("kinostasis-uvc".to_owned())
            .spawn(move || {
                let setup = (|| -> CoreResult<(ComMfGuard, IMFSourceReader, NegotiatedFormat)> {
                    let guard = ComMfGuard::new()?;
                    let list = DeviceList::enumerate()?;
                    let activate = list
                        .as_slice()
                        .get(device_index)
                        .and_then(|s| s.as_ref())
                        .ok_or_else(|| mf_err("camera device index out of range", device_index))?;

                    let source: IMFMediaSource = unsafe { activate.ActivateObject() }
                        .map_err(|e| mf_err("ActivateObject(IMFMediaSource) failed", e))?;
                    let reader = unsafe { MFCreateSourceReaderFromMediaSource(&source, None) }
                        .map_err(|e| mf_err("MFCreateSourceReaderFromMediaSource failed", e))?;
                    let fmt = negotiate_format(&reader)?;
                    Ok((guard, reader, fmt))
                })();

                let (_guard, reader, fmt) = match setup {
                    Ok(state) => {
                        let _ = init_tx.send(Ok(state.2));
                        state
                    }
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

                while !stop_worker.load(Ordering::Relaxed) {
                    let mut flags: u32 = 0;
                    let mut sample: Option<IMFSample> = None;
                    let res = unsafe {
                        reader.ReadSample(
                            FIRST_VIDEO_STREAM,
                            0,
                            None,
                            Some(&mut flags),
                            None,
                            Some(&mut sample),
                        )
                    };
                    if res.is_err() || (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                        break;
                    }
                    if (flags & MF_SOURCE_READERF_STREAMTICK.0 as u32) != 0 {
                        continue;
                    }
                    if let Some(s) = sample
                        && let Ok(packet) = copy_sample_to_packet(&s, fmt)
                    {
                        let _ = mailbox.publish(packet);
                    }
                }
            })
            .map_err(|e| mf_err("failed to spawn UVC capture thread", e))?;

        let format = init_rx
            .recv()
            .map_err(|_| mf_err("UVC capture thread exited before init", ""))??;

        Ok(Self {
            format,
            stop_flag,
            worker: Some(worker),
        })
    }

    pub fn format(&self) -> NegotiatedFormat {
        self.format
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WindowsCamera {
    fn drop(&mut self) {
        self.stop();
    }
}
