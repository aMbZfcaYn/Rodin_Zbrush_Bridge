#![forbid(unsafe_code)]
#![doc = "Pure domain types and state machines for Rodin Bridge."]

mod config;
mod state;

pub use config::{
    normalize_condition_type, Align, BoolInput, BrilliantMode, ConditionType, ConfigInput,
    GenerationMode, GenerationType, GenerationVersion, MaterialType, ModelFormat, NumberInput,
    PolygonType, Resolution, TaskConfig, VoxelMode,
};
pub use state::{
    choose_import_source, recover_processing_lease, task_deadline_reached, ImportSource,
    InboxState, LeaseRecovery, LegacyStatus, StateTransitionError, TaskState,
};
