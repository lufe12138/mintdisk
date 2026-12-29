use std::path::PathBuf;
use thiserror::Error;

/// `PathGuard` 安全闸门拦截原因。
/// 任一规则触发都会在落刀前直接中止，严禁绕过。
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum SafetyViolation {
    #[error("路径不是有效的绝对路径，已拒绝执行")]
    NotAbsolute,
    #[error("路径包含父级目录穿越片段（..），已拒绝执行")]
    ContainsParentTraversal,
    #[error("路径包含非法空字符（NUL），已拒绝执行")]
    ContainsNulByte,
    #[error("禁止操作文件系统根目录或共享根目录")]
    ProtectedRoot,
    #[error("禁止操作用户主目录本身")]
    ProtectedHomeDirectory,
    #[error("禁止删除用户标准个人根目录本身（如桌面、文档、下载等）")]
    ProtectedPersonalDirectory,
    #[error("命中受保护的代码仓库或敏感凭据目录（.git/.ssh/.gnupg/.aws/.kube）")]
    ProtectedCredentialOrVcsPath,
    #[error("禁止删除 MintDisk 自身的数据与配置目录")]
    ProtectedAppDataDirectory,
    #[error("命中系统核心受保护目录: {0}")]
    ProtectedSystemDirectory(String),
    #[error("命中用户自定义保护白名单")]
    UserWhitelisted,
    #[error("目标本身是符号链接、目录联接（Junction）或重解析点，禁止穿越操作")]
    TargetIsSymlinkOrReparsePoint,
    #[error("目标祖先路径包含符号链接或重解析点（{ancestor}），禁止穿越操作")]
    AncestorIsSymlinkOrReparsePoint { ancestor: PathBuf },
    #[error("目标跨越了不同磁盘卷/挂载点边界，已安全拦截")]
    CrossVolumeBoundary,
    #[error("无法读取路径元数据，按防误删红线拒绝执行: {0}")]
    MetadataUnavailable(String),
}
