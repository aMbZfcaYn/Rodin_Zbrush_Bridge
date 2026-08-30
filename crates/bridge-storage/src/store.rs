use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bridge_domain::{
    choose_import_source, recover_processing_lease, Align, BrilliantMode, ConditionType,
    GenerationMode, GenerationType, ImportSource, InboxState, LeaseRecovery, MaterialType,
    ModelFormat, PolygonType, Resolution, TaskConfig, TaskState, VoxelMode,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use sha2::{Digest as _, Sha256};

use crate::payload::{
    create_unique_directory, monotonic_nonce, normalize_format, stage_asset, sync_directory,
    validate_filename, StagedAsset,
};
use crate::{
    FaultInjector, FaultPoint, IncomingFile, NoFaults, Result, StorageError, StorageLimits,
};

pub const SCHEMA_VERSION: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRecord {
    pub sid: String,
    pub state: TaskState,
    pub created_at: u64,
    pub updated_at: u64,
    pub lease_expires_at: Option<u64>,
    pub result_asset_id: Option<i64>,
    pub result_sha256: Option<String>,
    pub import_attempts: u32,
}

impl TaskRecord {
    #[must_use]
    pub fn state_name(&self) -> &'static str {
        task_state_text(self.state)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxRecord {
    pub asset_id: i64,
    pub state: InboxState,
    pub sequence: u64,
    pub relative_dir: String,
    pub payload_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportOwner {
    Inbox { asset_id: i64 },
    Generated { sid: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportRecord {
    pub owner: ImportOwner,
    pub model_filename: String,
    pub texture_filename: Option<String>,
}

#[derive(Clone, Debug)]
struct AssetFileRecord {
    filename: String,
    format: String,
}

#[derive(Clone, Debug)]
struct ImportCandidate {
    asset_id: i64,
    owner: ImportOwner,
    relative_dir: String,
    primary_model: String,
    files: Vec<AssetFileRecord>,
    already_importing: bool,
}

struct CreateTaskOptions<'a> {
    now: u64,
    replace_active: bool,
    faults: &'a mut dyn FaultInjector,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StoreStats {
    pub tasks: u64,
    pub active_tasks: u64,
    pub inbox_items: u64,
    pub ready_inbox_items: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishOutcome {
    Published {
        asset_id: i64,
        payload_sha256: String,
    },
    Idempotent {
        asset_id: i64,
        payload_sha256: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    pub staging_entries_removed: usize,
    pub orphan_assets_removed: usize,
    pub imports_reset: usize,
    pub leases_requeued: usize,
    pub tasks_expired: usize,
    pub inbox_promoted: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionPolicy {
    pub consumed_asset_age: u64,
    pub terminal_task_age: u64,
    pub audit_log_age: u64,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            consumed_asset_age: 7 * 24 * 60 * 60,
            terminal_task_age: 30 * 24 * 60 * 60,
            audit_log_age: 30 * 24 * 60 * 60,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetentionReport {
    pub inbox_assets_removed: usize,
    pub terminal_tasks_removed: usize,
    pub audit_entries_removed: usize,
    pub directories_removed: usize,
}

pub struct Store {
    root: PathBuf,
    assets_root: PathBuf,
    staging_root: PathBuf,
    connection: Connection,
    limits: StorageLimits,
    recovery_report: RecoveryReport,
}

impl Store {
    pub fn open(root: impl AsRef<Path>, now: u64) -> Result<Self> {
        Self::open_with_limits(root, StorageLimits::default(), now)
    }

    pub fn open_with_limits(
        root: impl AsRef<Path>,
        limits: StorageLimits,
        now: u64,
    ) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let assets_root = root.join("assets");
        let staging_root = root.join("staging");
        fs::create_dir_all(&assets_root)?;
        fs::create_dir_all(&staging_root)?;

        let connection = Connection::open(root.join("bridge.sqlite3"))?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", "FULL")?;
        migrate(&connection)?;

        let mut store = Self {
            root,
            assets_root,
            staging_root,
            connection,
            limits,
            recovery_report: RecoveryReport::default(),
        };
        store.recovery_report = store.recover(now, 2_000)?;
        Ok(store)
    }

    #[must_use]
    pub const fn recovery_report(&self) -> RecoveryReport {
        self.recovery_report
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn create_task(
        &mut self,
        sid: &str,
        condition_type: ConditionType,
        config: &TaskConfig,
        now: u64,
    ) -> Result<()> {
        self.create_task_with_payload(sid, condition_type, config, "{}", now)
    }

    pub fn create_task_with_payload(
        &mut self,
        sid: &str,
        condition_type: ConditionType,
        config: &TaskConfig,
        payload: &str,
        now: u64,
    ) -> Result<()> {
        let mut faults = NoFaults;
        self.create_task_with_payload_mode(
            sid,
            condition_type,
            config,
            payload,
            CreateTaskOptions {
                now,
                replace_active: false,
                faults: &mut faults,
            },
        )
    }

    pub fn create_task_replacing_active_with_payload(
        &mut self,
        sid: &str,
        condition_type: ConditionType,
        config: &TaskConfig,
        payload: &str,
        now: u64,
    ) -> Result<()> {
        let mut faults = NoFaults;
        self.create_task_with_payload_mode(
            sid,
            condition_type,
            config,
            payload,
            CreateTaskOptions {
                now,
                replace_active: true,
                faults: &mut faults,
            },
        )
    }

    fn create_task_with_payload_mode(
        &mut self,
        sid: &str,
        condition_type: ConditionType,
        config: &TaskConfig,
        payload: &str,
        options: CreateTaskOptions<'_>,
    ) -> Result<()> {
        validate_sid(sid)?;
        if payload.is_empty() || payload.len() > 256 * 1024 * 1024 {
            return Err(StorageError::InvalidTaskPayload);
        }
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if task_sid_seen(&transaction, sid)? {
            return Err(StorageError::DuplicateSid);
        }
        let active_sid: Option<String> = transaction
            .query_row(
                "SELECT sid FROM tasks
                 WHERE state IN ('pending', 'processing', 'result_ready', 'importing')
                 ORDER BY created_at, rowid LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(active_sid) = active_sid {
            let active_state = task_state(&transaction, &active_sid)?;
            if !options.replace_active
                || !matches!(active_state, TaskState::Pending | TaskState::Processing)
            {
                return Err(StorageError::ActiveTaskExists);
            }
            ensure_transition(active_state, TaskState::Skipped)?;
            let changed = transaction.execute(
                "UPDATE tasks SET state = 'skipped', updated_at = ?2,
                        lease_expires_at = NULL
                 WHERE sid = ?1 AND state IN ('pending', 'processing')",
                params![active_sid, to_i64(options.now)?],
            )?;
            if changed != 1 {
                return Err(StorageError::InvalidTaskState);
            }
            transaction.execute(
                "INSERT INTO audit_log (event, subject, created_at)
                 VALUES ('task_replaced', ?1, ?2)",
                params![active_sid, to_i64(options.now)?],
            )?;
        }
        transaction.execute(
            "INSERT INTO task_sid_tombstones (sid, recorded_at) VALUES (?1, ?2)",
            params![sid, to_i64(options.now)?],
        )?;
        transaction.execute(
            "INSERT INTO tasks (sid, state, condition_type, created_at, updated_at)
             VALUES (?1, 'pending', ?2, ?3, ?3)",
            params![
                sid,
                condition_type_text(condition_type),
                to_i64(options.now)?
            ],
        )?;
        insert_config(&transaction, sid, config)?;
        transaction.execute(
            "INSERT INTO task_payloads (sid, payload) VALUES (?1, ?2)",
            params![sid, payload],
        )?;
        options.faults.check(FaultPoint::DatabaseCommit)?;
        transaction.commit()?;
        Ok(())
    }

    pub fn task(&self, sid: &str) -> Result<Option<TaskRecord>> {
        self.connection
            .query_row(
                "SELECT sid, state, created_at, updated_at, lease_expires_at,
                        result_asset_id, result_sha256, import_attempts
                 FROM tasks WHERE sid = ?1",
                [sid],
                task_record_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn current_task(&self) -> Result<Option<TaskRecord>> {
        self.connection
            .query_row(
                "SELECT sid, state, created_at, updated_at, lease_expires_at,
                        result_asset_id, result_sha256, import_attempts
                 FROM tasks
                 WHERE state IN ('pending', 'processing', 'result_ready', 'importing')
                 ORDER BY created_at, rowid LIMIT 1",
                [],
                task_record_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn latest_task(&self) -> Result<Option<TaskRecord>> {
        self.connection
            .query_row(
                "SELECT sid, state, created_at, updated_at, lease_expires_at,
                        result_asset_id, result_sha256, import_attempts
                 FROM tasks ORDER BY updated_at DESC, rowid DESC LIMIT 1",
                [],
                task_record_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn has_importable_asset(&self) -> Result<bool> {
        Ok(self.import_candidate()?.is_some())
    }

    pub fn has_current_import(&self) -> Result<bool> {
        Ok(self.current_import_candidate()?.is_some())
    }

    pub fn task_config(&self, sid: &str) -> Result<Option<TaskConfig>> {
        self.connection
            .query_row(
                "SELECT generation_type, model, material, resolution, height, align,
                        voxel_condition_cfg, voxel_condition_weight,
                        pcd_condition_uncertainty, polygons, quality, text_to, bypass,
                        text, mode, brilliant_mode
                 FROM task_configs WHERE sid = ?1",
                [sid],
                config_from_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn task_payload(&self, sid: &str) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT payload FROM task_payloads WHERE sid = ?1",
                [sid],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn task_condition_type(&self, sid: &str) -> Result<Option<ConditionType>> {
        self.connection
            .query_row(
                "SELECT condition_type FROM tasks WHERE sid = ?1",
                [sid],
                |row| {
                    let value = row.get::<_, String>(0)?;
                    parse_condition_type(&value).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            0,
                            rusqlite::types::Type::Text,
                            Box::new(StorageError::CorruptDatabaseValue),
                        )
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn stats(&self) -> Result<StoreStats> {
        let tasks = self
            .connection
            .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get::<_, i64>(0))?;
        let active_tasks = self.connection.query_row(
            "SELECT COUNT(*) FROM tasks
             WHERE state IN ('pending', 'processing', 'result_ready', 'importing')",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        let inbox_items = self.connection.query_row(
            "SELECT COUNT(*) FROM assets WHERE owner_kind = 'inbox'",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        let ready_inbox_items = self.connection.query_row(
            "SELECT COUNT(*) FROM assets
             WHERE owner_kind = 'inbox' AND inbox_state IN ('active', 'importing')",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        Ok(StoreStats {
            tasks: from_i64(tasks)?,
            active_tasks: from_i64(active_tasks)?,
            inbox_items: from_i64(inbox_items)?,
            ready_inbox_items: from_i64(ready_inbox_items)?,
        })
    }

    pub fn checkpoint(&self) -> Result<()> {
        self.connection.execute_batch(
            "PRAGMA wal_checkpoint(TRUNCATE);
             PRAGMA optimize;",
        )?;
        Ok(())
    }

    pub fn lease_next(
        &mut self,
        now: u64,
        lease_seconds: u64,
        task_timeout: u64,
    ) -> Result<Option<TaskRecord>> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        recover_task_timing(&transaction, now, task_timeout)?;
        let sid: Option<String> = transaction
            .query_row(
                "SELECT sid FROM tasks WHERE state = 'pending'
                 ORDER BY created_at, rowid LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(sid) = sid else {
            transaction.commit()?;
            return Ok(None);
        };
        let lease_expires = now.saturating_add(lease_seconds);
        let changed = transaction.execute(
            "UPDATE tasks SET state = 'processing', updated_at = ?2,
                    lease_expires_at = ?3
             WHERE sid = ?1 AND state = 'pending'",
            params![sid, to_i64(now)?, to_i64(lease_expires)?],
        )?;
        if changed != 1 {
            return Err(StorageError::InvalidTaskState);
        }
        let record = transaction.query_row(
            "SELECT sid, state, created_at, updated_at, lease_expires_at,
                    result_asset_id, result_sha256, import_attempts
             FROM tasks WHERE sid = ?1",
            [&sid],
            task_record_from_row,
        )?;
        transaction.commit()?;
        Ok(Some(record))
    }

    pub fn fail_task(&mut self, sid: &str, now: u64) -> Result<()> {
        self.transition_task(sid, TaskState::Failed, now)
    }

    pub fn skip_task(&mut self, sid: &str, now: u64) -> Result<()> {
        self.transition_task(sid, TaskState::Skipped, now)
    }

    pub fn begin_generated_import(&mut self, sid: &str, now: u64) -> Result<()> {
        self.transition_task(sid, TaskState::Importing, now)
    }

    pub fn fail_generated_import(&mut self, sid: &str, now: u64) -> Result<()> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = task_state(&transaction, sid)?;
        ensure_transition(current, TaskState::ResultReady)?;
        transaction.execute(
            "UPDATE tasks SET state = 'result_ready', updated_at = ?2,
                    import_attempts = import_attempts + 1
             WHERE sid = ?1",
            params![sid, to_i64(now)?],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn acknowledge_generated_import(&mut self, sid: &str, now: u64) -> Result<()> {
        self.transition_task(sid, TaskState::Imported, now)
    }

    pub fn clear_task(&mut self, sid: &str, now: u64) -> Result<()> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if task_state(&transaction, sid)? == TaskState::Importing {
            return Err(StorageError::InvalidTaskState);
        }
        let relative_dir: Option<String> = transaction
            .query_row(
                "SELECT a.relative_dir FROM tasks t
                 LEFT JOIN assets a ON a.id = t.result_asset_id
                 WHERE t.sid = ?1",
                [sid],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        let asset_path = relative_dir
            .as_deref()
            .map(|relative| asset_directory_path(&self.root, relative))
            .transpose()?;
        if !task_exists(&transaction, sid)? {
            return Err(StorageError::UnknownTask);
        }
        transaction.execute(
            "INSERT INTO audit_log (event, subject, created_at) VALUES ('task_cleared', ?1, ?2)",
            params![sid, to_i64(now)?],
        )?;
        transaction.execute("DELETE FROM tasks WHERE sid = ?1", [sid])?;
        transaction.commit()?;
        if let Some(path) = asset_path {
            if path.exists() {
                remove_entry(&path)?;
            }
        }
        Ok(())
    }

    pub fn publish_task_result(
        &mut self,
        sid: &str,
        files: &[IncomingFile<'_>],
        now: u64,
    ) -> Result<PublishOutcome> {
        self.publish_task_result_with_faults(sid, files, now, &mut NoFaults)
    }

    /// Publishes a browser result while tolerating a stale SID from an imported task.
    ///
    /// An imported task can only acknowledge the exact result already stored for it;
    /// a different payload is isolated in the direct inbox and never changes the task.
    pub fn publish_task_result_or_enqueue_stale(
        &mut self,
        sid: &str,
        files: &[IncomingFile<'_>],
        location: [f64; 3],
        now: u64,
    ) -> Result<PublishOutcome> {
        self.publish_task_result_or_enqueue_stale_with_faults(
            sid,
            files,
            location,
            now,
            &mut NoFaults,
        )
    }

    pub fn enqueue_inbox(
        &mut self,
        files: &[IncomingFile<'_>],
        location: [f64; 3],
        now: u64,
    ) -> Result<PublishOutcome> {
        self.enqueue_inbox_with_faults(files, location, now, &mut NoFaults)
    }

    pub fn inbox(&self) -> Result<Vec<InboxRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT id, inbox_state, inbox_sequence, relative_dir, payload_sha256
             FROM assets WHERE owner_kind = 'inbox' ORDER BY inbox_sequence",
        )?;
        let records = statement
            .query_map([], |row| {
                Ok(InboxRecord {
                    asset_id: row.get(0)?,
                    state: parse_inbox_state(row.get::<_, String>(1)?.as_str()).map_err(|_| {
                        rusqlite::Error::FromSqlConversionFailure(
                            1,
                            rusqlite::types::Type::Text,
                            Box::new(StorageError::CorruptDatabaseValue),
                        )
                    })?,
                    sequence: from_i64(row.get(2)?)
                        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(2, i64::MAX))?,
                    relative_dir: row.get(3)?,
                    payload_sha256: row.get(4)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for record in &records {
            asset_directory_path(&self.root, &record.relative_dir)?;
        }
        Ok(records)
    }

    pub fn begin_inbox_import(&mut self, now: u64) -> Result<Option<InboxRecord>> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id: Option<i64> = transaction
            .query_row(
                "SELECT id FROM assets
                 WHERE owner_kind = 'inbox' AND inbox_state = 'active'
                 ORDER BY inbox_sequence LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            transaction.commit()?;
            return Ok(None);
        };
        transaction.execute(
            "UPDATE assets SET inbox_state = 'importing', updated_at = ?2 WHERE id = ?1",
            params![id, to_i64(now)?],
        )?;
        let record = inbox_record(&transaction, &self.root, id)?;
        transaction.commit()?;
        Ok(Some(record))
    }

    pub fn fail_inbox_import(&mut self, asset_id: i64, now: u64) -> Result<()> {
        self.transition_inbox(asset_id, InboxState::Active, now)?;
        Ok(())
    }

    pub fn acknowledge_inbox_import(
        &mut self,
        asset_id: i64,
        now: u64,
    ) -> Result<Option<InboxRecord>> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = inbox_state(&transaction, asset_id)?;
        ensure_inbox_transition(current, InboxState::Consumed)?;
        transaction.execute(
            "UPDATE assets SET inbox_state = 'consumed', updated_at = ?2 WHERE id = ?1",
            params![asset_id, to_i64(now)?],
        )?;
        let next_id: Option<i64> = transaction
            .query_row(
                "SELECT id FROM assets
                 WHERE owner_kind = 'inbox' AND inbox_state = 'queued'
                 ORDER BY inbox_sequence LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let next = if let Some(next_id) = next_id {
            transaction.execute(
                "UPDATE assets SET inbox_state = 'active', updated_at = ?2 WHERE id = ?1",
                params![next_id, to_i64(now)?],
            )?;
            Some(inbox_record(&transaction, &self.root, next_id)?)
        } else {
            None
        };
        transaction.commit()?;
        Ok(next)
    }

    pub fn begin_import(&mut self, now: u64) -> Result<Option<ImportRecord>> {
        let candidate = self.import_candidate()?;
        let Some(candidate) = candidate else {
            return Ok(None);
        };
        let existing = self.import_record(&candidate)?;
        let import_root = self.assets_root.join("import-current");
        let record = if candidate.already_importing
            && import_root.join(&existing.model_filename).is_file()
            && import_root.join("manifest.ini").is_file()
            && import_root.join("texture.txt").is_file()
            && existing
                .texture_filename
                .as_ref()
                .is_none_or(|filename| import_root.join(filename).is_file())
        {
            existing
        } else {
            self.publish_import_current(&candidate)?
        };
        if !candidate.already_importing {
            match &candidate.owner {
                ImportOwner::Inbox { asset_id } => {
                    self.transition_inbox(*asset_id, InboxState::Importing, now)?;
                }
                ImportOwner::Generated { sid } => {
                    self.transition_task(sid, TaskState::Importing, now)?;
                }
            }
        }
        Ok(Some(record))
    }

    pub fn fail_current_import(&mut self, now: u64) -> Result<ImportRecord> {
        let candidate = self
            .current_import_candidate()?
            .ok_or(StorageError::InvalidTaskState)?;
        match &candidate.owner {
            ImportOwner::Inbox { asset_id } => self.fail_inbox_import(*asset_id, now)?,
            ImportOwner::Generated { sid } => self.fail_generated_import(sid, now)?,
        }
        self.import_record(&candidate)
    }

    pub fn acknowledge_current_import(&mut self, now: u64) -> Result<ImportRecord> {
        let candidate = self
            .current_import_candidate()?
            .ok_or(StorageError::InvalidTaskState)?;
        let record = self.import_record(&candidate)?;
        match &candidate.owner {
            ImportOwner::Inbox { asset_id } => {
                self.acknowledge_inbox_import(*asset_id, now)?;
            }
            ImportOwner::Generated { sid } => self.acknowledge_generated_import(sid, now)?,
        }
        let import_current = self.assets_root.join("import-current");
        if import_current.exists() {
            let _ = remove_entry(&import_current);
            let _ = sync_directory(&self.assets_root);
        }
        Ok(record)
    }

    pub fn recover(&mut self, now: u64, task_timeout: u64) -> Result<RecoveryReport> {
        let mut report = RecoveryReport::default();
        for entry in fs::read_dir(&self.staging_root)? {
            remove_entry(&entry?.path())?;
            report.staging_entries_removed += 1;
        }

        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        report.imports_reset += transaction.execute(
            "UPDATE tasks SET state = 'result_ready', lease_expires_at = NULL
             WHERE state = 'importing'",
            [],
        )?;
        report.imports_reset += transaction.execute(
            "UPDATE assets SET inbox_state = 'active' WHERE inbox_state = 'importing'",
            [],
        )?;
        let timing = recover_task_timing(&transaction, now, task_timeout)?;
        report.leases_requeued = timing.0;
        report.tasks_expired = timing.1;
        let active_exists: bool = transaction.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM assets
                WHERE owner_kind = 'inbox' AND inbox_state IN ('active', 'importing')
            )",
            [],
            |row| row.get(0),
        )?;
        if !active_exists {
            let next: Option<i64> = transaction
                .query_row(
                    "SELECT id FROM assets
                     WHERE owner_kind = 'inbox' AND inbox_state = 'queued'
                     ORDER BY inbox_sequence LIMIT 1",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(next) = next {
                transaction.execute(
                    "UPDATE assets SET inbox_state = 'active', updated_at = ?2 WHERE id = ?1",
                    params![next, to_i64(now)?],
                )?;
                report.inbox_promoted = 1;
            }
        }
        transaction.commit()?;

        let referenced = self.referenced_directories()?;
        for relative in &referenced {
            if !asset_directory_path(&self.root, relative)?.is_dir() {
                return Err(StorageError::MissingAssetDirectory);
            }
        }
        self.verify_registered_files()?;
        for entry in fs::read_dir(&self.assets_root)? {
            let path = entry?.path();
            if path.file_name().and_then(|value| value.to_str()) == Some(".dir-sync") {
                continue;
            }
            let relative = relative_asset_path(&path)?;
            if !referenced.contains(&relative) {
                remove_entry(&path)?;
                report.orphan_assets_removed += 1;
            }
        }
        Ok(report)
    }

    pub fn run_retention(&mut self, now: u64, policy: RetentionPolicy) -> Result<RetentionReport> {
        let consumed_cutoff = now.saturating_sub(policy.consumed_asset_age);
        let terminal_cutoff = now.saturating_sub(policy.terminal_task_age);
        let audit_cutoff = now.saturating_sub(policy.audit_log_age);
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let directories = {
            let mut statement = transaction.prepare(
                "SELECT relative_dir FROM assets
                 WHERE owner_kind = 'inbox' AND inbox_state = 'consumed' AND updated_at <= ?1
                 UNION
                 SELECT a.relative_dir FROM assets a
                 JOIN tasks t ON t.result_asset_id = a.id
                 WHERE t.state IN ('imported', 'failed', 'skipped', 'expired')
                   AND t.updated_at <= ?2",
            )?;
            let values = statement
                .query_map(
                    params![to_i64(consumed_cutoff)?, to_i64(terminal_cutoff)?],
                    |row| row.get(0),
                )?
                .collect::<std::result::Result<Vec<String>, _>>()?;
            values
        };
        let directory_paths = directories
            .iter()
            .map(|relative| asset_directory_path(&self.root, relative))
            .collect::<Result<Vec<_>>>()?;
        let inbox_assets_removed = transaction.execute(
            "DELETE FROM assets
             WHERE owner_kind = 'inbox' AND inbox_state = 'consumed' AND updated_at <= ?1",
            [to_i64(consumed_cutoff)?],
        )?;
        let terminal_tasks_removed = transaction.execute(
            "DELETE FROM tasks
             WHERE state IN ('imported', 'failed', 'skipped', 'expired') AND updated_at <= ?1",
            [to_i64(terminal_cutoff)?],
        )?;
        let audit_entries_removed = transaction.execute(
            "DELETE FROM audit_log WHERE created_at <= ?1",
            [to_i64(audit_cutoff)?],
        )?;
        transaction.commit()?;

        let mut directories_removed = 0;
        for path in directory_paths {
            if path.exists() {
                remove_entry(&path)?;
                directories_removed += 1;
            }
        }
        Ok(RetentionReport {
            inbox_assets_removed,
            terminal_tasks_removed,
            audit_entries_removed,
            directories_removed,
        })
    }

    fn transition_task(&mut self, sid: &str, next: TaskState, now: u64) -> Result<()> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = task_state(&transaction, sid)?;
        ensure_transition(current, next)?;
        transaction.execute(
            "UPDATE tasks SET state = ?2, updated_at = ?3, lease_expires_at = NULL
             WHERE sid = ?1",
            params![sid, task_state_text(next), to_i64(now)?],
        )?;
        transaction.commit()?;
        Ok(())
    }

    fn transition_inbox(
        &mut self,
        asset_id: i64,
        next: InboxState,
        now: u64,
    ) -> Result<InboxRecord> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = inbox_state(&transaction, asset_id)?;
        ensure_inbox_transition(current, next)?;
        transaction.execute(
            "UPDATE assets SET inbox_state = ?2, updated_at = ?3 WHERE id = ?1",
            params![asset_id, inbox_state_text(next), to_i64(now)?],
        )?;
        let record = inbox_record(&transaction, &self.root, asset_id)?;
        transaction.commit()?;
        Ok(record)
    }

    fn import_candidate(&self) -> Result<Option<ImportCandidate>> {
        if let Some(current) = self.current_import_candidate()? {
            return Ok(Some(current));
        }
        let inbox_ready: bool = self.connection.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM assets
                WHERE owner_kind = 'inbox' AND inbox_state = 'active'
            )",
            [],
            |row| row.get(0),
        )?;
        let generated_ready: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE state = 'result_ready')",
            [],
            |row| row.get(0),
        )?;
        match choose_import_source(inbox_ready, generated_ready) {
            Some(ImportSource::DirectInbox) => self.inbox_import_candidate("active"),
            Some(ImportSource::GeneratedResult) => self.generated_import_candidate("result_ready"),
            None => Ok(None),
        }
    }

    fn current_import_candidate(&self) -> Result<Option<ImportCandidate>> {
        if let Some(candidate) = self.inbox_import_candidate("importing")? {
            return Ok(Some(candidate));
        }
        self.generated_import_candidate("importing")
    }

    fn inbox_import_candidate(&self, state: &str) -> Result<Option<ImportCandidate>> {
        let row = self
            .connection
            .query_row(
                "SELECT id, relative_dir, primary_model
                 FROM assets
                 WHERE owner_kind = 'inbox' AND inbox_state = ?1
                 ORDER BY inbox_sequence LIMIT 1",
                [state],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(asset_id, relative_dir, primary_model)| {
            self.make_import_candidate(
                asset_id,
                ImportOwner::Inbox { asset_id },
                relative_dir,
                primary_model,
                state == "importing",
            )
        })
        .transpose()
    }

    fn generated_import_candidate(&self, state: &str) -> Result<Option<ImportCandidate>> {
        let row = self
            .connection
            .query_row(
                "SELECT a.id, t.sid, a.relative_dir, a.primary_model
                 FROM tasks t JOIN assets a ON a.id = t.result_asset_id
                 WHERE t.state = ?1
                 ORDER BY t.created_at, t.rowid LIMIT 1",
                [state],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(asset_id, sid, relative_dir, primary_model)| {
            self.make_import_candidate(
                asset_id,
                ImportOwner::Generated { sid },
                relative_dir,
                primary_model,
                state == "importing",
            )
        })
        .transpose()
    }

    fn make_import_candidate(
        &self,
        asset_id: i64,
        owner: ImportOwner,
        relative_dir: String,
        primary_model: String,
        already_importing: bool,
    ) -> Result<ImportCandidate> {
        asset_directory_path(&self.root, &relative_dir)?;
        let mut statement = self.connection.prepare(
            "SELECT filename, format FROM asset_files WHERE asset_id = ?1 ORDER BY ordinal",
        )?;
        let files = statement
            .query_map([asset_id], |row| {
                Ok(AssetFileRecord {
                    filename: row.get(0)?,
                    format: row.get(1)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if !files.iter().any(|file| file.filename == primary_model) {
            return Err(StorageError::CorruptDatabaseValue);
        }
        Ok(ImportCandidate {
            asset_id,
            owner,
            relative_dir,
            primary_model,
            files,
            already_importing,
        })
    }

    fn publish_import_current(&self, candidate: &ImportCandidate) -> Result<ImportRecord> {
        let record = self.import_record(candidate)?;
        let source = asset_directory_path(&self.root, &candidate.relative_dir)?;
        let staging = create_unique_directory(&self.assets_root, ".import-current")?;
        let result = (|| {
            for file in &candidate.files {
                let from = source.join(&file.filename);
                let to = staging.join(&file.filename);
                copy_and_sync(&from, &to)?;
            }
            let primary_format = candidate
                .files
                .iter()
                .find(|file| file.filename == candidate.primary_model)
                .map(|file| file.format.as_str())
                .ok_or(StorageError::CorruptDatabaseValue)?;
            let stable_model = staging.join(&record.model_filename);
            if candidate.primary_model != record.model_filename {
                copy_and_sync(&source.join(&candidate.primary_model), &stable_model)?;
            }
            if let Some(mtl) = candidate.files.iter().find(|file| file.format == "mtl") {
                if mtl.filename != "RodinResult.mtl" {
                    copy_and_sync(
                        &source.join(&mtl.filename),
                        &staging.join("RodinResult.mtl"),
                    )?;
                }
            }
            if let Some(texture_filename) = record.texture_filename.as_deref() {
                let texture = select_color_texture(&candidate.files)
                    .ok_or(StorageError::CorruptDatabaseValue)?;
                if texture.filename != texture_filename {
                    copy_and_sync(
                        &source.join(&texture.filename),
                        &staging.join(texture_filename),
                    )?;
                }
            }
            write_and_sync(
                &staging.join("texture.txt"),
                record
                    .texture_filename
                    .as_deref()
                    .unwrap_or("none")
                    .as_bytes(),
            )?;
            let manifest = import_manifest(candidate, &record, primary_format);
            write_and_sync(&staging.join("manifest.ini"), manifest.as_bytes())?;
            sync_directory(&staging)?;
            replace_import_directory(&self.assets_root, &staging)?;
            Ok(())
        })();
        if result.is_err() && staging.exists() {
            let _ = fs::remove_dir_all(&staging);
        }
        result.map(|()| record)
    }

    fn import_record(&self, candidate: &ImportCandidate) -> Result<ImportRecord> {
        let model_format = candidate
            .files
            .iter()
            .find(|file| file.filename == candidate.primary_model)
            .map(|file| file.format.as_str())
            .ok_or(StorageError::CorruptDatabaseValue)?;
        let texture_filename = select_color_texture(&candidate.files).map(|file| {
            format!(
                "RodinTexture-{}.{}",
                candidate.asset_id,
                stable_extension(&file.format)
            )
        });
        Ok(ImportRecord {
            owner: candidate.owner.clone(),
            model_filename: format!("RodinResult.{model_format}"),
            texture_filename,
        })
    }

    fn publish_task_result_with_faults(
        &mut self,
        sid: &str,
        files: &[IncomingFile<'_>],
        now: u64,
        faults: &mut dyn FaultInjector,
    ) -> Result<PublishOutcome> {
        validate_sid(sid)?;
        let before = self.task(sid)?.ok_or(StorageError::UnknownTask)?;
        if !matches!(before.state, TaskState::Processing | TaskState::ResultReady) {
            return Err(StorageError::InvalidTaskState);
        }
        let staged = stage_asset(&self.staging_root, files, self.limits, faults)?;
        if before.state == TaskState::ResultReady {
            if before.result_sha256.as_deref() == Some(staged.payload_sha256.as_str()) {
                return Ok(PublishOutcome::Idempotent {
                    asset_id: before
                        .result_asset_id
                        .ok_or(StorageError::CorruptDatabaseValue)?,
                    payload_sha256: staged.payload_sha256.clone(),
                });
            }
            return Err(StorageError::InvalidTaskState);
        }
        self.publish_staged_task(sid, staged, now, faults)
    }

    fn publish_task_result_or_enqueue_stale_with_faults(
        &mut self,
        sid: &str,
        files: &[IncomingFile<'_>],
        location: [f64; 3],
        now: u64,
        faults: &mut dyn FaultInjector,
    ) -> Result<PublishOutcome> {
        validate_sid(sid)?;
        if location.iter().any(|value| !value.is_finite()) {
            return Err(StorageError::CorruptDatabaseValue);
        }
        let before = self.task(sid)?.ok_or(StorageError::UnknownTask)?;
        match before.state {
            TaskState::Processing | TaskState::ResultReady => {
                self.publish_task_result_with_faults(sid, files, now, faults)
            }
            TaskState::Imported => {
                let staged = stage_asset(&self.staging_root, files, self.limits, faults)?;
                if before.result_sha256.as_deref() == Some(staged.payload_sha256.as_str()) {
                    return Ok(PublishOutcome::Idempotent {
                        asset_id: before
                            .result_asset_id
                            .ok_or(StorageError::CorruptDatabaseValue)?,
                        payload_sha256: staged.payload_sha256.clone(),
                    });
                }
                self.publish_staged_inbox(staged, location, now, Some(sid), faults)
            }
            _ => Err(StorageError::InvalidTaskState),
        }
    }

    fn enqueue_inbox_with_faults(
        &mut self,
        files: &[IncomingFile<'_>],
        location: [f64; 3],
        now: u64,
        faults: &mut dyn FaultInjector,
    ) -> Result<PublishOutcome> {
        if location.iter().any(|value| !value.is_finite()) {
            return Err(StorageError::CorruptDatabaseValue);
        }
        let staged = stage_asset(&self.staging_root, files, self.limits, faults)?;
        self.publish_staged_inbox(staged, location, now, None, faults)
    }

    fn publish_staged_task(
        &mut self,
        sid: &str,
        staged: StagedAsset,
        now: u64,
        faults: &mut dyn FaultInjector,
    ) -> Result<PublishOutcome> {
        let (mut staged, relative) = self.rename_staged(staged, faults)?;
        let result = (|| {
            let transaction = self
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current = task_state(&transaction, sid)?;
            ensure_transition(current, TaskState::ResultReady)?;
            let asset_id = insert_asset(
                &transaction,
                &staged,
                "task",
                Some(sid),
                None,
                None,
                &relative,
                [0.0, 0.0, 0.0],
                now,
            )?;
            transaction.execute(
                "UPDATE tasks SET state = 'result_ready', updated_at = ?2,
                        lease_expires_at = NULL, result_asset_id = ?3, result_sha256 = ?4
                 WHERE sid = ?1 AND state = 'processing'",
                params![sid, to_i64(now)?, asset_id, staged.payload_sha256],
            )?;
            faults.check(FaultPoint::DatabaseCommit)?;
            transaction.commit()?;
            Ok(asset_id)
        })();
        match result {
            Ok(asset_id) => {
                staged.mark_published();
                faults.check(FaultPoint::AfterDatabaseCommit)?;
                Ok(PublishOutcome::Published {
                    asset_id,
                    payload_sha256: staged.payload_sha256.clone(),
                })
            }
            Err(error) => Err(error),
        }
    }

    fn publish_staged_inbox(
        &mut self,
        staged: StagedAsset,
        location: [f64; 3],
        now: u64,
        stale_sid: Option<&str>,
        faults: &mut dyn FaultInjector,
    ) -> Result<PublishOutcome> {
        let (mut staged, relative) = self.rename_staged(staged, faults)?;
        let result = (|| {
            let transaction = self
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let has_active: bool = transaction.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM assets
                    WHERE owner_kind = 'inbox' AND inbox_state IN ('active', 'importing')
                )",
                [],
                |row| row.get(0),
            )?;
            let sequence: i64 = transaction.query_row(
                "SELECT COALESCE(MAX(inbox_sequence), 0) + 1
                 FROM assets WHERE owner_kind = 'inbox'",
                [],
                |row| row.get(0),
            )?;
            let state = if has_active { "queued" } else { "active" };
            let asset_id = insert_asset(
                &transaction,
                &staged,
                "inbox",
                None,
                Some(state),
                Some(sequence),
                &relative,
                location,
                now,
            )?;
            if let Some(sid) = stale_sid {
                transaction.execute(
                    "INSERT INTO audit_log (event, subject, created_at)
                     VALUES ('stale_sid_routed_to_inbox', ?1, ?2)",
                    params![sid, to_i64(now)?],
                )?;
            }
            faults.check(FaultPoint::DatabaseCommit)?;
            transaction.commit()?;
            Ok(asset_id)
        })();
        match result {
            Ok(asset_id) => {
                staged.mark_published();
                faults.check(FaultPoint::AfterDatabaseCommit)?;
                Ok(PublishOutcome::Published {
                    asset_id,
                    payload_sha256: staged.payload_sha256.clone(),
                })
            }
            Err(error) => Err(error),
        }
    }

    fn rename_staged(
        &self,
        staged: StagedAsset,
        faults: &mut dyn FaultInjector,
    ) -> Result<(StagedAsset, String)> {
        let name = format!("asset-{}-{}", std::process::id(), monotonic_nonce());
        let final_path = self.assets_root.join(&name);
        if final_path.exists() {
            let unused = create_unique_directory(&self.assets_root, "asset")?;
            fs::remove_dir(&unused)?;
            return self.rename_staged_to(staged, unused, faults);
        }
        self.rename_staged_to(staged, final_path, faults)
    }

    fn rename_staged_to(
        &self,
        mut staged: StagedAsset,
        final_path: PathBuf,
        faults: &mut dyn FaultInjector,
    ) -> Result<(StagedAsset, String)> {
        faults.check(FaultPoint::Rename)?;
        fs::rename(staged.path(), &final_path)?;
        staged.mark_renamed(final_path.clone());
        faults.check(FaultPoint::PublishDirectorySync)?;
        sync_directory(&self.assets_root)?;
        let name = final_path
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or(StorageError::CorruptDatabaseValue)?;
        Ok((staged, format!("assets/{name}")))
    }

    fn referenced_directories(&self) -> Result<HashSet<String>> {
        let mut statement = self.connection.prepare("SELECT relative_dir FROM assets")?;
        let values = statement
            .query_map([], |row| row.get(0))?
            .collect::<std::result::Result<HashSet<String>, _>>()?;
        for relative in &values {
            asset_directory_path(&self.root, relative)?;
        }
        Ok(values)
    }

    fn verify_registered_files(&self) -> Result<()> {
        let invalid_primary_model: bool = self.connection.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM assets a
                WHERE NOT EXISTS(
                    SELECT 1 FROM asset_files f
                    WHERE f.asset_id = a.id
                      AND f.filename = a.primary_model
                      AND f.is_model = 1
                )
             )",
            [],
            |row| row.get(0),
        )?;
        if invalid_primary_model {
            return Err(StorageError::CorruptDatabaseValue);
        }
        let mut statement = self.connection.prepare(
            "SELECT a.relative_dir, f.filename, f.format, f.decoded_size, f.sha256
             FROM assets a JOIN asset_files f ON f.asset_id = a.id
             ORDER BY a.id, f.ordinal",
        )?;
        let files = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for (relative_dir, filename, format, expected_size, expected_sha256) in files {
            validate_registered_filename(&filename, &format)?;
            let path = asset_directory_path(&self.root, &relative_dir)?.join(filename);
            let mut input = fs::File::open(path).map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    StorageError::MissingAssetDirectory
                } else {
                    error.into()
                }
            })?;
            let mut digest = Sha256::new();
            let mut actual_size = 0_u64;
            let mut buffer = [0_u8; 64 * 1024];
            loop {
                let count = input.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                actual_size = actual_size
                    .checked_add(count as u64)
                    .ok_or(StorageError::CorruptDatabaseValue)?;
                digest.update(&buffer[..count]);
            }
            if actual_size != from_i64(expected_size)?
                || !digest_hex(&digest.finalize()).eq_ignore_ascii_case(&expected_sha256)
            {
                return Err(StorageError::CorruptDatabaseValue);
            }
        }
        Ok(())
    }
}

fn copy_and_sync(source: &Path, destination: &Path) -> Result<()> {
    fs::copy(source, destination)?;
    fs::OpenOptions::new()
        .write(true)
        .open(destination)?
        .sync_all()?;
    Ok(())
}

fn write_and_sync(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;

    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn replace_import_directory(assets_root: &Path, staging: &Path) -> Result<()> {
    let current = assets_root.join("import-current");
    let backup = assets_root.join(format!(
        ".import-backup-{}-{}",
        std::process::id(),
        monotonic_nonce()
    ));
    let had_current = current.exists();
    if had_current {
        fs::rename(&current, &backup)?;
    }
    if let Err(error) = fs::rename(staging, &current) {
        if had_current {
            let _ = fs::rename(&backup, &current);
        }
        return Err(error.into());
    }
    sync_directory(assets_root)?;
    if had_current {
        remove_entry(&backup)?;
    }
    Ok(())
}

fn select_color_texture(files: &[AssetFileRecord]) -> Option<&AssetFileRecord> {
    let images = files.iter().filter(|file| {
        matches!(
            file.format.as_str(),
            "png" | "jpg" | "jpeg" | "tif" | "tiff" | "bmp"
        ) && color_texture_rank(&file.filename) < 2
    });
    images.min_by_key(|file| color_texture_rank(&file.filename))
}

fn color_texture_rank(filename: &str) -> u8 {
    let name = filename.to_ascii_lowercase();
    if [
        "normal",
        "rough",
        "metal",
        "opacity",
        "alpha",
        "height",
        "displace",
        "emissive",
        "ambientocclusion",
        "ambient_occlusion",
    ]
    .iter()
    .any(|marker| name.contains(marker))
    {
        2
    } else if [
        "basecolor",
        "base_color",
        "albedo",
        "diffuse",
        "color",
        "texture",
    ]
    .iter()
    .any(|marker| name.contains(marker))
    {
        0
    } else {
        1
    }
}

fn stable_extension(format: &str) -> &str {
    match format {
        "jpeg" => "jpg",
        "tiff" => "tif",
        other => other,
    }
}

fn import_manifest(
    candidate: &ImportCandidate,
    record: &ImportRecord,
    model_format: &str,
) -> String {
    let (source, owner_id) = match &candidate.owner {
        ImportOwner::Inbox { asset_id } => ("inbox", asset_id.to_string()),
        ImportOwner::Generated { sid } => ("generated", sid.clone()),
    };
    format!(
        "version=1\nsource={source}\nowner={owner_id}\nasset_id={}\nmodel={}\nmodel_format={model_format}\ntexture={}\n",
        candidate.asset_id,
        record.model_filename,
        record.texture_filename.as_deref().unwrap_or("")
    )
}

fn migrate(connection: &Connection) -> Result<()> {
    let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(StorageError::SchemaTooNew {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if version == SCHEMA_VERSION {
        return Ok(());
    }
    let transaction = connection.unchecked_transaction()?;
    if version < 1 {
        transaction.execute_batch(
            "CREATE TABLE tasks (
            sid TEXT PRIMARY KEY NOT NULL,
            state TEXT NOT NULL CHECK (state IN (
                'pending', 'processing', 'result_ready', 'importing',
                'imported', 'failed', 'skipped', 'expired'
            )),
            condition_type TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            lease_expires_at INTEGER,
            result_asset_id INTEGER REFERENCES assets(id) ON DELETE SET NULL,
            result_sha256 TEXT,
            import_attempts INTEGER NOT NULL DEFAULT 0
        );
        CREATE UNIQUE INDEX one_current_generation_task
            ON tasks((1))
            WHERE state IN ('pending', 'processing', 'result_ready', 'importing');

        CREATE TABLE task_configs (
            sid TEXT PRIMARY KEY NOT NULL REFERENCES tasks(sid) ON DELETE CASCADE,
            generation_type TEXT NOT NULL,
            model TEXT NOT NULL,
            material TEXT NOT NULL,
            resolution TEXT NOT NULL,
            height REAL NOT NULL,
            align TEXT NOT NULL,
            voxel_condition_cfg TEXT NOT NULL,
            voxel_condition_weight REAL NOT NULL,
            pcd_condition_uncertainty REAL NOT NULL,
            polygons TEXT NOT NULL,
            quality INTEGER NOT NULL,
            text_to INTEGER NOT NULL,
            bypass INTEGER NOT NULL,
            text TEXT NOT NULL,
            mode TEXT NOT NULL,
            brilliant_mode TEXT
        );

        CREATE TABLE assets (
            id INTEGER PRIMARY KEY,
            owner_kind TEXT NOT NULL CHECK (owner_kind IN ('task', 'inbox')),
            task_sid TEXT REFERENCES tasks(sid) ON DELETE CASCADE,
            inbox_state TEXT CHECK (inbox_state IN ('queued', 'active', 'importing', 'consumed')),
            inbox_sequence INTEGER UNIQUE,
            relative_dir TEXT NOT NULL UNIQUE,
            payload_sha256 TEXT NOT NULL,
            primary_model TEXT NOT NULL,
            location_x REAL NOT NULL,
            location_y REAL NOT NULL,
            location_z REAL NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            CHECK (
                (owner_kind = 'task' AND task_sid IS NOT NULL AND inbox_state IS NULL AND inbox_sequence IS NULL)
                OR
                (owner_kind = 'inbox' AND task_sid IS NULL AND inbox_state IS NOT NULL AND inbox_sequence IS NOT NULL)
            )
        );
        CREATE UNIQUE INDEX one_active_inbox_asset
            ON assets((1))
            WHERE owner_kind = 'inbox' AND inbox_state IN ('active', 'importing');

        CREATE TABLE asset_files (
            id INTEGER PRIMARY KEY,
            asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
            ordinal INTEGER NOT NULL,
            filename TEXT NOT NULL,
            format TEXT NOT NULL,
            mime TEXT NOT NULL,
            decoded_size INTEGER NOT NULL,
            sha256 TEXT NOT NULL,
            is_model INTEGER NOT NULL,
            UNIQUE(asset_id, ordinal),
            UNIQUE(asset_id, filename)
        );

        CREATE TABLE audit_log (
            sequence INTEGER PRIMARY KEY,
            event TEXT NOT NULL,
            subject TEXT NOT NULL,
            created_at INTEGER NOT NULL
        );",
        )?;
    }
    if version < 2 {
        transaction.execute_batch(
            "CREATE TABLE task_sid_tombstones (
                sid TEXT PRIMARY KEY NOT NULL,
                recorded_at INTEGER NOT NULL
            );
            INSERT INTO task_sid_tombstones (sid, recorded_at)
                SELECT sid, created_at FROM tasks;
            INSERT OR IGNORE INTO task_sid_tombstones (sid, recorded_at)
                SELECT subject, created_at FROM audit_log WHERE event = 'task_cleared';",
        )?;
    }
    if version < 3 {
        transaction.execute_batch(
            "CREATE TABLE IF NOT EXISTS task_payloads (
                sid TEXT PRIMARY KEY NOT NULL REFERENCES tasks(sid) ON DELETE CASCADE,
                payload TEXT NOT NULL CHECK (length(payload) > 0)
            );
            INSERT OR IGNORE INTO task_payloads (sid, payload)
                SELECT sid, '{}' FROM tasks;",
        )?;
    }
    transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    transaction.commit()?;
    Ok(())
}

fn insert_config(transaction: &Transaction<'_>, sid: &str, config: &TaskConfig) -> Result<()> {
    transaction.execute(
        "INSERT INTO task_configs (
            sid, generation_type, model, material, resolution, height, align,
            voxel_condition_cfg, voxel_condition_weight, pcd_condition_uncertainty,
            polygons, quality, text_to, bypass, text, mode, brilliant_mode
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17
         )",
        params![
            sid,
            generation_type_text(config.generation_type),
            model_text(config.model),
            material_text(config.material),
            resolution_text(config.resolution),
            config.height,
            align_text(config.align),
            voxel_mode_text(config.voxel_condition_cfg),
            config.voxel_condition_weight,
            config.pcd_condition_uncertainty,
            polygon_text(config.polygons),
            i64::from(config.quality),
            config.text_to,
            config.bypass,
            config.text,
            generation_mode_text(config.mode),
            config.brilliant_mode.map(brilliant_mode_text),
        ],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn insert_asset(
    transaction: &Transaction<'_>,
    staged: &StagedAsset,
    owner_kind: &str,
    task_sid: Option<&str>,
    inbox_state: Option<&str>,
    inbox_sequence: Option<i64>,
    relative_dir: &str,
    location: [f64; 3],
    now: u64,
) -> Result<i64> {
    transaction.execute(
        "INSERT INTO assets (
            owner_kind, task_sid, inbox_state, inbox_sequence, relative_dir,
            payload_sha256, primary_model, location_x, location_y, location_z,
            created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
        params![
            owner_kind,
            task_sid,
            inbox_state,
            inbox_sequence,
            relative_dir,
            staged.payload_sha256,
            staged.primary_model,
            location[0],
            location[1],
            location[2],
            to_i64(now)?,
        ],
    )?;
    let asset_id = transaction.last_insert_rowid();
    for (ordinal, file) in staged.files.iter().enumerate() {
        transaction.execute(
            "INSERT INTO asset_files (
                asset_id, ordinal, filename, format, mime, decoded_size, sha256, is_model
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                asset_id,
                i64::try_from(ordinal).map_err(|_| StorageError::TooManyFiles)?,
                file.name,
                file.format,
                file.mime,
                to_i64(file.decoded_size)?,
                file.sha256,
                file.is_model,
            ],
        )?;
    }
    Ok(asset_id)
}

fn recover_task_timing(
    transaction: &Transaction<'_>,
    now: u64,
    task_timeout: u64,
) -> Result<(usize, usize)> {
    let processing = {
        let mut statement = transaction.prepare(
            "SELECT sid, created_at, lease_expires_at FROM tasks WHERE state = 'processing'",
        )?;
        let values = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        values
    };
    let mut requeued = 0;
    let mut expired = 0;
    for (sid, created, lease) in processing {
        match recover_processing_lease(from_i64(created)?, from_i64(lease)?, now, task_timeout) {
            LeaseRecovery::KeepProcessing => {}
            LeaseRecovery::Requeue => {
                transaction.execute(
                    "UPDATE tasks SET state = 'pending', updated_at = ?2,
                            lease_expires_at = NULL WHERE sid = ?1",
                    params![sid, to_i64(now)?],
                )?;
                requeued += 1;
            }
            LeaseRecovery::Expire => {
                transaction.execute(
                    "UPDATE tasks SET state = 'expired', updated_at = ?2,
                            lease_expires_at = NULL WHERE sid = ?1",
                    params![sid, to_i64(now)?],
                )?;
                expired += 1;
            }
        }
    }
    expired += transaction.execute(
        "UPDATE tasks SET state = 'expired', updated_at = ?1
         WHERE state = 'pending' AND ?1 - created_at >= ?2 AND ?2 > 0",
        params![to_i64(now)?, to_i64(task_timeout)?],
    )?;
    Ok((requeued, expired))
}

fn task_exists(transaction: &Transaction<'_>, sid: &str) -> Result<bool> {
    transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE sid = ?1)",
            [sid],
            |row| row.get(0),
        )
        .map_err(Into::into)
}

fn task_sid_seen(transaction: &Transaction<'_>, sid: &str) -> Result<bool> {
    transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM task_sid_tombstones WHERE sid = ?1)",
            [sid],
            |row| row.get(0),
        )
        .map_err(Into::into)
}

fn task_state(transaction: &Transaction<'_>, sid: &str) -> Result<TaskState> {
    let value: Option<String> = transaction
        .query_row("SELECT state FROM tasks WHERE sid = ?1", [sid], |row| {
            row.get(0)
        })
        .optional()?;
    value
        .ok_or(StorageError::UnknownTask)
        .and_then(|value| parse_task_state(&value))
}

fn inbox_state(transaction: &Transaction<'_>, asset_id: i64) -> Result<InboxState> {
    let value: Option<String> = transaction
        .query_row(
            "SELECT inbox_state FROM assets WHERE id = ?1 AND owner_kind = 'inbox'",
            [asset_id],
            |row| row.get(0),
        )
        .optional()?;
    value
        .ok_or(StorageError::MissingAssetDirectory)
        .and_then(|value| parse_inbox_state(&value))
}

fn inbox_record(transaction: &Transaction<'_>, root: &Path, id: i64) -> Result<InboxRecord> {
    transaction
        .query_row(
            "SELECT id, inbox_state, inbox_sequence, relative_dir, payload_sha256
             FROM assets WHERE id = ?1 AND owner_kind = 'inbox'",
            [id],
            |row| {
                let state: String = row.get(1)?;
                Ok((
                    row.get(0)?,
                    state,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?
        .ok_or(StorageError::MissingAssetDirectory)
        .and_then(
            |(asset_id, state, sequence, relative_dir, payload_sha256)| {
                asset_directory_path(root, &relative_dir)?;
                Ok(InboxRecord {
                    asset_id,
                    state: parse_inbox_state(&state)?,
                    sequence: from_i64(sequence)?,
                    relative_dir,
                    payload_sha256,
                })
            },
        )
}

fn task_record_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRecord> {
    let state: String = row.get(1)?;
    Ok(TaskRecord {
        sid: row.get(0)?,
        state: parse_task_state(&state).map_err(|_| {
            rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Text,
                Box::new(StorageError::CorruptDatabaseValue),
            )
        })?,
        created_at: from_i64(row.get(2)?)
            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(2, i64::MAX))?,
        updated_at: from_i64(row.get(3)?)
            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(3, i64::MAX))?,
        lease_expires_at: row
            .get::<_, Option<i64>>(4)?
            .map(from_i64)
            .transpose()
            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(4, i64::MAX))?,
        result_asset_id: row.get(5)?,
        result_sha256: row.get(6)?,
        import_attempts: u32::try_from(row.get::<_, i64>(7)?)
            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(7, i64::MAX))?,
    })
}

fn config_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskConfig> {
    let invalid = |index| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(StorageError::CorruptDatabaseValue),
        )
    };
    Ok(TaskConfig {
        generation_type: parse_generation_type(&row.get::<_, String>(0)?)
            .ok_or_else(|| invalid(0))?,
        model: parse_model(&row.get::<_, String>(1)?).ok_or_else(|| invalid(1))?,
        material: parse_material(&row.get::<_, String>(2)?).ok_or_else(|| invalid(2))?,
        resolution: parse_resolution(&row.get::<_, String>(3)?).ok_or_else(|| invalid(3))?,
        height: row.get(4)?,
        align: parse_align(&row.get::<_, String>(5)?).ok_or_else(|| invalid(5))?,
        voxel_condition_cfg: parse_voxel_mode(&row.get::<_, String>(6)?)
            .ok_or_else(|| invalid(6))?,
        voxel_condition_weight: row.get(7)?,
        pcd_condition_uncertainty: row.get(8)?,
        polygons: parse_polygon(&row.get::<_, String>(9)?).ok_or_else(|| invalid(9))?,
        quality: u32::try_from(row.get::<_, i64>(10)?)
            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(10, i64::MAX))?,
        text_to: row.get(11)?,
        bypass: row.get(12)?,
        text: row.get(13)?,
        mode: parse_generation_mode(&row.get::<_, String>(14)?).ok_or_else(|| invalid(14))?,
        brilliant_mode: row
            .get::<_, Option<String>>(15)?
            .map(|value| parse_brilliant_mode(&value).ok_or_else(|| invalid(15)))
            .transpose()?,
    })
}

fn ensure_transition(current: TaskState, next: TaskState) -> Result<()> {
    if current.can_transition_to(next) {
        Ok(())
    } else {
        Err(StorageError::InvalidTaskState)
    }
}

fn ensure_inbox_transition(current: InboxState, next: InboxState) -> Result<()> {
    if current.can_transition_to(next) {
        Ok(())
    } else {
        Err(StorageError::InvalidTaskState)
    }
}

fn validate_sid(sid: &str) -> Result<()> {
    if sid.is_empty()
        || sid.len() > 256
        || sid
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        Err(StorageError::InvalidSid)
    } else {
        Ok(())
    }
}

fn relative_asset_path(path: &Path) -> Result<String> {
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or(StorageError::CorruptDatabaseValue)?;
    Ok(format!("assets/{name}"))
}

fn asset_directory_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let name = relative
        .strip_prefix("assets/")
        .ok_or(StorageError::CorruptDatabaseValue)?;
    if name.is_empty()
        || !name.starts_with("asset-")
        || name.contains(['/', '\\'])
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(StorageError::CorruptDatabaseValue);
    }
    Ok(root.join("assets").join(name))
}

fn validate_registered_filename(filename: &str, format: &str) -> Result<()> {
    let normalized = normalize_format(format).map_err(|_| StorageError::CorruptDatabaseValue)?;
    let validated = validate_filename(Some(filename), &normalized, 0)
        .map_err(|_| StorageError::CorruptDatabaseValue)?;
    if normalized != format || validated != filename {
        return Err(StorageError::CorruptDatabaseValue);
    }
    Ok(())
}

fn remove_entry(path: &Path) -> Result<()> {
    if path.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn to_i64(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| StorageError::CorruptDatabaseValue)
}

fn from_i64(value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|_| StorageError::CorruptDatabaseValue)
}

fn digest_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut result, "{byte:02x}").expect("writing to a String cannot fail");
    }
    result
}

