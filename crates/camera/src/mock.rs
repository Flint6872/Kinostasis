use std::sync::Arc;

use kinostasis_core::error::CoreResult;
use kinostasis_core::frame::{FramePacket, LatestFrameMailbox, PixelFormat};
use kinostasis_core::model::RotationDeg;

pub struct MockCamera {
    width: u32,
    height: u32,
    counter: u32,
    mailbox: Arc<LatestFrameMailbox>,
}

impl MockCamera {
    pub fn new(width: u32, height: u32, mailbox: Arc<LatestFrameMailbox>) -> Self {
        Self {
            width,
            height,
            counter: 0,
            mailbox,
        }
    }

    pub fn mailbox(&self) -> &Arc<LatestFrameMailbox> {
        &self.mailbox
    }

    pub fn push_next_frame(&mut self) -> CoreResult<bool> {
        let packet = self.build_frame();
        self.mailbox.publish(packet)
    }

    pub fn build_frame(&mut self) -> FramePacket {
        let stride_y = (self.width as usize) * 4;
        let mut buf = vec![0u8; stride_y * (self.height as usize)];
        let phase = (self.counter.wrapping_mul(17) & 0xFF) as u8;

        for y in 0..self.height as usize {
            for x in 0..self.width as usize {
                let offset = y * stride_y + x * 4;
                buf[offset] = phase.wrapping_add(x as u8);
                buf[offset + 1] = phase.wrapping_add(y as u8);
                buf[offset + 2] = 0x80;
                buf[offset + 3] = 0xFF;
            }
        }

        self.counter = self.counter.wrapping_add(1);

        FramePacket {
            width: self.width,
            height: self.height,
            stride_y,
            stride_uv: 0,
            rotation_deg: RotationDeg::D0,
            format: PixelFormat::Rgba8,
            data: Arc::from(buf),
        }
    }
}
