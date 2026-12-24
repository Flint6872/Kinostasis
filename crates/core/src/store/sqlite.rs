use super::ProjectStore;
use crate::error::{CoreError, CoreResult};
use crate::model::Project;
use std::path::PathBuf;

pub struct SqliteProjectStore {
    _db_path: PathBuf,
}

impl SqliteProjectStore {
    pub fn new(db_path: impl Into<PathBuf>) -> Self {
        Self {
            _db_path: db_path.into(),
        }
    }
}

impl ProjectStore for SqliteProjectStore {
    fn load(&self) -> CoreResult<Project> {
        Err(CoreError::NotImplemented(
            "SqliteProjectStore::load is deferred until post-Android-boot",
        ))
    }

    fn save(&self, _project: &Project) -> CoreResult<()> {
        Err(CoreError::NotImplemented(
            "SqliteProjectStore::save is deferred until post-Android-boot",
        ))
    }
}
