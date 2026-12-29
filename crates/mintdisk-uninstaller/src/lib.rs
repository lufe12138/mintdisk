pub mod matcher;
pub mod model;
pub mod scanner;

pub use model::{
    AppEntry, AppInspectReport, AppListReport, MatchConfidence, ResidualItem, ResidualKind,
    SkippedResidual,
};
pub use scanner::{inspect_app_residuals, launch_native_uninstaller, list_installed_apps};
