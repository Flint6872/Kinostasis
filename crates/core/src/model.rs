use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::path::validate_relative_path;

pub const CURRENT_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_FPS: u16 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationDeg {
    #[default]
    D0 = 0,
    D90 = 90,
    D180 = 180,
    D270 = 270,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyParams {
    pub enabled: bool,
    pub target_rgb: [u8; 3],
    pub tolerance: f32,
    pub feather: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameEntry {
    pub id: u64,
    pub image_path: String,
    pub thumb_path: String,
    pub hold_frames: u32,
    pub rotation_deg: RotationDeg,
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_params: Option<KeyParams>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask_path: Option<String>,
}

impl FrameEntry {
    pub fn new(id: u64, image_path: String, thumb_path: String) -> Self {
        Self {
            id,
            image_path,
            thumb_path,
            hold_frames: 1,
            rotation_deg: RotationDeg::D0,
            deleted: false,
            key_params: None,
            mask_path: None,
        }
    }

    pub fn validate(&self) -> CoreResult<()> {
        validate_relative_path(&self.image_path)?;
        validate_relative_path(&self.thumb_path)?;
        if self.hold_frames < 1 {
            return Err(CoreError::InvalidHoldFrames(self.hold_frames));
        }
        if let Some(mask) = &self.mask_path {
            validate_relative_path(mask)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Take {
    pub id: u64,
    pub name: String,
    pub slug: String,
    pub frames: Vec<FrameEntry>,
}

impl Take {
    pub fn new(id: u64, name: String, slug: String) -> Self {
        Self {
            id,
            name,
            slug,
            frames: Vec::new(),
        }
    }

    pub fn active_frames(&self) -> impl Iterator<Item = &FrameEntry> {
        self.frames.iter().filter(|f| !f.deleted)
    }

    pub fn next_frame_number(&self) -> u32 {
        (self.frames.len() as u32).saturating_add(1)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub schema_version: u32,
    pub name: String,
    pub fps: u16,
    pub active_take_id: u64,
    pub takes: Vec<Take>,
}

impl Project {
    pub fn new(name: impl Into<String>) -> Self {
        let default_take = Take::new(1, "Take 1".to_owned(), "take_001".to_owned());
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            name: name.into(),
            fps: DEFAULT_FPS,
            active_take_id: default_take.id,
            takes: vec![default_take],
        }
    }

    pub fn validate(&self) -> CoreResult<()> {
        if self.schema_version > CURRENT_SCHEMA_VERSION {
            return Err(CoreError::UnsupportedSchemaVersion {
                found: self.schema_version,
                supported: CURRENT_SCHEMA_VERSION,
            });
        }
        if self.fps == 0 {
            return Err(CoreError::InvalidFps(self.fps));
        }
        for take in &self.takes {
            validate_relative_path(&take.slug)?;
            for frame in &take.frames {
                frame.validate()?;
            }
        }
        Ok(())
    }

    pub fn active_take(&self) -> Option<&Take> {
        self.takes.iter().find(|t| t.id == self.active_take_id)
    }

    pub fn active_take_mut(&mut self) -> Option<&mut Take> {
        self.takes.iter_mut().find(|t| t.id == self.active_take_id)
    }
}
