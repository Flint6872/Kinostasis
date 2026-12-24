pub mod json;
#[cfg(feature = "sqlite-store")]
pub mod sqlite;

use crate::error::CoreResult;
use crate::model::Project;

pub const PROJECT_FILENAME: &str = "project.json";

pub trait ProjectStore: Send + Sync {
    fn load(&self) -> CoreResult<Project>;
    fn save(&self, project: &Project) -> CoreResult<()>;
}

pub use json::JsonProjectStore;
#[cfg(feature = "sqlite-store")]
pub use sqlite::SqliteProjectStore;
