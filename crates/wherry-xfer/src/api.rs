use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use wherry_core::{HashKind, Site};

pub type JobId = u64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Direction {
    Upload,
    #[default]
    Download,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConflictAction {
    #[default]
    Ask,
    Overwrite,
    OverwriteIfNewer,
    OverwriteIfDifferentSize,
    Resume,
    Rename,
    Skip,
}

impl ConflictAction {
    pub fn label(&self) -> &'static str {
        match self {
            ConflictAction::Ask => "Ask",
            ConflictAction::Overwrite => "Overwrite",
            ConflictAction::OverwriteIfNewer => "Overwrite if source is newer",
            ConflictAction::OverwriteIfDifferentSize => "Overwrite if size differs",
            ConflictAction::Resume => "Resume",
            ConflictAction::Rename => "Rename",
            ConflictAction::Skip => "Skip",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TransferRequest {
    pub site: Site,
    pub direction: Direction,
    pub local: PathBuf,
    pub remote: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified: Option<i64>,
    pub conflict: Option<ConflictAction>,
}

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub parallel: usize,
    pub retries: u32,
    pub retry_delay: Duration,
    pub verify_checksums: bool,
    pub default_conflict: ConflictAction,
    pub preserve_mtime: bool,
    pub transfer_log: Option<PathBuf>,
    pub download_limit: u64,
    pub upload_limit: u64,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            parallel: 4,
            retries: 3,
            retry_delay: Duration::from_secs(2),
            verify_checksums: true,
            default_conflict: ConflictAction::Ask,
            preserve_mtime: true,
            transfer_log: None,
            download_limit: 0,
            upload_limit: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobState {
    Queued,
    Scanning,
    Connecting,
    Running,
    WaitingForAnswer,
    Done,
    Skipped,
    Failed,
    Cancelled,
}

impl JobState {
    pub fn is_finished(&self) -> bool {
        matches!(self, JobState::Done | JobState::Skipped | JobState::Failed | JobState::Cancelled)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Verification {
    #[default]
    NotChecked,
    SizeOnly,
    Checksum(HashKind),
}

#[derive(Clone, Debug)]
pub struct JobView {
    pub id: JobId,
    pub parent: Option<JobId>,
    pub site_name: String,
    pub direction: Direction,
    pub local: PathBuf,
    pub remote: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub transferred: u64,
    pub resumed_from: u64,
    pub state: JobState,
    pub speed_bps: f64,
    pub eta_secs: Option<u64>,
    pub attempts: u32,
    pub error: Option<String>,
    pub verification: Verification,
    pub checking: Option<HashKind>,
    pub started: Option<SystemTime>,
    pub finished: Option<SystemTime>,
}

#[derive(Clone, Debug, Default)]
pub struct QueueSnapshot {
    pub version: u64,
    pub queued: Vec<JobView>,
    pub failed: Vec<JobView>,
    pub successful: Vec<JobView>,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub speed_bps: f64,
    pub conflict: Option<ConflictPrompt>,
    pub queued_count: usize,
    pub failed_count: usize,
    pub successful_count: usize,
    pub running_count: usize,
}

#[derive(Clone, Debug)]
pub struct ConflictPrompt {
    pub id: u64,
    pub job: JobId,
    pub direction: Direction,
    pub source_path: String,
    pub target_path: String,
    pub source_size: Option<u64>,
    pub source_modified: Option<i64>,
    pub target_size: u64,
    pub target_modified: Option<i64>,
    pub resume_possible: bool,
}

#[derive(Clone, Debug)]
pub struct ConflictAnswer {
    pub action: ConflictAction,
    pub rename_to: Option<String>,
    pub apply_to_all: bool,
}