fn task_state_text(value: TaskState) -> &'static str {
    match value {
        TaskState::Pending => "pending",
        TaskState::Processing => "processing",
        TaskState::ResultReady => "result_ready",
        TaskState::Importing => "importing",
        TaskState::Imported => "imported",
        TaskState::Failed => "failed",
        TaskState::Skipped => "skipped",
        TaskState::Expired => "expired",
    }
}

fn parse_task_state(value: &str) -> Result<TaskState> {
    match value {
        "pending" => Ok(TaskState::Pending),
        "processing" => Ok(TaskState::Processing),
        "result_ready" => Ok(TaskState::ResultReady),
        "importing" => Ok(TaskState::Importing),
        "imported" => Ok(TaskState::Imported),
        "failed" => Ok(TaskState::Failed),
        "skipped" => Ok(TaskState::Skipped),
        "expired" => Ok(TaskState::Expired),
        _ => Err(StorageError::CorruptDatabaseValue),
    }
}

fn inbox_state_text(value: InboxState) -> &'static str {
    match value {
        InboxState::Queued => "queued",
        InboxState::Active => "active",
        InboxState::Importing => "importing",
        InboxState::Consumed => "consumed",
    }
}

fn parse_inbox_state(value: &str) -> Result<InboxState> {
    match value {
        "queued" => Ok(InboxState::Queued),
        "active" => Ok(InboxState::Active),
        "importing" => Ok(InboxState::Importing),
        "consumed" => Ok(InboxState::Consumed),
        _ => Err(StorageError::CorruptDatabaseValue),
    }
}

