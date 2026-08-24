use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Pending,
    Processing,
    ResultReady,
    Importing,
    Imported,
    Failed,
    Skipped,
    Expired,
}

impl TaskState {
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Imported | Self::Failed | Self::Skipped | Self::Expired
        )
    }

    #[must_use]
    pub const fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (
                Self::Pending,
                Self::Processing | Self::Failed | Self::Skipped | Self::Expired
            ) | (
                Self::Processing,
                Self::Pending | Self::ResultReady | Self::Failed | Self::Skipped | Self::Expired
            ) | (
                Self::ResultReady,
                Self::Importing | Self::Failed | Self::Skipped
            ) | (
                Self::Importing,
                Self::ResultReady | Self::Imported | Self::Failed | Self::Skipped
            )
        )
    }

    pub fn transition_to(&mut self, next: Self) -> Result<(), StateTransitionError> {
        if self.can_transition_to(next) {
            *self = next;
            Ok(())
        } else {
            Err(StateTransitionError {
                current: StateKind::Task(*self),
                requested: StateKind::Task(next),
            })
        }
    }

    #[must_use]
    pub const fn legacy_status(self) -> LegacyStatus {
        match self {
            Self::Pending => LegacyStatus::Pending,
            Self::Processing => LegacyStatus::Processing,
            Self::ResultReady | Self::Importing | Self::Imported => LegacyStatus::Succeeded,
            Self::Failed | Self::Expired => LegacyStatus::Failed,
            Self::Skipped => LegacyStatus::Skipped,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxState {
    Queued,
    Active,
    Importing,
    Consumed,
}

impl InboxState {
    #[must_use]
    pub const fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Queued, Self::Active)
                | (Self::Active, Self::Importing)
                | (Self::Importing, Self::Active | Self::Consumed)
        )
    }

    pub fn transition_to(&mut self, next: Self) -> Result<(), StateTransitionError> {
        if self.can_transition_to(next) {
            *self = next;
            Ok(())
        } else {
            Err(StateTransitionError {
                current: StateKind::Inbox(*self),
                requested: StateKind::Inbox(next),
            })
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyStatus {
    Pending,
    Processing,
    Succeeded,
    Failed,
    Skipped,
    NotFound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseRecovery {
    KeepProcessing,
    Requeue,
    Expire,
}

#[must_use]
pub const fn task_deadline_reached(created_at: u64, now: u64, timeout: u64) -> bool {
    timeout > 0 && now.saturating_sub(created_at) >= timeout
}

#[must_use]
pub const fn recover_processing_lease(
    created_at: u64,
    lease_expires_at: u64,
    now: u64,
    task_timeout: u64,
) -> LeaseRecovery {
    if task_deadline_reached(created_at, now, task_timeout) {
        LeaseRecovery::Expire
    } else if now >= lease_expires_at {
        LeaseRecovery::Requeue
    } else {
        LeaseRecovery::KeepProcessing
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportSource {
    DirectInbox,
    GeneratedResult,
}

#[must_use]
pub const fn choose_import_source(
    direct_inbox_ready: bool,
    generated_result_ready: bool,
) -> Option<ImportSource> {
    if direct_inbox_ready {
        Some(ImportSource::DirectInbox)
    } else if generated_result_ready {
        Some(ImportSource::GeneratedResult)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StateKind {
    Task(TaskState),
    Inbox(InboxState),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateTransitionError {
    current: StateKind,
    requested: StateKind,
}

impl fmt::Display for StateTransitionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "invalid state transition from {:?} to {:?}",
            self.current, self.requested
        )
    }
}

impl std::error::Error for StateTransitionError {}

#[cfg(test)]
mod tests {
    use super::*;

    const TASK_STATES: [TaskState; 8] = [
        TaskState::Pending,
        TaskState::Processing,
        TaskState::ResultReady,
        TaskState::Importing,
        TaskState::Imported,
        TaskState::Failed,
        TaskState::Skipped,
        TaskState::Expired,
    ];

    const INBOX_STATES: [InboxState; 4] = [
        InboxState::Queued,
        InboxState::Active,
        InboxState::Importing,
        InboxState::Consumed,
    ];

    #[test]
    fn task_transition_matrix_covers_every_pair() {
        let legal = [
            (TaskState::Pending, TaskState::Processing),
            (TaskState::Pending, TaskState::Failed),
            (TaskState::Pending, TaskState::Skipped),
            (TaskState::Pending, TaskState::Expired),
            (TaskState::Processing, TaskState::Pending),
            (TaskState::Processing, TaskState::ResultReady),
            (TaskState::Processing, TaskState::Failed),
            (TaskState::Processing, TaskState::Skipped),
            (TaskState::Processing, TaskState::Expired),
            (TaskState::ResultReady, TaskState::Importing),
            (TaskState::ResultReady, TaskState::Failed),
            (TaskState::ResultReady, TaskState::Skipped),
            (TaskState::Importing, TaskState::ResultReady),
            (TaskState::Importing, TaskState::Imported),
            (TaskState::Importing, TaskState::Failed),
            (TaskState::Importing, TaskState::Skipped),
        ];
        for current in TASK_STATES {
            for next in TASK_STATES {
                let expected = legal.contains(&(current, next));
                assert_eq!(
                    current.can_transition_to(next),
                    expected,
                    "{current:?} -> {next:?}"
                );
                let mut actual = current;
                assert_eq!(actual.transition_to(next).is_ok(), expected);
                assert_eq!(actual, if expected { next } else { current });
            }
        }
    }

    #[test]
    fn every_terminal_task_state_is_immutable() {
        for terminal in [
            TaskState::Imported,
            TaskState::Failed,
            TaskState::Skipped,
            TaskState::Expired,
        ] {
            assert!(terminal.is_terminal());
            assert!(TASK_STATES
                .iter()
                .all(|next| !terminal.can_transition_to(*next)));
        }
    }

    #[test]
    fn inbox_transition_matrix_covers_every_pair() {
        let legal = [
            (InboxState::Queued, InboxState::Active),
            (InboxState::Active, InboxState::Importing),
            (InboxState::Importing, InboxState::Active),
            (InboxState::Importing, InboxState::Consumed),
        ];
        for current in INBOX_STATES {
            for next in INBOX_STATES {
                let expected = legal.contains(&(current, next));
                assert_eq!(
                    current.can_transition_to(next),
                    expected,
                    "{current:?} -> {next:?}"
                );
                let mut actual = current;
                assert_eq!(actual.transition_to(next).is_ok(), expected);
                assert_eq!(actual, if expected { next } else { current });
            }
        }
    }

    #[test]
    fn lease_recovery_requeues_before_the_total_deadline() {
        assert_eq!(
            recover_processing_lease(100, 110, 111, 2_000),
            LeaseRecovery::Requeue
        );
        assert_eq!(
            recover_processing_lease(100, 120, 111, 2_000),
            LeaseRecovery::KeepProcessing
        );
        assert_eq!(
            recover_processing_lease(100, 120, 2_100, 2_000),
            LeaseRecovery::Expire
        );
    }

    #[test]
    fn direct_inbox_has_stable_import_priority() {
        assert_eq!(
            choose_import_source(true, true),
            Some(ImportSource::DirectInbox)
        );
        assert_eq!(
            choose_import_source(false, true),
            Some(ImportSource::GeneratedResult)
        );
        assert_eq!(choose_import_source(false, false), None);
    }
}
