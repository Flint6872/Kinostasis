use std::path::{Component, Path};

use crate::error::{CoreError, CoreResult};

pub fn validate_relative_path(raw: &str) -> CoreResult<()> {
    if raw.is_empty() {
        return Err(CoreError::InvalidPath {
            path: raw.to_owned(),
            reason: "path must not be empty",
        });
    }
    if raw.contains('\\') {
        return Err(CoreError::InvalidPath {
            path: raw.to_owned(),
            reason: "use forward slashes '/' for cross-platform portability",
        });
    }

    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(CoreError::InvalidPath {
            path: raw.to_owned(),
            reason: "path must be relative",
        });
    }

    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            Component::ParentDir => {
                return Err(CoreError::InvalidPath {
                    path: raw.to_owned(),
                    reason: "path must not contain '..'",
                });
            }
            Component::CurDir => {
                return Err(CoreError::InvalidPath {
                    path: raw.to_owned(),
                    reason: "path must be normalized (no './')",
                });
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(CoreError::InvalidPath {
                    path: raw.to_owned(),
                    reason: "path must not contain a root or drive prefix",
                });
            }
        }
    }

    Ok(())
}

pub fn frame_rel_path(take_slug: &str, frame_number: u32) -> CoreResult<String> {
    let rel = format!("frames/{take_slug}/{frame_number:06}.jpg");
    validate_relative_path(&rel)?;
    Ok(rel)
}

pub fn thumb_rel_path(take_slug: &str, frame_number: u32) -> CoreResult<String> {
    let rel = format!("thumbs/{take_slug}/{frame_number:06}.jpg");
    validate_relative_path(&rel)?;
    Ok(rel)
}
