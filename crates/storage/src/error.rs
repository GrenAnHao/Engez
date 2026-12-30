use english_core::CoreError;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, StorageError>;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("core error: {0}")]
    Core(#[from] CoreError),

    #[error("invalid uuid in column {column}: {value}")]
    InvalidUuid { column: &'static str, value: String },

    #[error("{entity} not found: {id}")]
    NotFound { entity: &'static str, id: String },

    #[error("invalid external dictionary: {0}")]
    InvalidExternalDict(String),

    #[error("invalid seed asset: {0}")]
    SeedAsset(String),

    #[error("invalid backup file: {0}")]
    InvalidBackup(String),

    #[error("operation cancelled")]
    Cancelled,

    #[error("离线 ASR 安装包无效：{0}")]
    InvalidAsrBundle(String),

    #[error("本地数据库不可用：{0}")]
    InvalidDatabase(String),
}