fn condition_type_text(value: ConditionType) -> &'static str {
    match value {
        ConditionType::Image => "image",
        ConditionType::Bbox => "bbox",
        ConditionType::Voxel => "voxel",
        ConditionType::PointCloud => "pointCloud",
    }
}

fn parse_condition_type(value: &str) -> Option<ConditionType> {
    match value {
        "image" => Some(ConditionType::Image),
        "bbox" => Some(ConditionType::Bbox),
        "voxel" => Some(ConditionType::Voxel),
        "pointCloud" => Some(ConditionType::PointCloud),
        _ => None,
    }
}

fn generation_type_text(value: GenerationType) -> &'static str {
    match value {
        GenerationType::OneClick => "OneClick",
        GenerationType::Manual => "Manual",
    }
}

fn parse_generation_type(value: &str) -> Option<GenerationType> {
    match value {
        "OneClick" => Some(GenerationType::OneClick),
        "Manual" => Some(GenerationType::Manual),
        _ => None,
    }
}

fn model_text(value: ModelFormat) -> &'static str {
    match value {
        ModelFormat::Obj => "obj",
        ModelFormat::Fbx => "fbx",
        ModelFormat::Stl => "stl",
    }
}

fn parse_model(value: &str) -> Option<ModelFormat> {
    match value {
        "obj" => Some(ModelFormat::Obj),
        "fbx" => Some(ModelFormat::Fbx),
        "stl" => Some(ModelFormat::Stl),
        _ => None,
    }
}

