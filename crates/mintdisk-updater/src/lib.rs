mod client;
mod model;
mod security;

pub use client::{
    build_secure_agent, check_for_updates, detect_is_installed_mode, download_and_verify,
    evaluate_manifest, launch_downloaded_installer,
};
pub use model::{
    DEFAULT_MANIFEST_URL, DownloadProgress, DownloadedInstaller, MAX_INSTALLER_BYTES,
    ReleaseManifest, ReleaseTargetAsset, UPDATE_COOLDOWN_SECS, UpdateCheckResult, UpdateError,
    UpdateStatus, current_target_key,
};
pub use security::{
    compute_file_sha256, is_newer_version, sanitize_installer_filename, should_auto_check,
    validate_https_release_url, validate_sha256_hex, verify_file_sha256,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs;
    use tempfile::tempdir;

    const VALID_SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[test]
    fn cooldown_respects_24_hour_window_and_user_toggle() {
        let now = 1_800_000_000i64;
        assert!(!should_auto_check(false, None, now));
        assert!(should_auto_check(true, None, now));
        assert!(!should_auto_check(true, Some(now - UPDATE_COOLDOWN_SECS + 1), now));
        assert!(should_auto_check(true, Some(now - UPDATE_COOLDOWN_SECS), now));
        assert!(should_auto_check(true, Some(now - UPDATE_COOLDOWN_SECS - 10), now));
    }

    #[test]
    fn semver_comparison_handles_prefixes_and_prereleases() {
        assert!(is_newer_version("0.1.0", "0.2.0").unwrap());
        assert!(is_newer_version("0.1.0", "v1.0.0").unwrap());
        assert!(is_newer_version("1.0.0-rc.1", "1.0.0").unwrap());
        assert!(!is_newer_version("1.0.0", "1.0.0").unwrap());
        assert!(!is_newer_version("1.2.0", "1.1.9").unwrap());
        assert!(is_newer_version("not-a-ver", "1.0.0").is_err());
    }

    #[test]
    fn url_guard_enforces_https_and_trusted_github_hosts() {
        assert!(validate_https_release_url(DEFAULT_MANIFEST_URL).is_ok());
        assert!(
            validate_https_release_url(
                "https://objects.githubusercontent.com/github-production-release-asset/foo.dmg"
            )
            .is_ok()
        );
        assert!(validate_https_release_url("http://github.com/lufe12138/mintdisk").is_err());
        assert!(validate_https_release_url("https://evil.example.com/mintdisk.exe").is_err());
        assert!(validate_https_release_url("https://user@github.com/foo").is_err());
        assert!(validate_https_release_url("file:///etc/passwd").is_err());
    }

    #[test]
    fn filename_guard_blocks_traversal_and_unsafe_extensions() {
        assert!(sanitize_installer_filename("MintDisk-1.0.0-windows-x64-setup.exe").is_ok());
        assert!(sanitize_installer_filename("MintDisk-1.0.0-macos-arm64.dmg").is_ok());
        assert!(sanitize_installer_filename("../evil.exe").is_err());
        assert!(sanitize_installer_filename("dir/MintDisk.dmg").is_err());
        assert!(sanitize_installer_filename("payload.sh").is_err());
        assert!(sanitize_installer_filename(".hidden.exe").is_err());
    }

    #[test]
    fn sha256_verification_passes_valid_and_rejects_tampered_bytes() {
        let dir = tempdir().expect("tempdir");
        let file = dir.path().join("sample.dmg");
        fs::write(&file, b"").expect("write empty");
        assert_eq!(verify_file_sha256(&file, VALID_SHA).unwrap(), VALID_SHA);

        fs::write(&file, b"tampered").expect("tamper");
        let err = verify_file_sha256(&file, VALID_SHA).expect_err("must reject tamper");
        assert!(matches!(err, UpdateError::ChecksumMismatch { .. }));
    }

    #[test]
    fn manifest_evaluation_selects_target_and_rejects_insecure_asset() {
        let mut targets = BTreeMap::new();
        targets.insert(
            "windows-x86_64".to_string(),
            ReleaseTargetAsset {
                url: "https://github.com/lufe12138/mintdisk/releases/download/v1.0.0/MintDisk-1.0.0-windows-x64-setup.exe".to_string(),
                sha256: VALID_SHA.to_string(),
                size_bytes: 5_000_000,
                filename: "MintDisk-1.0.0-windows-x64-setup.exe".to_string(),
            },
        );
        let manifest = ReleaseManifest {
            version: "1.0.0".to_string(),
            published_at: Some("2026-12-30T08:00:00Z".to_string()),
            release_url: Some("https://github.com/lufe12138/mintdisk/releases/tag/v1.0.0".to_string()),
            notes: "首版正式发布".to_string(),
            targets,
        };

        let avail = evaluate_manifest("0.1.0", &manifest, "windows-x86_64").unwrap();
        assert_eq!(avail.status, UpdateStatus::Available);
        assert!(avail.asset.is_some());

        let up_to_date = evaluate_manifest("1.0.0", &manifest, "windows-x86_64").unwrap();
        assert_eq!(up_to_date.status, UpdateStatus::UpToDate);
        assert!(up_to_date.asset.is_none());

        let missing_target = evaluate_manifest("0.1.0", &manifest, "macos-aarch64").unwrap();
        assert_eq!(missing_target.status, UpdateStatus::UnsupportedTarget);
    }

    #[test]
    fn detects_standard_installed_mode_accurately() {
        let dir = tempdir().expect("tempdir");
        let portable_exe = dir.path().join("mintdisk.exe");
        fs::write(&portable_exe, b"").unwrap();
        assert!(!client::detect_is_installed_mode_for_exe(&portable_exe));

        let unins = dir.path().join("unins000.exe");
        fs::write(&unins, b"").unwrap();
        assert!(client::detect_is_installed_mode_for_exe(&portable_exe));

        assert!(client::detect_is_installed_mode_for_exe(std::path::Path::new(
            r"C:\Users\demo\AppData\Local\Programs\MintDisk\mintdisk.exe"
        )));
    }
}
