pub mod cancel;
pub mod config;
pub mod logging;
pub mod model;
pub mod redact;

pub use cancel::ScanCancelToken;
pub use config::{AppConfig, AppPaths, ConfigError, ThemeMode, Whitelist, strip_verbatim_prefix};
pub use logging::{
    AppLogger, LogLevel, OperationAuditEntry, OperationAuditLog, OperationStatus,
    build_diagnostic_report,
};
pub use model::{
    CleanCandidate, CleanModule, DeleteMode, DiskVolumeInfo, PhysicalSizeInfo, PlatformAppRecord,
    PlatformTrash, RawCpuTicks, RawMemorySample, RawNetSample, RawProcessSample, RawSystemSample,
    RiskLevel, SystemHardwareInfo, TrashError,
};
pub use redact::{redact_path, redact_text};