fn material_text(value: MaterialType) -> &'static str {
    match value {
        MaterialType::Pbr => "PBR",
        MaterialType::Shaded => "Shaded",
    }
}

fn parse_material(value: &str) -> Option<MaterialType> {
    match value {
        "PBR" => Some(MaterialType::Pbr),
        "Shaded" => Some(MaterialType::Shaded),
        _ => None,
    }
}

fn resolution_text(value: Resolution) -> &'static str {
    match value {
        Resolution::OneK => "1K",
        Resolution::TwoK => "2K",
        Resolution::FourK => "4K",
    }
}

fn parse_resolution(value: &str) -> Option<Resolution> {
    match value {
        "1K" => Some(Resolution::OneK),
        "2K" => Some(Resolution::TwoK),
        "4K" => Some(Resolution::FourK),
        _ => None,
    }
}

fn align_text(value: Align) -> &'static str {
    match value {
        Align::Bottom => "Bottom",
        Align::Center => "Center",
    }
}

fn parse_align(value: &str) -> Option<Align> {
    match value {
        "Bottom" => Some(Align::Bottom),
        "Center" => Some(Align::Center),
        _ => None,
    }
}

fn voxel_mode_text(value: VoxelMode) -> &'static str {
    match value {
        VoxelMode::Strict => "Strict",
        VoxelMode::Rough => "Rough",
    }
}

