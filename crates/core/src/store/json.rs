use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use super::{PROJECT_FILENAME, ProjectStore};
use crate::error::{CoreError, CoreResult};
use crate::model::Project;

#[derive(Debug, Clone)]
pub struct JsonProjectStore {
    root_dir: PathBuf,
}

impl JsonProjectStore {
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: root_dir.into(),
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.root_dir.join(PROJECT_FILENAME)
    }
}

impl ProjectStore for JsonProjectStore {
    fn load(&self) -> CoreResult<Project> {
        let path = self.manifest_path();
        let bytes = fs::read(&path).map_err(|source| CoreError::Io {
            path: path.clone(),
            source,
        })?;
        let project: Project = serde_json::from_slice(&bytes).map_err(CoreError::Deserialize)?;
        project.validate()?;
        Ok(project)
    }

    fn save(&self, project: &Project) -> CoreResult<()> {
        project.validate()?;

        fs::create_dir_all(&self.root_dir).map_err(|source| CoreError::Io {
            path: self.root_dir.clone(),
            source,
        })?;

        let bytes = serde_json::to_vec_pretty(project).map_err(CoreError::Serialize)?;
        let tmp_name = format!(".{PROJECT_FILENAME}.{}.tmp", std::process::id());
        let tmp_path = self.root_dir.join(tmp_name);
        let target_path = self.manifest_path();

        let write_result = (|| -> CoreResult<()> {
            let mut file = File::create(&tmp_path).map_err(|source| CoreError::Io {
                path: tmp_path.clone(),
                source,
            })?;
            file.write_all(&bytes).map_err(|source| CoreError::Io {
                path: tmp_path.clone(),
                source,
            })?;
            file.sync_all().map_err(|source| CoreError::Io {
                path: tmp_path.clone(),
                source,
            })?;
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        fs::rename(&tmp_path, &target_path).map_err(|source| {
            let _ = fs::remove_file(&tmp_path);
            CoreError::Io {
                path: target_path,
                source,
            }
        })
    }
}
