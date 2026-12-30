#!/usr/bin/env python3
"""
MintDisk 发版清单生成器：
根据双端打包产物自动生成 `SHA256SUMS.txt` 与与 `crates/mintdisk-updater` 严格对齐的 `latest.json`。
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
from pathlib import Path
import sys


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest().lower()


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Generate SHA256SUMS.txt and latest.json for MintDisk GitHub Releases."
    )
    parser.add_argument("--version", required=True, help="Release semver without leading v (e.g. 1.0.0)")
    parser.add_argument("--tag", required=True, help="Git tag name (e.g. v1.0.0)")
    parser.add_argument("--repo", required=True, help="GitHub owner/repo (e.g. lufe12138/mintdisk)")
    parser.add_argument("--assets-dir", required=True, help="Directory containing built release assets")
    parser.add_argument("--notes", default="", help="Optional release notes summary for latest.json")
    args = parser.parse_args()

    version = args.version.strip().lstrip("vV")
    tag = args.tag.strip()
    repo = args.repo.strip()
    assets_dir = Path(args.assets_dir).resolve()

    if not assets_dir.is_dir():
        print(f"ERROR: assets directory does not exist: {assets_dir}", file=sys.stderr)
        return 1

    # 按目标平台定位正式安装包（分别用于 macOS 与 Windows 的按需安全更新）
    macos_dmg = assets_dir / f"MintDisk-{version}-macos-arm64.dmg"
    macos_zip = assets_dir / f"MintDisk-{version}-macos-arm64.zip"
    win_setup = assets_dir / f"MintDisk-{version}-windows-x64-setup.exe"
    win_portable = assets_dir / f"MintDisk-{version}-windows-x64-portable.zip"

    required_installers = [
        ("macos-aarch64", macos_dmg),
        ("windows-x86_64", win_setup),
    ]

    targets: dict[str, dict[str, object]] = {}
    for target_key, asset_path in required_installers:
        if not asset_path.is_file():
            print(f"ERROR: missing required installer for {target_key}: {asset_path}", file=sys.stderr)
            return 1
        targets[target_key] = {
            "url": f"https://github.com/{repo}/releases/download/{tag}/{asset_path.name}",
            "sha256": sha256_file(asset_path),
            "size_bytes": asset_path.stat().st_size,
            "filename": asset_path.name,
        }

    # 为所有存在的发行包写入统一 SHA256SUMS.txt
    sum_files = [p for p in [macos_dmg, macos_zip, win_setup, win_portable] if p.is_file()]
    sum_lines = [f"{sha256_file(p)}  {p.name}" for p in sum_files]
    sums_path = assets_dir / "SHA256SUMS.txt"
    sums_path.write_text("\n".join(sum_lines) + "\n", encoding="utf-8")

    notes = args.notes.strip() or (
        f"MintDisk v{version} 正式版本：包含 macOS (.dmg) 与 Windows (Setup .exe) 原生安装包，"
        "所有更新包均强制通过 HTTPS + SHA-256 强校验。"
    )

    manifest = {
        "version": version,
        "published_at": dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "release_url": f"https://github.com/{repo}/releases/tag/{tag}",
        "notes": notes,
        "targets": targets,
    }

    manifest_path = assets_dir / "latest.json"
    manifest_path.write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )

    print(f"[OK] Wrote {sums_path}")
    print(f"[OK] Wrote {manifest_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
