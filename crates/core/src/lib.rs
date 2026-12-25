pub mod budget;
pub mod error;
pub mod frame;
pub mod model;
pub mod path;
pub mod runner;
pub mod store;

#[cfg(feature = "jpeg")]
pub mod media;
pub use media::{
    ColorAdjustments, DEFAULT_JPEG_QUALITY, DEFAULT_THUMB_JPEG_QUALITY, DEFAULT_THUMB_WIDTH,
    EncodePermitGuard, EncodePermits, decode_packet_to_bgra_resized,
    decode_packet_to_bgra_resized_adj, decode_packet_to_rgb8, encode_packet_to_jpeg,
    generate_thumbnail_jpeg, sample_packet_grid, save_frame_assets, write_bytes_atomic,
};

pub use budget::MemoryBudget;
pub use error::{CoreError, CoreResult};
pub use frame::{FramePacket, LatestFrameMailbox, PixelFormat};
pub use model::{
    CURRENT_SCHEMA_VERSION, DEFAULT_FPS, FrameEntry, KeyParams, Project, RotationDeg, Take,
};
pub use path::{frame_rel_path, thumb_rel_path, validate_relative_path};
pub use runner::{BackgroundRunner, InlineRunner};

#[cfg(feature = "sqlite-store")]
pub use store::SqliteProjectStore;
pub use store::{JsonProjectStore, PROJECT_FILENAME, ProjectStore};

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> CoreResult<PathBuf> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("kinostasis_{label}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).map_err(|source| CoreError::Io {
            path: dir.clone(),
            source,
        })?;
        Ok(dir)
    }

    #[test]
    fn json_store_atomic_round_trip() -> CoreResult<()> {
        let dir = unique_temp_dir("roundtrip")?;
        let store = JsonProjectStore::new(&dir);

        let mut project = Project::new("Clay Test");
        if let Some(take) = project.active_take_mut() {
            let num = take.next_frame_number();
            let mut frame = FrameEntry::new(
                1,
                frame_rel_path(&take.slug, num)?,
                thumb_rel_path(&take.slug, num)?,
            );
            frame.hold_frames = 2;
            frame.rotation_deg = RotationDeg::D90;
            frame.key_params = Some(KeyParams {
                enabled: false,
                target_rgb: [0, 255, 0],
                tolerance: 0.25,
                feather: 0.1,
            });
            frame.mask_path = Some("masks/take_001/000001.png".to_owned());
            take.frames.push(frame);
        }

        store.save(&project)?;
        let loaded = store.load()?;
        assert_eq!(loaded, project);

        let tmp_name = format!(".{PROJECT_FILENAME}.{}.tmp", std::process::id());
        assert!(!dir.join(tmp_name).exists());

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn rejects_non_portable_paths() {
        assert!(validate_relative_path("").is_err());
        assert!(validate_relative_path("../escape.jpg").is_err());
        assert!(validate_relative_path("/abs/frame.jpg").is_err());
        assert!(validate_relative_path("frames\\take_001\\000001.jpg").is_err());
        assert!(validate_relative_path("./frames/take_001/000001.jpg").is_err());
        assert!(validate_relative_path("frames/take_001/000001.jpg").is_ok());
    }

    #[test]
    fn inline_runner_executes_task() {
        let counter = Arc::new(AtomicUsize::new(0));
        let counter_clone = Arc::clone(&counter);
        let runner = InlineRunner;

        runner.spawn(Box::new(move || {
            counter_clone.fetch_add(1, Ordering::SeqCst);
        }));

        assert_eq!(counter.load(Ordering::SeqCst), 1);
    }

    #[test]
    #[cfg(feature = "jpeg")]
    fn saves_frame_and_thumbnail_jpegs_atomically() -> CoreResult<()> {
        let dir = unique_temp_dir("jpeg_assets")?;
        let w = 640u32;
        let h = 360u32;
        let stride_y = (w as usize) * 4;
        let packet = FramePacket {
            width: w,
            height: h,
            stride_y,
            stride_uv: 0,
            rotation_deg: RotationDeg::D0,
            format: PixelFormat::Rgba8,
            data: Arc::from(vec![128u8; stride_y * h as usize]),
        };

        let img_rel = frame_rel_path("take_001", 1)?;
        let thumb_rel = thumb_rel_path("take_001", 1)?;
        save_frame_assets(&dir, &packet, &img_rel, &thumb_rel)?;

        let frame_bytes = fs::read(dir.join(&img_rel)).map_err(|source| CoreError::Io {
            path: dir.join(&img_rel),
            source,
        })?;
        let thumb_bytes = fs::read(dir.join(&thumb_rel)).map_err(|source| CoreError::Io {
            path: dir.join(&thumb_rel),
            source,
        })?;
        // JPEG SOI marker check (0xFF 0xD8)
        assert!(frame_bytes.starts_with(&[0xFF, 0xD8]));
        assert!(thumb_bytes.starts_with(&[0xFF, 0xD8]));
        assert!(thumb_bytes.len() < frame_bytes.len() || w <= DEFAULT_THUMB_WIDTH);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
