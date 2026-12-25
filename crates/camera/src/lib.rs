#[cfg(feature = "mock")]
pub mod mock;

#[cfg(target_os = "windows")]
pub mod windows;
pub use windows::{CameraDeviceInfo, NegotiatedFormat, WindowsCamera, list_cameras};

#[cfg(target_os = "android")]
pub mod android;

#[cfg(feature = "mock")]
pub use mock::MockCamera;

#[cfg(test)]
mod tests {
    use super::*;
    use kinostasis_core::frame::{LatestFrameMailbox, PixelFormat};
    use std::sync::Arc;

    #[test]
    #[cfg(feature = "mock")]
    fn mailbox_overwrites_stale_frames() -> kinostasis_core::error::CoreResult<()> {
        let mailbox = Arc::new(LatestFrameMailbox::new());
        let mut cam = MockCamera::new(8, 8, Arc::clone(&mailbox));

        assert!(!cam.push_next_frame()?); // first frame, nothing dropped
        assert!(cam.push_next_frame()?); // second overwrites first

        let latest = mailbox.take_latest()?;
        assert!(latest.is_some());
        if let Some(pkt) = latest {
            assert_eq!(pkt.width, 8);
            assert_eq!(pkt.height, 8);
            assert_eq!(pkt.format, PixelFormat::Rgba8);
            assert_eq!(pkt.byte_len(), 8 * 8 * 4);
            // Second frame starts at phase = 17.
            assert_eq!(pkt.data[0], 17);
        }

        assert!(mailbox.take_latest()?.is_none());
        Ok(())
    }
}
