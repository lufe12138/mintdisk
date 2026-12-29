pub mod deleter;
pub mod error;
pub mod guard;

pub use deleter::{
    DeleteBatchReport, DeleteItemOutcome, DeleteRequest, DeleteStatus, SafeDeleter,
};
pub use error::SafetyViolation;
pub use guard::{GuardContext, PathGuard, is_symlink_or_reparse};