fn parse_voxel_mode(value: &str) -> Option<VoxelMode> {
    match value {
        "Strict" => Some(VoxelMode::Strict),
        "Rough" => Some(VoxelMode::Rough),
        _ => None,
    }
}

fn polygon_text(value: PolygonType) -> &'static str {
    match value {
        PolygonType::Quad => "Quad",
        PolygonType::Raw => "Raw",
    }
}

fn parse_polygon(value: &str) -> Option<PolygonType> {
    match value {
        "Quad" => Some(PolygonType::Quad),
        "Raw" => Some(PolygonType::Raw),
        _ => None,
    }
}

fn generation_mode_text(value: GenerationMode) -> &'static str {
    match value {
        GenerationMode::Fast => "Fast",
        GenerationMode::Default => "Default",
        GenerationMode::Detail => "Detail",
        GenerationMode::Smooth => "Smooth",
        GenerationMode::Brilliant => "Brilliant",
    }
}

fn parse_generation_mode(value: &str) -> Option<GenerationMode> {
    match value {
        "Fast" => Some(GenerationMode::Fast),
        "Default" => Some(GenerationMode::Default),
        "Detail" => Some(GenerationMode::Detail),
        "Smooth" => Some(GenerationMode::Smooth),
        "Brilliant" => Some(GenerationMode::Brilliant),
        _ => None,
    }
}

fn brilliant_mode_text(value: BrilliantMode) -> &'static str {
    match value {
        BrilliantMode::ExtremeLow => "gen-2.5-extreme-low",
        BrilliantMode::Low => "gen-2.5-low",
        BrilliantMode::Medium => "gen-2.5-medium",
        BrilliantMode::High => "gen-2.5-high",
        BrilliantMode::ExtremeHigh => "gen-2.5-extreme-high",
    }
}

