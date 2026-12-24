use std::sync::{Arc, Mutex};

use crate::error::{CoreError, CoreResult};
use crate::model::RotationDeg;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Nv12,
    Yuy2,
    Rgba8,
    Bgra8,
    Mjpeg,
}

#[derive(Debug, Clone)]
pub struct FramePacket {
    pub width: u32,
    pub height: u32,
    pub stride_y: usize,
    pub stride_uv: usize,
    pub rotation_deg: RotationDeg,
    pub format: PixelFormat,
    pub data: Arc<[u8]>,
}

impl FramePacket {
    pub fn byte_len(&self) -> usize {
        self.data.len()
    }
}

#[derive(Debug, Default)]
pub struct LatestFrameMailbox {
    slot: Mutex<Option<FramePacket>>,
}

impl LatestFrameMailbox {
    pub fn new() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }

    pub fn publish(&self, frame: FramePacket) -> CoreResult<bool> {
        let mut guard = self
            .slot
            .lock()
            .map_err(|_| CoreError::LockPoisoned("LatestFrameMailbox::publish"))?;
        Ok(guard.replace(frame).is_some())
    }

    pub fn take_latest(&self) -> CoreResult<Option<FramePacket>> {
        let mut guard = self
            .slot
            .lock()
            .map_err(|_| CoreError::LockPoisoned("LatestFrameMailbox::take_latest"))?;
        Ok(guard.take())
    }
}
