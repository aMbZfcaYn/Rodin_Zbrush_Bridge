#![forbid(unsafe_code)]
#![doc = "Transactional storage, recovery, and retention for Rodin Bridge."]

mod payload;
mod store;

use std::fmt;
use std::io;

pub use payload::{IncomingFile, StorageLimits};
pub use store::{
    ImportOwner, ImportRecord, InboxRecord, PublishOutcome, RecoveryReport, RetentionPolicy,
    RetentionReport, Store, StoreStats, TaskRecord, SCHEMA_VERSION,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultPoint {
    Decode,
    FileSync,
    StagingDirectorySync,
    Rename,
    PublishDirectorySync,
    DatabaseCommit,
    AfterDatabaseCommit,
}

pub trait FaultInjector {
    fn check(&mut self, point: FaultPoint) -> Result<()>;
}

#[derive(Default)]
struct NoFaults;

impl FaultInjector for NoFaults {
    fn check(&mut self, _point: FaultPoint) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug)]
pub enum StorageError {
    Io(io::Error),
    Database(rusqlite::Error),
    SchemaTooNew { found: u32, supported: u32 },
    InvalidSid,
    InvalidTaskPayload,
    DuplicateSid,
    ActiveTaskExists,
    UnknownTask,
    InvalidTaskState,
    EmptyAsset,
    TooManyFiles,
    FileTooLarge,
    AssetTooLarge,
    InvalidDataUrl,
    InvalidMime,
    InvalidFormat,
    InvalidFilename,
    DuplicateFilename,
    ChecksumMismatch,
    MissingImportableModel,
    MissingAssetDirectory,
    CorruptDatabaseValue,
    Injected(FaultPoint),
}

impl fmt::Display for StorageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(_) => formatter.write_str("storage I/O failed"),
            Self::Database(_) => formatter.write_str("storage database operation failed"),
            Self::SchemaTooNew { found, supported } => write!(
                formatter,
                "database schema {found} is newer than supported schema {supported}"
            ),
            Self::InvalidSid => formatter.write_str("task SID is invalid"),
            Self::InvalidTaskPayload => formatter.write_str("task payload is invalid"),
            Self::DuplicateSid => formatter.write_str("task SID already exists"),
            Self::ActiveTaskExists => {
                formatter.write_str("an active generation task already exists")
            }
            Self::UnknownTask => formatter.write_str("task SID is unknown"),
            Self::InvalidTaskState => {
                formatter.write_str("task state does not allow this operation")
            }
            Self::EmptyAsset => formatter.write_str("asset contains no files"),
            Self::TooManyFiles => formatter.write_str("asset exceeds the file count limit"),
            Self::FileTooLarge => formatter.write_str("asset file exceeds the decoded size limit"),
            Self::AssetTooLarge => {
                formatter.write_str("asset exceeds the decoded total size limit")
            }
            Self::InvalidDataUrl => formatter.write_str("asset contains an invalid Data URL"),
            Self::InvalidMime => formatter.write_str("asset MIME type does not match its format"),
            Self::InvalidFormat => formatter.write_str("asset contains an unsupported format"),
            Self::InvalidFilename => formatter.write_str("asset contains an unsafe filename"),
            Self::DuplicateFilename => formatter.write_str("asset contains conflicting filenames"),
            Self::ChecksumMismatch => formatter.write_str("asset checksum validation failed"),
            Self::MissingImportableModel => {
                formatter.write_str("asset contains no ZBrush-importable model")
            }
            Self::MissingAssetDirectory => {
                formatter.write_str("database references a missing asset directory")
            }
            Self::CorruptDatabaseValue => formatter.write_str("database contains an invalid value"),
            Self::Injected(point) => write!(formatter, "fault injected at {point:?}"),
        }
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Database(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for StorageError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for StorageError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error)
    }
}

pub type Result<T> = std::result::Result<T, StorageError>;