fn parse_brilliant_mode(value: &str) -> Option<BrilliantMode> {
    match value {
        "gen-2.5-extreme-low" => Some(BrilliantMode::ExtremeLow),
        "gen-2.5-low" => Some(BrilliantMode::Low),
        "gen-2.5-medium" => Some(BrilliantMode::Medium),
        "gen-2.5-high" => Some(BrilliantMode::High),
        "gen-2.5-extreme-high" => Some(BrilliantMode::ExtremeHigh),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FaultInjector, FaultPoint};

    struct TestRoot(PathBuf);

    impl TestRoot {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("rodin-bridge-store-{name}-{}", monotonic_nonce()));
            fs::create_dir_all(&path).expect("create test root");
            Self(path)
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct FailOnce(FaultPoint);

    impl FaultInjector for FailOnce {
        fn check(&mut self, point: FaultPoint) -> Result<()> {
            if point == self.0 {
                self.0 = FaultPoint::AfterDatabaseCommit;
                Err(StorageError::Injected(point))
            } else {
                Ok(())
            }
        }
    }

    fn model(content: &'static str) -> IncomingFile<'static> {
        IncomingFile {
            filename: Some("RodinResult.obj"),
            format: "obj",
            content,
            md5: None,
        }
    }

    const MODEL_A: &str = "data:model/obj;base64,diAwIDAgMAo=";
    const MODEL_B: &str = "data:model/obj;base64,diAxIDEgMQo=";

    fn processing_task(store: &mut Store, sid: &str, now: u64) {
        store
            .create_task(sid, ConditionType::Image, &TaskConfig::default(), now)
            .expect("create task");
        let leased = store
            .lease_next(now, 30, 2_000)
            .expect("lease task")
            .expect("pending task");
        assert_eq!(leased.sid, sid);
    }

    fn asset_directory_count(root: &Path) -> usize {
        fs::read_dir(root.join("assets"))
            .expect("read assets")
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.path().is_dir())
            .count()
    }

    #[test]
    fn task_config_and_state_survive_restart() {
        let root = TestRoot::new("task-restart");
        let mut store = Store::open(&root.0, 100).expect("open store");
        let config = TaskConfig {
            generation_type: GenerationType::Manual,
            text: "statue".into(),
            ..TaskConfig::default()
        };
        store
            .create_task("task-a", ConditionType::Voxel, &config, 100)
            .expect("create task");
        assert_eq!(
            store.task_config("task-a").expect("read config"),
            Some(config.clone())
        );
        drop(store);
        let store = Store::open(&root.0, 101).expect("reopen store");
        assert_eq!(
            store
                .task("task-a")
                .expect("read task")
                .expect("task")
                .state,
            TaskState::Pending
        );
        assert_eq!(
            store.task_config("task-a").expect("read config"),
            Some(config)
        );
    }

    #[test]
    fn enforces_unique_sid_and_one_current_generation() {
        let root = TestRoot::new("unique-task");
        let mut store = Store::open(&root.0, 0).expect("open store");
        store
            .create_task("task-a", ConditionType::Image, &TaskConfig::default(), 0)
            .expect("create first task");
        assert!(matches!(
            store.create_task("task-a", ConditionType::Image, &TaskConfig::default(), 0),
            Err(StorageError::DuplicateSid)
        ));
        assert!(matches!(
            store.create_task("task-b", ConditionType::Image, &TaskConfig::default(), 0),
            Err(StorageError::ActiveTaskExists)
        ));
        store.fail_task("task-a", 1).expect("finish active task");
        store
            .create_task("task-b", ConditionType::Image, &TaskConfig::default(), 2)
            .expect("rejected SID was not reserved");
    }

    #[test]
    fn confirmed_submission_atomically_replaces_only_pending_or_processing() {
        let root = TestRoot::new("replace-active-task");
        let mut store = Store::open(&root.0, 0).expect("open store");
        let first_config = TaskConfig {
            text: "first".into(),
            ..TaskConfig::default()
        };
        store
            .create_task_with_payload(
                "pending-task",
                ConditionType::Image,
                &first_config,
                r#"{"id":"pending-task"}"#,
                0,
            )
            .expect("create pending task");

        let second_config = TaskConfig {
            text: "second".into(),
            ..TaskConfig::default()
        };
        store
            .create_task_replacing_active_with_payload(
                "processing-task",
                ConditionType::Voxel,
                &second_config,
                r#"{"id":"processing-task"}"#,
                1,
            )
            .expect("replace pending task");
        assert_eq!(
            store
                .task("pending-task")
                .expect("pending task")
                .expect("pending task record")
                .state,
            TaskState::Skipped
        );
        assert_eq!(
            store
                .task("processing-task")
                .expect("replacement task")
                .expect("replacement task record")
                .state,
            TaskState::Pending
        );

        let leased = store
            .lease_next(2, 30, 2_000)
            .expect("lease replacement")
            .expect("replacement task");
        assert_eq!(leased.sid, "processing-task");
        store
            .create_task_replacing_active_with_payload(
                "latest-task",
                ConditionType::PointCloud,
                &TaskConfig::default(),
                r#"{"id":"latest-task"}"#,
                3,
            )
            .expect("replace processing task");
        assert_eq!(
            store
                .task("processing-task")
                .expect("processing task")
                .expect("processing task record")
                .state,
            TaskState::Skipped
        );
        assert_eq!(
            store.task_payload("latest-task").expect("latest payload"),
            Some(r#"{"id":"latest-task"}"#.to_owned())
        );
        assert_eq!(
            store
                .task_condition_type("latest-task")
                .expect("latest condition"),
            Some(ConditionType::PointCloud)
        );
        let audits: Vec<String> = store
            .connection
            .prepare(
                "SELECT subject FROM audit_log WHERE event = 'task_replaced' ORDER BY sequence",
            )
            .expect("prepare audit query")
            .query_map([], |row| row.get(0))
            .expect("query replacement audits")
            .collect::<std::result::Result<_, _>>()
            .expect("collect replacement audits");
        assert_eq!(audits, ["pending-task", "processing-task"]);
    }

    #[test]
    fn replacement_rejection_rolls_back_and_preserves_completed_results() {
        let root = TestRoot::new("replace-active-rollback");
        let mut store = Store::open(&root.0, 0).expect("open store");
        store
            .create_task(
                "active-task",
                ConditionType::Image,
                &TaskConfig::default(),
                0,
            )
            .expect("create active task");
        assert!(matches!(
            store.create_task_replacing_active_with_payload(
                "invalid-task",
                ConditionType::Image,
                &TaskConfig::default(),
                "",
                1,
            ),
            Err(StorageError::InvalidTaskPayload)
        ));
        assert_eq!(
            store
                .task("active-task")
                .expect("active task")
                .expect("active task record")
                .state,
            TaskState::Pending
        );
        assert_eq!(store.task("invalid-task").expect("invalid task"), None);

        let mut faults = FailOnce(FaultPoint::DatabaseCommit);
        assert!(matches!(
            store.create_task_with_payload_mode(
                "injected-task",
                ConditionType::Image,
                &TaskConfig::default(),
                r#"{"id":"injected-task"}"#,
                CreateTaskOptions {
                    now: 2,
                    replace_active: true,
                    faults: &mut faults,
                },
            ),
            Err(StorageError::Injected(FaultPoint::DatabaseCommit))
        ));
        assert_eq!(
            store
                .task("active-task")
                .expect("active task after rollback")
                .expect("active task record after rollback")
                .state,
            TaskState::Pending
        );
        assert_eq!(store.task("injected-task").expect("injected task"), None);
        let replacement_audits: i64 = store
            .connection
            .query_row(
                "SELECT COUNT(*) FROM audit_log WHERE event = 'task_replaced'",
                [],
                |row| row.get(0),
            )
            .expect("replacement audit count");
        assert_eq!(replacement_audits, 0);

        store
            .lease_next(3, 30, 2_000)
            .expect("lease active task")
            .expect("active task");
        store
            .publish_task_result("active-task", &[model(MODEL_A)], 4)
            .expect("publish completed result");
        assert!(matches!(
            store.create_task_replacing_active_with_payload(
                "blocked-task",
                ConditionType::Image,
                &TaskConfig::default(),
                r#"{"id":"blocked-task"}"#,
                5,
            ),
            Err(StorageError::ActiveTaskExists)
        ));
        assert_eq!(
            store
                .task("active-task")
                .expect("completed task")
                .expect("completed task record")
                .state,
            TaskState::ResultReady
        );
        assert_eq!(store.task("blocked-task").expect("blocked task"), None);
        store
            .fail_task("active-task", 6)
            .expect("finish completed task");
        store
            .create_task(
                "blocked-task",
                ConditionType::Image,
                &TaskConfig::default(),
                7,
            )
            .expect("rejected replacement SID was not reserved");
        store
            .fail_task("blocked-task", 8)
            .expect("finish blocked task");
        store
            .create_task(
                "injected-task",
                ConditionType::Image,
                &TaskConfig::default(),
                9,
            )
            .expect("rolled back replacement SID was not reserved");
    }

    #[test]
    fn sid_tombstones_survive_clear_and_retention() {
        let root = TestRoot::new("sid-tombstones");
        let mut store = Store::open(&root.0, 0).expect("open store");
        store
            .create_task("cleared", ConditionType::Image, &TaskConfig::default(), 0)
            .expect("create cleared task");
        store.clear_task("cleared", 1).expect("clear task");
        assert!(matches!(
            store.create_task("cleared", ConditionType::Image, &TaskConfig::default(), 2),
            Err(StorageError::DuplicateSid)
        ));

        store
            .create_task("retained", ConditionType::Image, &TaskConfig::default(), 3)
            .expect("create retained task");
        store.fail_task("retained", 4).expect("finish task");
        let report = store
            .run_retention(
                100,
                RetentionPolicy {
                    consumed_asset_age: 10,
                    terminal_task_age: 10,
                    audit_log_age: 10,
                },
            )
            .expect("run retention");
        assert_eq!(report.terminal_tasks_removed, 1);
        assert_eq!(report.audit_entries_removed, 1);
        assert_eq!(store.task("retained").expect("task lookup"), None);
        for sid in ["cleared", "retained"] {
            assert!(matches!(
                store.create_task(sid, ConditionType::Image, &TaskConfig::default(), 101),
                Err(StorageError::DuplicateSid)
            ));
        }
        let tombstones: i64 = store
            .connection
            .query_row("SELECT COUNT(*) FROM task_sid_tombstones", [], |row| {
                row.get(0)
            })
            .expect("count tombstones");
        assert_eq!(tombstones, 2);
    }

    #[test]
    fn lease_recovery_requeues_then_expires_at_total_deadline() {
        let root = TestRoot::new("lease");
        let mut store = Store::open(&root.0, 100).expect("open store");
        processing_task(&mut store, "task-a", 100);
        drop(store);

        let store = Store::open(&root.0, 131).expect("recover expired lease");
        assert_eq!(store.recovery_report().leases_requeued, 1);
        assert_eq!(
            store.task("task-a").expect("task").expect("task").state,
            TaskState::Pending
        );
        drop(store);

        let store = Store::open(&root.0, 2_100).expect("recover total timeout");
        assert_eq!(store.recovery_report().tasks_expired, 1);
        assert_eq!(
            store.task("task-a").expect("task").expect("task").state,
            TaskState::Expired
        );
    }

    #[test]
    fn task_result_is_idempotent_only_for_the_same_payload() {
        let root = TestRoot::new("idempotent");
        let mut store = Store::open(&root.0, 0).expect("open store");
        processing_task(&mut store, "task-a", 0);
        let first = store
            .publish_task_result("task-a", &[model(MODEL_A)], 1)
            .expect("publish result");
        let duplicate = store
            .publish_task_result("task-a", &[model(MODEL_A)], 2)
            .expect("idempotent result");
        assert!(matches!(first, PublishOutcome::Published { .. }));
        assert!(matches!(duplicate, PublishOutcome::Idempotent { .. }));
        assert!(matches!(
            store.publish_task_result("task-a", &[model(MODEL_B)], 3),
            Err(StorageError::InvalidTaskState)
        ));
        assert!(matches!(
            store.publish_task_result("unknown", &[model(MODEL_A)], 3),
            Err(StorageError::UnknownTask)
        ));
        assert!(store.inbox().expect("inbox remains separate").is_empty());
    }

    #[test]
    fn imported_sid_retries_idempotently_or_routes_new_payload_to_inbox() {
        let root = TestRoot::new("imported-sid-compat");
        let mut store = Store::open(&root.0, 0).expect("open store");
        processing_task(&mut store, "imported-task", 0);
        store
            .publish_task_result("imported-task", &[model(MODEL_A)], 1)
            .expect("publish generated result");
        store
            .begin_generated_import("imported-task", 2)
            .expect("begin generated import");
        store
            .acknowledge_generated_import("imported-task", 3)
            .expect("ack generated import");

        let duplicate = store
            .publish_task_result_or_enqueue_stale(
                "imported-task",
                &[model(MODEL_A)],
                [0.0, 0.0, 0.0],
                4,
            )
            .expect("duplicate imported result");
        assert!(matches!(duplicate, PublishOutcome::Idempotent { .. }));
        assert!(store.inbox().expect("empty inbox").is_empty());

        let direct = store
            .publish_task_result_or_enqueue_stale(
                "imported-task",
                &[model(MODEL_B)],
                [1.0, 2.0, 3.0],
                5,
            )
            .expect("route stale sid payload");
        assert!(matches!(direct, PublishOutcome::Published { .. }));
        assert_eq!(
            store
                .task("imported-task")
                .expect("imported task")
                .expect("imported task record")
                .state,
            TaskState::Imported
        );
        let inbox = store.inbox().expect("inbox");
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].sequence, 1);
        let audit_subject: String = store
            .connection
            .query_row(
                "SELECT subject FROM audit_log
                 WHERE event = 'stale_sid_routed_to_inbox'",
                [],
                |row| row.get(0),
            )
            .expect("stale SID audit");
        assert_eq!(audit_subject, "imported-task");
    }

    #[test]
    fn generated_import_failure_is_retryable_and_success_is_terminal() {
        let root = TestRoot::new("task-import");
        let mut store = Store::open(&root.0, 0).expect("open store");
        processing_task(&mut store, "task-a", 0);
        store
            .publish_task_result("task-a", &[model(MODEL_A)], 1)
            .expect("publish result");
        store
            .begin_generated_import("task-a", 2)
            .expect("begin import");
        store
            .fail_generated_import("task-a", 3)
            .expect("fail import");
        let record = store.task("task-a").expect("task").expect("task");
        assert_eq!(record.state, TaskState::ResultReady);
        assert_eq!(record.import_attempts, 1);
        store
            .begin_generated_import("task-a", 4)
            .expect("retry import");
        store
            .acknowledge_generated_import("task-a", 5)
            .expect("ack import");
        assert!(matches!(
            store.fail_task("task-a", 6),
            Err(StorageError::InvalidTaskState)
        ));
    }

    #[test]
    fn import_current_is_stable_retryable_and_prefers_the_web_inbox() {
        let root = TestRoot::new("import-current");
        let mut store = Store::open(&root.0, 0).expect("open store");
        processing_task(&mut store, "generated", 0);
        let generated_albedo = IncomingFile {
            filename: Some("generated_albedo.png"),
            format: "png",
            content: "data:image/png;base64,R0VORVJBVEVE",
            md5: None,
        };
        store
            .publish_task_result("generated", &[model(MODEL_A), generated_albedo], 1)
            .expect("publish generated result");
        let inbox_model = IncomingFile {
            filename: Some("web-result.obj"),
            format: "obj",
            content: MODEL_B,
            md5: None,
        };
        let normal = IncomingFile {
            filename: Some("web_normal.png"),
            format: "png",
            content: "data:image/png;base64,Tk9STUFM",
            md5: None,
        };
        let albedo = IncomingFile {
            filename: Some("web_albedo.png"),
            format: "png",
            content: "data:image/png;base64,QUxCRURP",
            md5: None,
        };
        store
            .enqueue_inbox(&[inbox_model, normal, albedo], [0.0, 0.0, 0.0], 2)
            .expect("enqueue web asset");

        let first = store.begin_import(3).expect("begin import").expect("asset");
        assert!(matches!(first.owner, ImportOwner::Inbox { .. }));
        assert_eq!(first.model_filename, "RodinResult.obj");
        let texture_filename = first
            .texture_filename
            .as_deref()
            .expect("stable color texture name");
        assert!(texture_filename.starts_with("RodinTexture-"));
        assert!(texture_filename.ends_with(".png"));
        let import_root = root.0.join("assets").join("import-current");
        assert_eq!(
            fs::read(import_root.join("RodinResult.obj")).expect("stable OBJ"),
            b"v 1 1 1\n"
        );
        assert_eq!(
            fs::read(import_root.join(texture_filename)).expect("stable color texture"),
            b"ALBEDO"
        );
        assert_eq!(
            fs::read_to_string(import_root.join("texture.txt")).expect("texture pointer"),
            texture_filename
        );
        assert!(fs::read_to_string(import_root.join("manifest.ini"))
            .expect("manifest")
            .contains("source=inbox\n"));

        let repeated = store.begin_import(4).expect("repeat begin").expect("asset");
        assert_eq!(repeated, first);
        store.fail_current_import(5).expect("failed host import");
        assert_eq!(store.inbox().expect("inbox")[0].state, InboxState::Active);
        assert_eq!(
            store.task("generated").expect("task").expect("task").state,
            TaskState::ResultReady
        );
        assert!(import_root.join("RodinResult.obj").is_file());

        store.begin_import(6).expect("retry begin").expect("asset");
        store.acknowledge_current_import(7).expect("ack web import");
        assert_eq!(store.inbox().expect("inbox")[0].state, InboxState::Consumed);
        assert!(!import_root.exists());

        let generated = store
            .begin_import(8)
            .expect("begin generated")
            .expect("generated asset");
        assert!(matches!(generated.owner, ImportOwner::Generated { .. }));
        let generated_texture = generated
            .texture_filename
            .as_deref()
            .expect("generated color texture name");
        assert_ne!(generated_texture, texture_filename);
        assert_eq!(
            fs::read_to_string(import_root.join("texture.txt")).expect("texture pointer"),
            generated_texture
        );
    }

    #[test]
    fn storage_operations_reject_every_invalid_state() {
        let root = TestRoot::new("invalid-operations");
        let mut store = Store::open(&root.0, 0).expect("open store");
        store
            .create_task("task-a", ConditionType::Image, &TaskConfig::default(), 0)
            .expect("create task");
        assert!(matches!(
            store.publish_task_result("task-a", &[model(MODEL_A)], 1),
            Err(StorageError::InvalidTaskState)
        ));
        assert!(matches!(
            store.begin_generated_import("task-a", 1),
            Err(StorageError::InvalidTaskState)
        ));
        assert!(matches!(
            store.acknowledge_generated_import("task-a", 1),
            Err(StorageError::InvalidTaskState)
        ));
        store.fail_task("task-a", 2).expect("fail pending task");
        assert!(matches!(
            store.fail_task("task-a", 3),
            Err(StorageError::InvalidTaskState)
        ));

        let published = store
            .enqueue_inbox(&[model(MODEL_A)], [0.0, 0.0, 0.0], 4)
            .expect("enqueue inbox");
        let asset_id = match published {
            PublishOutcome::Published { asset_id, .. } => asset_id,
            PublishOutcome::Idempotent { .. } => unreachable!(),
        };
        assert!(matches!(
            store.fail_inbox_import(asset_id, 5),
            Err(StorageError::InvalidTaskState)
        ));
        assert!(matches!(
            store.acknowledge_inbox_import(asset_id, 5),
            Err(StorageError::InvalidTaskState)
        ));
        store.begin_inbox_import(6).expect("begin inbox import");
        store
            .acknowledge_inbox_import(asset_id, 7)
            .expect("consume inbox");
        assert!(matches!(
            store.fail_inbox_import(asset_id, 8),
            Err(StorageError::InvalidTaskState)
        ));
        assert_eq!(store.begin_inbox_import(9).expect("empty inbox"), None);
    }

    #[test]
    fn inbox_uses_database_fifo_and_failed_import_does_not_skip() {
        let root = TestRoot::new("inbox-fifo");
        let mut store = Store::open(&root.0, 0).expect("open store");
        for (index, content) in [MODEL_A, MODEL_B, MODEL_A].iter().enumerate() {
            store
                .enqueue_inbox(&[model(content)], [0.0, 0.0, 0.0], index as u64)
                .expect("enqueue");
        }
        let records = store.inbox().expect("read inbox");
        assert_eq!(
            records
                .iter()
                .map(|record| record.sequence)
                .collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(records[0].state, InboxState::Active);
        assert!(records[1..]
            .iter()
            .all(|record| record.state == InboxState::Queued));

        let first = store
            .begin_inbox_import(10)
            .expect("begin")
            .expect("active");
        store.fail_inbox_import(first.asset_id, 11).expect("fail");
        let same = store
            .begin_inbox_import(12)
            .expect("retry")
            .expect("active");
        assert_eq!(same.asset_id, first.asset_id);
        let second = store
            .acknowledge_inbox_import(first.asset_id, 13)
            .expect("ack")
            .expect("promoted");
        assert_eq!(second.sequence, 2);
        drop(store);

        let store = Store::open(&root.0, 14).expect("restart");
        let records = store.inbox().expect("read inbox");
        assert_eq!(records[1].state, InboxState::Active);
        assert_eq!(records[2].state, InboxState::Queued);
    }

    #[test]
    fn invalid_inbox_asset_does_not_change_active_or_fifo_sequence() {
        let root = TestRoot::new("inbox-validation");
        let mut store = Store::open(&root.0, 0).expect("open store");
        store
            .enqueue_inbox(&[model(MODEL_A)], [0.0, 0.0, 0.0], 0)
            .expect("enqueue active");
        let invalid = IncomingFile {
            md5: Some("00000000000000000000000000000000"),
            ..model(MODEL_B)
        };
        assert!(matches!(
            store.enqueue_inbox(&[invalid], [0.0, 0.0, 0.0], 1),
            Err(StorageError::ChecksumMismatch)
        ));
        store
            .enqueue_inbox(&[model(MODEL_B)], [0.0, 0.0, 0.0], 2)
            .expect("enqueue queued");
        let records = store.inbox().expect("read inbox");
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].state, InboxState::Active);
        assert_eq!(records[1].state, InboxState::Queued);
        assert_eq!(records[0].sequence, 1);
        assert_eq!(records[1].sequence, 2);
    }

    #[test]
    fn recovery_unlocks_generated_and_inbox_imports_without_consuming_them() {
        let root = TestRoot::new("import-recovery");
        let mut store = Store::open(&root.0, 0).expect("open store");
        processing_task(&mut store, "task-a", 0);
        store
            .publish_task_result("task-a", &[model(MODEL_A)], 1)
            .expect("publish task result");
        store
            .begin_generated_import("task-a", 2)
            .expect("begin generated import");
        store
            .enqueue_inbox(&[model(MODEL_B)], [0.0, 0.0, 0.0], 3)
            .expect("enqueue inbox");
        store.begin_inbox_import(4).expect("begin inbox import");
        drop(store);

        let store = Store::open(&root.0, 5).expect("recover imports");
        assert_eq!(store.recovery_report().imports_reset, 2);
        assert_eq!(
            store.task("task-a").expect("task").expect("task").state,
            TaskState::ResultReady
        );
        let inbox = store.inbox().expect("inbox");
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].state, InboxState::Active);
    }

    #[test]
    fn recovery_removes_staging_and_orphans_without_touching_referenced_assets() {
        let root = TestRoot::new("recovery");
        let mut store = Store::open(&root.0, 0).expect("open store");
        store
            .enqueue_inbox(&[model(MODEL_A)], [0.0, 0.0, 0.0], 0)
            .expect("enqueue");
        let referenced = store.inbox().expect("inbox")[0].relative_dir.clone();
        drop(store);
        fs::create_dir_all(root.0.join("staging/.staging-crash")).expect("staging");
        fs::create_dir_all(root.0.join("assets/orphan")).expect("orphan");

        let store = Store::open(&root.0, 1).expect("recover");
        assert_eq!(store.recovery_report().staging_entries_removed, 1);
        assert_eq!(store.recovery_report().orphan_assets_removed, 1);
        assert!(root.0.join(referenced).is_dir());
    }

    #[test]
    fn every_publish_fault_preserves_the_previous_result() {
        for point in [
            FaultPoint::Decode,
            FaultPoint::FileSync,
            FaultPoint::StagingDirectorySync,
            FaultPoint::Rename,
            FaultPoint::PublishDirectorySync,
            FaultPoint::DatabaseCommit,
        ] {
            let root = TestRoot::new(&format!("fault-{point:?}"));
            let mut store = Store::open(&root.0, 0).expect("open store");
            processing_task(&mut store, "old", 0);
            store
                .publish_task_result("old", &[model(MODEL_A)], 1)
                .expect("publish old");
            store
                .begin_generated_import("old", 2)
                .expect("begin old import");
            store
                .acknowledge_generated_import("old", 3)
                .expect("ack old import");
            let old = store.task("old").expect("old task").expect("old task");
            let old_dir: String = store
                .connection
                .query_row(
                    "SELECT relative_dir FROM assets WHERE id = ?1",
                    [old.result_asset_id.expect("old asset")],
                    |row| row.get(0),
                )
                .expect("old directory");
            let old_bytes =
                fs::read(root.0.join(&old_dir).join("RodinResult.obj")).expect("old bytes");

            processing_task(&mut store, "new", 4);
            let result = store.publish_task_result_with_faults(
                "new",
                &[model(MODEL_B)],
                5,
                &mut FailOnce(point),
            );
            assert!(matches!(result, Err(StorageError::Injected(actual)) if actual == point));
            assert_eq!(
                fs::read(root.0.join(&old_dir).join("RodinResult.obj")).expect("old survives"),
                old_bytes
            );
            assert_eq!(asset_directory_count(&root.0), 1);
            drop(store);
            let reopened = Store::open(&root.0, 6).expect("recover after fault");
            assert_eq!(
                reopened
                    .task("old")
                    .expect("old task")
                    .expect("old task")
                    .state,
                TaskState::Imported
            );
            assert_eq!(
                reopened
                    .task("new")
                    .expect("new task")
                    .expect("new task")
                    .state,
                TaskState::Processing
            );
        }
    }

    #[test]
    fn every_inbox_publish_fault_preserves_the_existing_fifo() {
        for point in [
            FaultPoint::Decode,
            FaultPoint::FileSync,
            FaultPoint::StagingDirectorySync,
            FaultPoint::Rename,
            FaultPoint::PublishDirectorySync,
            FaultPoint::DatabaseCommit,
        ] {
            let root = TestRoot::new(&format!("inbox-fault-{point:?}"));
            let mut store = Store::open(&root.0, 0).expect("open store");
            store
                .enqueue_inbox(&[model(MODEL_A)], [0.0, 0.0, 0.0], 0)
                .expect("enqueue existing asset");
            let existing = store.inbox().expect("existing inbox")[0].clone();
            let existing_bytes =
                fs::read(root.0.join(&existing.relative_dir).join("RodinResult.obj"))
                    .expect("existing bytes");

            let result = store.enqueue_inbox_with_faults(
                &[model(MODEL_B)],
                [1.0, 2.0, 3.0],
                1,
                &mut FailOnce(point),
            );
            assert!(matches!(result, Err(StorageError::Injected(actual)) if actual == point));
            let records = store.inbox().expect("unchanged inbox");
            assert_eq!(records, vec![existing.clone()]);
            assert_eq!(asset_directory_count(&root.0), 1);
            assert_eq!(
                fs::read(root.0.join(&existing.relative_dir).join("RodinResult.obj"))
                    .expect("existing asset survives"),
                existing_bytes
            );
            drop(store);

            let reopened = Store::open(&root.0, 2).expect("recover after inbox fault");
            assert_eq!(reopened.inbox().expect("recovered inbox"), vec![existing]);
        }
    }

    #[test]
    fn commit_then_response_crash_is_recoverable_and_idempotent() {
        let root = TestRoot::new("after-commit");
        let mut store = Store::open(&root.0, 0).expect("open store");
        processing_task(&mut store, "task-a", 0);
        let result = store.publish_task_result_with_faults(
            "task-a",
            &[model(MODEL_A)],
            1,
            &mut FailOnce(FaultPoint::AfterDatabaseCommit),
        );
        assert!(matches!(
            result,
            Err(StorageError::Injected(FaultPoint::AfterDatabaseCommit))
        ));
        drop(store);
        let mut store = Store::open(&root.0, 2).expect("recover committed result");
        assert_eq!(
            store.task("task-a").expect("task").expect("task").state,
            TaskState::ResultReady
        );
        assert!(matches!(
            store
                .publish_task_result("task-a", &[model(MODEL_A)], 3)
                .expect("idempotent retry"),
            PublishOutcome::Idempotent { .. }
        ));
    }

    #[test]
    fn inbox_commit_then_response_crash_recovers_the_persisted_item() {
        let root = TestRoot::new("inbox-after-commit");
        let mut store = Store::open(&root.0, 0).expect("open store");
        let result = store.enqueue_inbox_with_faults(
            &[model(MODEL_A)],
            [1.0, 2.0, 3.0],
            1,
            &mut FailOnce(FaultPoint::AfterDatabaseCommit),
        );
        assert!(matches!(
            result,
            Err(StorageError::Injected(FaultPoint::AfterDatabaseCommit))
        ));
        drop(store);

        let store = Store::open(&root.0, 2).expect("recover committed inbox item");
        let records = store.inbox().expect("recovered inbox");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, InboxState::Active);
        assert_eq!(records[0].sequence, 1);
        assert!(root
            .0
            .join(&records[0].relative_dir)
            .join("RodinResult.obj")
            .is_file());
    }

    #[test]
    fn retention_removes_only_consumed_and_terminal_records() {
        let root = TestRoot::new("retention");
        let mut store = Store::open(&root.0, 0).expect("open store");
        let active = store
            .enqueue_inbox(&[model(MODEL_A)], [0.0, 0.0, 0.0], 0)
            .expect("enqueue active");
        let active_id = match active {
            PublishOutcome::Published { asset_id, .. } => asset_id,
            PublishOutcome::Idempotent { .. } => unreachable!(),
        };
        store
            .enqueue_inbox(&[model(MODEL_B)], [0.0, 0.0, 0.0], 1)
            .expect("enqueue queued");
        store.begin_inbox_import(2).expect("begin import");
        store
            .acknowledge_inbox_import(active_id, 3)
            .expect("consume");

        let report = store
            .run_retention(
                100,
                RetentionPolicy {
                    consumed_asset_age: 10,
                    terminal_task_age: 10,
                    audit_log_age: 10,
                },
            )
            .expect("retention");
        assert_eq!(report.inbox_assets_removed, 1);
        let remaining = store.inbox().expect("remaining inbox");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].state, InboxState::Active);
    }

    #[test]
    fn retention_removes_result_directories_for_every_terminal_task_state() {
        let root = TestRoot::new("terminal-retention");
        let mut store = Store::open(&root.0, 0).expect("open store");
        processing_task(&mut store, "failed", 0);
        store
            .publish_task_result("failed", &[model(MODEL_A)], 1)
            .expect("publish failed task result");
        store.fail_task("failed", 2).expect("fail task");

        processing_task(&mut store, "imported", 3);
        store
            .publish_task_result("imported", &[model(MODEL_B)], 4)
            .expect("publish imported task result");
        store
            .begin_generated_import("imported", 5)
            .expect("begin imported task");
        store
            .acknowledge_generated_import("imported", 6)
            .expect("ack imported task");

        processing_task(&mut store, "skipped", 7);
        store
            .publish_task_result("skipped", &[model(MODEL_A)], 8)
            .expect("publish skipped task result");
        store.skip_task("skipped", 9).expect("skip task");
        assert_eq!(asset_directory_count(&root.0), 3);

        let report = store
            .run_retention(
                100,
                RetentionPolicy {
                    consumed_asset_age: 10,
                    terminal_task_age: 10,
                    audit_log_age: 10,
                },
            )
            .expect("run retention");
        assert_eq!(report.terminal_tasks_removed, 3);
        assert_eq!(report.directories_removed, 3);
        assert_eq!(asset_directory_count(&root.0), 0);
        assert_eq!(store.task("failed").expect("failed lookup"), None);
        assert_eq!(store.task("imported").expect("imported lookup"), None);
        assert_eq!(store.task("skipped").expect("skipped lookup"), None);
    }

    #[test]
    fn retention_prunes_only_audit_entries_past_the_configured_age() {
        let root = TestRoot::new("audit-retention");
        let mut store = Store::open(&root.0, 0).expect("open store");
        processing_task(&mut store, "old", 0);
        store.clear_task("old", 1).expect("clear old task");
        processing_task(&mut store, "recent", 94);
        store.clear_task("recent", 95).expect("clear recent task");

        let report = store
            .run_retention(
                100,
                RetentionPolicy {
                    consumed_asset_age: 10,
                    terminal_task_age: 10,
                    audit_log_age: 10,
                },
            )
            .expect("run retention");
        assert_eq!(report.audit_entries_removed, 1);
        let remaining: String = store
            .connection
            .query_row("SELECT subject FROM audit_log", [], |row| row.get(0))
            .expect("remaining audit entry");
        assert_eq!(remaining, "recent");
    }

    #[test]
    fn clear_audits_task_deletion_and_does_not_touch_inbox() {
        let root = TestRoot::new("clear");
        let mut store = Store::open(&root.0, 0).expect("open store");
        processing_task(&mut store, "task-a", 0);
        store
            .publish_task_result("task-a", &[model(MODEL_A)], 1)
            .expect("publish result");
        store
            .enqueue_inbox(&[model(MODEL_B)], [0.0, 0.0, 0.0], 2)
            .expect("enqueue inbox");
        store.clear_task("task-a", 3).expect("clear task");
        assert_eq!(store.task("task-a").expect("task lookup"), None);
        assert_eq!(store.inbox().expect("inbox").len(), 1);
        let audit: (String, String) = store
            .connection
            .query_row(
                "SELECT event, subject FROM audit_log ORDER BY sequence DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("audit record");
        assert_eq!(audit, ("task_cleared".into(), "task-a".into()));
    }

    #[test]
    fn restart_fails_closed_when_a_registered_file_is_corrupt() {
        let root = TestRoot::new("corrupt-asset");
        let mut store = Store::open(&root.0, 0).expect("open store");
        store
            .enqueue_inbox(&[model(MODEL_A)], [0.0, 0.0, 0.0], 0)
            .expect("enqueue inbox");
        let relative = store.inbox().expect("inbox")[0].relative_dir.clone();
        drop(store);
        fs::write(root.0.join(relative).join("RodinResult.obj"), b"corrupt")
            .expect("corrupt asset");
        assert!(matches!(
            Store::open(&root.0, 1),
            Err(StorageError::CorruptDatabaseValue)
        ));
    }

    #[test]
    fn restart_fails_closed_when_registered_filename_has_path_semantics() {
        let root = TestRoot::new("corrupt-filename");
        let mut store = Store::open(&root.0, 0).expect("open store");
        store
            .enqueue_inbox(&[model(MODEL_A)], [0.0, 0.0, 0.0], 0)
            .expect("enqueue inbox");
        store
            .connection
            .execute("UPDATE asset_files SET filename = '../outside.obj'", [])
            .expect("corrupt registered filename");
        drop(store);
        assert!(matches!(
            Store::open(&root.0, 1),
            Err(StorageError::CorruptDatabaseValue)
        ));
    }

    #[test]
    fn restart_fails_closed_when_primary_model_is_not_registered() {
        let root = TestRoot::new("corrupt-primary-model");
        let mut store = Store::open(&root.0, 0).expect("open store");
        store
            .enqueue_inbox(&[model(MODEL_A)], [0.0, 0.0, 0.0], 0)
            .expect("enqueue inbox");
        store
            .connection
            .execute("UPDATE assets SET primary_model = 'missing.obj'", [])
            .expect("corrupt primary model");
        drop(store);
        assert!(matches!(
            Store::open(&root.0, 1),
            Err(StorageError::CorruptDatabaseValue)
        ));
    }

    #[test]
    fn retention_rejects_corrupt_relative_directory_before_deleting_anything() {
        let root = TestRoot::new("corrupt-retention-path");
        let outside = TestRoot::new("outside-retention-target");
        let sentinel = outside.0.join("keep.txt");
        fs::write(&sentinel, b"keep").expect("write outside sentinel");

        let mut store = Store::open(&root.0, 0).expect("open store");
        let published = store
            .enqueue_inbox(&[model(MODEL_A)], [0.0, 0.0, 0.0], 0)
            .expect("enqueue inbox");
        let asset_id = match published {
            PublishOutcome::Published { asset_id, .. } => asset_id,
            PublishOutcome::Idempotent { .. } => unreachable!(),
        };
        store.begin_inbox_import(1).expect("begin import");
        store
            .acknowledge_inbox_import(asset_id, 2)
            .expect("consume inbox");
        let outside_name = outside
            .0
            .file_name()
            .and_then(|name| name.to_str())
            .expect("outside directory name");
        store
            .connection
            .execute(
                "UPDATE assets SET relative_dir = ?1 WHERE id = ?2",
                params![format!("../{outside_name}"), asset_id],
            )
            .expect("corrupt relative directory");

        assert!(matches!(
            store.inbox(),
            Err(StorageError::CorruptDatabaseValue)
        ));
        assert!(matches!(
            store.run_retention(
                100,
                RetentionPolicy {
                    consumed_asset_age: 10,
                    terminal_task_age: 10,
                    audit_log_age: 10,
                }
            ),
            Err(StorageError::CorruptDatabaseValue)
        ));
        assert_eq!(
            fs::read(&sentinel).expect("outside sentinel survives"),
            b"keep"
        );
        let registered: i64 = store
            .connection
            .query_row(
                "SELECT COUNT(*) FROM assets WHERE id = ?1",
                [asset_id],
                |row| row.get(0),
            )
            .expect("asset remains registered");
        assert_eq!(registered, 1);
    }

    #[test]
    fn newer_schema_fails_closed() {
        let root = TestRoot::new("newer-schema");
        let connection = Connection::open(root.0.join("bridge.sqlite3")).expect("create db");
        connection
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .expect("set version");
        drop(connection);
        assert!(matches!(
            Store::open(&root.0, 0),
            Err(StorageError::SchemaTooNew { .. })
        ));
    }

    #[test]
    fn version_one_migration_backfills_live_and_cleared_sids() {
        let root = TestRoot::new("sid-migration");
        let mut store = Store::open(&root.0, 0).expect("open store");
        store
            .create_task("cleared", ConditionType::Image, &TaskConfig::default(), 0)
            .expect("create cleared task");
        store.clear_task("cleared", 1).expect("clear task");
        store
            .create_task("live", ConditionType::Image, &TaskConfig::default(), 2)
            .expect("create live task");
        drop(store);

        let connection = Connection::open(root.0.join("bridge.sqlite3")).expect("open database");
        connection
            .execute_batch("DROP TABLE task_sid_tombstones; PRAGMA user_version = 1;")
            .expect("simulate version one schema");
        drop(connection);

        let mut store = Store::open(&root.0, 3).expect("migrate version one database");
        for sid in ["cleared", "live"] {
            assert!(matches!(
                store.create_task(sid, ConditionType::Image, &TaskConfig::default(), 4),
                Err(StorageError::DuplicateSid)
            ));
        }
        let version: u32 = store
            .connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read schema version");
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn initial_migration_is_complete_and_integrity_checked() {
        let root = TestRoot::new("initial-migration");
        let store = Store::open(&root.0, 0).expect("migrate database");
        let version: u32 = store
            .connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read schema version");
        let integrity: String = store
            .connection
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .expect("integrity check");
        let foreign_key_violation: bool = store
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
                [],
                |row| row.get(0),
            )
            .expect("foreign key check");
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(integrity, "ok");
        assert!(!foreign_key_violation);
    }

    #[test]
    fn task_payload_and_stats_survive_restart() {
        let root = TestRoot::new("task-payload");
        let payload = r#"{"type":"image","id":"payload-sid","prompt":"","config":{},"image":[],"condition":{}}"#;
        let mut store = Store::open(&root.0, 10).expect("open store");
        store
            .create_task_with_payload(
                "payload-sid",
                ConditionType::Image,
                &TaskConfig::default(),
                payload,
                10,
            )
            .expect("create task with payload");
        assert_eq!(
            store.stats().expect("read stats"),
            StoreStats {
                tasks: 1,
                active_tasks: 1,
                inbox_items: 0,
                ready_inbox_items: 0,
            }
        );
        drop(store);

        let store = Store::open(&root.0, 11).expect("reopen store");
        assert_eq!(
            store.task_payload("payload-sid").expect("read payload"),
            Some(payload.to_owned())
        );
    }
}
