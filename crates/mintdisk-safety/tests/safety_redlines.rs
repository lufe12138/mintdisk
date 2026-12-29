use mintdisk_core::{
    AppLogger, AppPaths, CleanModule, DeleteMode, OperationAuditLog, PlatformTrash,
    ScanCancelToken, TrashError, Whitelist,
};
use mintdisk_safety::{
    DeleteRequest, DeleteStatus, GuardContext, PathGuard, SafeDeleter, SafetyViolation,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tempfile::tempdir;

/// 测试专用内存回收站：将文件移动到临时隔离目录而非真实系统废纸篓，
/// 既验证真实文件转移行为，又不污染开发者本机废纸篓。
#[derive(Clone)]
struct IsolatedTrash {
    bin_dir: PathBuf,
    moved: Arc<Mutex<Vec<PathBuf>>>,
}

impl IsolatedTrash {
    fn new(bin_dir: PathBuf) -> Self {
        fs::create_dir_all(&bin_dir).expect("create isolated trash dir");
        Self {
            bin_dir,
            moved: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl PlatformTrash for IsolatedTrash {
    fn move_to_trash(&self, path: &Path) -> Result<(), TrashError> {
        let name = path
            .file_name()
            .ok_or_else(|| TrashError::Failed("missing file name".to_string()))?;
        let dest = self.bin_dir.join(name);
        fs::rename(path, &dest).map_err(|e| TrashError::Failed(e.to_string()))?;
        self.moved.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }
}

/// 模拟不支持回收站的卷（如网络盘或超大容量限制）。
struct UnsupportedVolumeTrash;

impl PlatformTrash for UnsupportedVolumeTrash {
    fn move_to_trash(&self, path: &Path) -> Result<(), TrashError> {
        Err(TrashError::UnsupportedRecycleBin(
            path.display().to_string(),
        ))
    }
}

fn make_test_context(base: &Path, whitelist: Whitelist) -> (AppPaths, GuardContext) {
    let fake_home = base.join("home");
    let app_paths = AppPaths::from_root(base.join("app_data"));
    fs::create_dir_all(&fake_home).expect("create fake home");
    app_paths.ensure_dirs().expect("create app dirs");

    let ctx = GuardContext {
        home_dir: Some(fake_home.clone()),
        app_data_dir: Some(app_paths.data_dir.clone()),
        whitelist,
        system_drive: if cfg!(windows) {
            Some(PathBuf::from(r"C:\"))
        } else {
            None
        },
        appdata_dir: if cfg!(windows) {
            Some(fake_home.join(r"AppData\Roaming"))
        } else {
            None
        },
        local_appdata_dir: if cfg!(windows) {
            Some(fake_home.join(r"AppData\Local"))
        } else {
            None
        },
        onedrive_dirs: if cfg!(windows) {
            vec![fake_home.join("OneDrive")]
        } else {
            Vec::new()
        },
    };
    (app_paths, ctx)
}

#[test]
fn redline_1_blocks_roots_traversal_home_personal_credentials_and_system_dirs() {
    let tmp = tempdir().expect("tempdir");
    let (_paths, ctx) = make_test_context(tmp.path(), Whitelist::new());
    let fake_home = ctx.home_dir.clone().unwrap();
    let guard = PathGuard::new(ctx);

    // 相对路径、空路径与父级目录穿越
    assert_eq!(
        guard.validate_path_rules(Path::new("")),
        Err(SafetyViolation::NotAbsolute)
    );
    assert_eq!(
        guard.validate_path_rules(Path::new("relative/cache")),
        Err(SafetyViolation::NotAbsolute)
    );
    assert_eq!(
        guard.validate_path_rules(&fake_home.join("Downloads/../Documents")),
        Err(SafetyViolation::ContainsParentTraversal)
    );

    // 根目录
    #[cfg(unix)]
    assert_eq!(
        guard.validate_path_rules(Path::new("/")),
        Err(SafetyViolation::ProtectedRoot)
    );
    #[cfg(windows)]
    assert_eq!(
        guard.validate_path_rules(Path::new(r"C:\")),
        Err(SafetyViolation::ProtectedRoot)
    );

    // 用户主目录本身与标准个人根目录本身
    assert_eq!(
        guard.validate_path_rules(&fake_home),
        Err(SafetyViolation::ProtectedHomeDirectory)
    );
    for personal in [
        "Desktop",
        "Documents",
        "Downloads",
        "Pictures",
        "Movies",
        "Videos",
        "Music",
    ] {
        assert_eq!(
            guard.validate_path_rules(&fake_home.join(personal)),
            Err(SafetyViolation::ProtectedPersonalDirectory),
            "personal root {personal} must be blocked"
        );
    }

    // 但 Downloads 目录下的具体旧安装包允许通过 PathGuard（由规则与用户勾选控制）
    let old_dmg = fake_home.join("Downloads").join("old-installer.dmg");
    assert_eq!(guard.validate_path_rules(&old_dmg), Ok(()));

    // .git / .ssh / .gnupg / .aws / .kube 目录本身及其子文件全部禁止
    for sensitive in [".git", ".ssh", ".gnupg", ".aws", ".kube"] {
        assert_eq!(
            guard.validate_path_rules(&fake_home.join("repo").join(sensitive)),
            Err(SafetyViolation::ProtectedCredentialOrVcsPath)
        );
        assert_eq!(
            guard.validate_path_rules(&fake_home.join("repo").join(sensitive).join("config")),
            Err(SafetyViolation::ProtectedCredentialOrVcsPath)
        );
    }

    // MintDisk 自身数据目录禁止删除
    assert_eq!(
        guard.validate_path_rules(&tmp.path().join("app_data").join("config.json")),
        Err(SafetyViolation::ProtectedAppDataDirectory)
    );

    // macOS 专属系统高危区校验
    #[cfg(target_os = "macos")]
    {
        for sys_path in [
            "/System/Library/CoreServices",
            "/usr/bin",
            "/private/var/db/something",
            "/var/db/something",
            "/Applications",
        ] {
            assert!(
                matches!(
                    guard.validate_path_rules(Path::new(sys_path)),
                    Err(SafetyViolation::ProtectedSystemDirectory(_))
                ),
                "macOS protected path {sys_path} must be blocked"
            );
        }
        assert!(matches!(
            guard.validate_path_rules(&fake_home.join("Library/Keychains/login.keychain-db")),
            Err(SafetyViolation::ProtectedSystemDirectory(_))
        ));
        assert!(matches!(
            guard.validate_path_rules(
                &fake_home.join("Library/Application Support/MobileSync/Backup")
            ),
            Err(SafetyViolation::ProtectedSystemDirectory(_))
        ));
    }

    // Windows 专属系统高危区校验
    #[cfg(target_os = "windows")]
    {
        for sys_path in [
            r"C:\Windows\System32",
            r"C:\Program Files\Common Files",
            r"C:\Program Files (x86)\Test",
            r"C:\ProgramData",
            r"C:\Users",
        ] {
            assert!(
                matches!(
                    guard.validate_path_rules(Path::new(sys_path)),
                    Err(SafetyViolation::ProtectedSystemDirectory(_))
                ),
                "Windows protected path {sys_path} must be blocked"
            );
        }
        assert!(matches!(
            guard.validate_path_rules(&fake_home.join(r"AppData\Roaming")),
            Err(SafetyViolation::ProtectedSystemDirectory(_))
        ));
        assert!(matches!(
            guard.validate_path_rules(
                &fake_home.join(r"AppData\Roaming\Microsoft\Protect\S-1-5")
            ),
            Err(SafetyViolation::ProtectedSystemDirectory(_))
        ));
        assert!(matches!(
            guard.validate_path_rules(&fake_home.join("OneDrive")),
            Err(SafetyViolation::ProtectedSystemDirectory(_))
        ));
    }
}

#[cfg(unix)]
#[test]
fn redline_2_blocks_symlinks_and_protects_sentinel_files() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir().expect("tempdir");
    let (paths, ctx) = make_test_context(tmp.path(), Whitelist::new());
    let fake_home = ctx.home_dir.clone().unwrap();

    // 在受保护的 Documents 内放置哨兵文件
    let docs_dir = fake_home.join("Documents");
    fs::create_dir_all(&docs_dir).expect("create docs");
    let sentinel = docs_dir.join("irreplaceable.txt");
    fs::write(&sentinel, b"DO NOT DELETE").expect("write sentinel");

    // 1) 目标本身是符号链接指向 Documents
    let workspace = fake_home.join("work");
    fs::create_dir_all(&workspace).expect("create work");
    let direct_link = workspace.join("target");
    symlink(&docs_dir, &direct_link).expect("create direct symlink");

    let trash = IsolatedTrash::new(tmp.path().join("trash_bin"));
    let deleter = SafeDeleter::new(
        PathGuard::new(ctx),
        trash.clone(),
        OperationAuditLog::from_paths(&paths),
        AppLogger::from_paths(&paths),
    );

    let outcome_direct = deleter.delete_one(&DeleteRequest {
        path: direct_link.clone(),
        module: CleanModule::Purge,
        mode: DeleteMode::Trash,
        expected_bytes: 0,
        scan_root: Some(workspace.clone()),
    });
    assert_eq!(outcome_direct.status, DeleteStatus::Blocked);
    assert!(sentinel.exists(), "sentinel file must remain intact");

    // 2) 祖先路径包含符号链接指向 Documents（试图借道删除内部文件）
    let via_ancestor = direct_link.join("irreplaceable.txt");
    let outcome_ancestor = deleter.delete_one(&DeleteRequest {
        path: via_ancestor,
        module: CleanModule::Purge,
        mode: DeleteMode::Permanent,
        expected_bytes: 0,
        scan_root: Some(workspace.clone()),
    });
    assert_eq!(outcome_ancestor.status, DeleteStatus::Blocked);
    assert!(sentinel.exists(), "sentinel file must remain intact");

    // 3) 即使永久删除一个合法缓存目录，其内部嵌有的指向 Documents 的符号链接也绝不被跟随
    let cache_dir = workspace.join("build_cache");
    fs::create_dir_all(&cache_dir).expect("create cache dir");
    fs::write(cache_dir.join("temp.o"), b"object").expect("write temp file");
    let inner_link = cache_dir.join("escape_link");
    symlink(&docs_dir, &inner_link).expect("create inner symlink");

    let outcome_perm = deleter.delete_one(&DeleteRequest {
        path: cache_dir.clone(),
        module: CleanModule::Purge,
        mode: DeleteMode::Permanent,
        expected_bytes: 0,
        scan_root: Some(workspace),
    });
    assert_eq!(outcome_perm.status, DeleteStatus::Deleted);
    assert!(!cache_dir.exists(), "cache dir itself should be removed");
    assert!(
        sentinel.exists(),
        "external sentinel pointed to by inner symlink MUST survive"
    );
}

#[test]
fn redline_3_whitelist_blocks_subpaths_and_records_audit_log() {
    let tmp = tempdir().expect("tempdir");
    let protected_project = tmp.path().join("home").join("projects").join("critical");
    let nested_target = protected_project.join("target");
    fs::create_dir_all(&nested_target).expect("create nested target");
    let artifact = nested_target.join("app.bin");
    fs::write(&artifact, b"compiled").expect("write artifact");

    let mut wl = Whitelist::new();
    wl.add(protected_project);
    let (paths, ctx) = make_test_context(tmp.path(), wl);

    let guard = PathGuard::new(ctx);
    assert_eq!(
        guard.validate_path_rules(&nested_target),
        Err(SafetyViolation::UserWhitelisted)
    );

    let trash = IsolatedTrash::new(tmp.path().join("trash_bin"));
    let audit = OperationAuditLog::from_paths(&paths);
    let deleter = SafeDeleter::new(
        guard,
        trash,
        audit.clone(),
        AppLogger::from_paths(&paths),
    );

    let outcome = deleter.delete_one(&DeleteRequest {
        path: nested_target.clone(),
        module: CleanModule::Purge,
        mode: DeleteMode::Trash,
        expected_bytes: 0,
        scan_root: None,
    });
    assert_eq!(outcome.status, DeleteStatus::Blocked);
    assert!(artifact.exists(), "whitelisted target must remain intact");

    let audit_lines = audit.read_recent(10).expect("read audit log");
    assert_eq!(audit_lines.len(), 1);
    assert!(audit_lines[0].contains("status=blocked"));
    assert!(audit_lines[0].contains("白名单"));
}

#[test]
fn redline_4_unsupported_recycle_bin_never_falls_back_to_permanent_delete() {
    let tmp = tempdir().expect("tempdir");
    let (paths, ctx) = make_test_context(tmp.path(), Whitelist::new());
    let sample = ctx.home_dir.as_ref().unwrap().join("Downloads").join("big.iso");
    fs::create_dir_all(sample.parent().unwrap()).expect("create Downloads");
    fs::write(&sample, b"important-installer").expect("write sample");

    let audit = OperationAuditLog::from_paths(&paths);
    let deleter = SafeDeleter::new(
        PathGuard::new(ctx),
        UnsupportedVolumeTrash,
        audit.clone(),
        AppLogger::from_paths(&paths),
    );

    let outcome = deleter.delete_one(&DeleteRequest {
        path: sample.clone(),
        module: CleanModule::Installer,
        mode: DeleteMode::Trash,
        expected_bytes: 0,
        scan_root: None,
    });

    assert_eq!(outcome.status, DeleteStatus::Failed);
    assert!(
        sample.exists(),
        "file must NEVER be permanently deleted when recycle bin is unavailable"
    );

    let lines = audit.read_recent(5).expect("read audit");
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains("status=failed"));
    assert!(lines[0].contains("未执行永久删除"));
}

#[test]
fn redline_5_batch_isolates_failures_writes_audit_and_honors_cancellation() {
    let tmp = tempdir().expect("tempdir");
    let (paths, ctx) = make_test_context(tmp.path(), Whitelist::new());
    let work = ctx.home_dir.as_ref().unwrap().join("work");
    fs::create_dir_all(&work).expect("create work");

    let ok_1 = work.join("cache_a.tmp");
    let missing = work.join("does_not_exist.tmp");
    let ok_2 = work.join("cache_b.tmp");
    let ok_3 = work.join("cache_c.tmp");
    fs::write(&ok_1, vec![1u8; 512]).expect("write ok_1");
    fs::write(&ok_2, vec![2u8; 1024]).expect("write ok_2");
    fs::write(&ok_3, vec![3u8; 256]).expect("write ok_3");

    let trash = IsolatedTrash::new(tmp.path().join("trash_bin"));
    let audit = OperationAuditLog::from_paths(&paths);
    let deleter = SafeDeleter::new(
        PathGuard::new(ctx),
        trash.clone(),
        audit.clone(),
        AppLogger::from_paths(&paths),
    );

    let requests = vec![
        DeleteRequest {
            path: ok_1.clone(),
            module: CleanModule::Cache,
            mode: DeleteMode::Trash,
            expected_bytes: 0,
            scan_root: Some(work.clone()),
        },
        DeleteRequest {
            path: missing.clone(),
            module: CleanModule::Cache,
            mode: DeleteMode::Trash,
            expected_bytes: 0,
            scan_root: Some(work.clone()),
        },
        DeleteRequest {
            path: ok_2.clone(),
            module: CleanModule::Cache,
            mode: DeleteMode::Trash,
            expected_bytes: 0,
            scan_root: Some(work.clone()),
        },
    ];

    let report = deleter.delete_batch(&requests, None);
    assert!(!report.cancelled);
    assert_eq!(report.succeeded, 2);
    assert_eq!(report.failed, 1);
    assert_eq!(report.blocked, 0);
    assert_eq!(report.reclaimed_bytes, 1536);
    assert!(!ok_1.exists());
    assert!(!ok_2.exists());
    assert_eq!(trash.moved.lock().unwrap().len(), 2);

    let audit_lines = audit.read_recent(10).expect("read audit");
    assert_eq!(audit_lines.len(), 3);
    assert!(audit_lines[0].contains("status=ok bytes=512"));
    assert!(audit_lines[1].contains("status=failed"));
    assert!(audit_lines[2].contains("status=ok bytes=1024"));

    // 取消令牌生效时立即停止后续删除
    let cancel = ScanCancelToken::new();
    cancel.cancel();
    let cancelled_report = deleter.delete_batch(
        &[DeleteRequest {
            path: ok_3.clone(),
            module: CleanModule::Cache,
            mode: DeleteMode::Trash,
            expected_bytes: 0,
            scan_root: Some(work),
        }],
        Some(&cancel),
    );
    assert!(cancelled_report.cancelled);
    assert_eq!(cancelled_report.succeeded, 0);
    assert!(ok_3.exists(), "cancelled item must not be touched");
}
