use crate::model::{UPDATE_COOLDOWN_SECS, UpdateError};
use semver::Version;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// 允许的官方发布主机白名单（仅允许 HTTPS 访问 GitHub Releases 官方下载链路）。
const ALLOWED_RELEASE_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "raw.githubusercontent.com",
];

/// 判断本次启动是否需要执行自动按需检查更新（强制遵守 24 小时冷却，关闭开关则绝不联网）。
pub fn should_auto_check(
    check_updates_on_launch: bool,
    last_check_epoch: Option<i64>,
    now_epoch: i64,
) -> bool {
    if !check_updates_on_launch {
        return false;
    }
    let Some(last) = last_check_epoch else {
        return true;
    };
    if now_epoch < last {
        // 系统时钟大幅回拨时保守放行一次，避免永久卡死检查
        return last.saturating_sub(now_epoch) >= UPDATE_COOLDOWN_SECS;
    }
    now_epoch.saturating_sub(last) >= UPDATE_COOLDOWN_SECS
}

/// 比较远程版本号是否严格高于当前版本号（遵循 SemVer，兼容可选 `v` 前缀）。
pub fn is_newer_version(current: &str, latest: &str) -> Result<bool, UpdateError> {
    let cur_v = parse_semver(current)?;
    let lat_v = parse_semver(latest)?;
    Ok(lat_v > cur_v)
}

pub fn parse_semver(raw: &str) -> Result<Version, UpdateError> {
    let clean = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    Version::parse(clean).map_err(|_| UpdateError::InvalidVersion(raw.to_string()))
}

/// 校验更新清单与安装包下载地址必须为受信任主机的 HTTPS 链接。
pub fn validate_https_release_url(raw: &str) -> Result<(), UpdateError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err(UpdateError::InsecureUrl(raw.to_string()));
    }
    let Some(after_scheme) = trimmed.strip_prefix("https://") else {
        return Err(UpdateError::InsecureUrl(raw.to_string()));
    };
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains(':') {
        return Err(UpdateError::InsecureUrl(raw.to_string()));
    }
    let host_low = authority.to_ascii_lowercase();
    if !ALLOWED_RELEASE_HOSTS.iter().any(|&h| h == host_low) {
        return Err(UpdateError::InsecureUrl(raw.to_string()));
    }
    Ok(())
}

/// 校验 SHA-256 摘要必须是精确 64 位十六进制字符，返回小写规范串。
pub fn validate_sha256_hex(raw: &str) -> Result<String, UpdateError> {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.len() != 64 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UpdateError::InvalidChecksum(raw.to_string()));
    }
    Ok(clean)
}

/// 严格清洗安装包文件名：只允许单段安全文件名且后缀限定 `.dmg` / `.exe` / `.zip`，杜绝路径穿越。
pub fn sanitize_installer_filename(raw: &str) -> Result<String, UpdateError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.starts_with('.')
    {
        return Err(UpdateError::InvalidFilename(raw.to_string()));
    }
    let valid_chars = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    if !valid_chars {
        return Err(UpdateError::InvalidFilename(raw.to_string()));
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.ends_with(".dmg") && !lower.ends_with(".exe") && !lower.ends_with(".zip") {
        return Err(UpdateError::InvalidFilename(raw.to_string()));
    }
    Ok(trimmed.to_string())
}

/// 流式计算任意本地文件的 SHA-256 小写十六进制摘要。
pub fn compute_file_sha256(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(encode_hex_lower(&hasher.finalize()))
}

/// 强校验本地文件 SHA-256 摘要，不匹配返回 `ChecksumMismatch`。
pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<String, UpdateError> {
    let expected = validate_sha256_hex(expected_hex)?;
    let actual = compute_file_sha256(path)?;
    if actual != expected {
        return Err(UpdateError::ChecksumMismatch { expected, actual });
    }
    Ok(actual)
}

pub fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
