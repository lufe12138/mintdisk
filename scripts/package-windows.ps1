<#
.SYNOPSIS
    MintDisk Windows 正式发版打包脚本（生成 Inno Setup 图形安装向导 + 绿色便携 ZIP + SHA-256 校验清单）。
.DESCRIPTION
    1. 校验 installer/mintdisk.iss 保留 UTF-8 BOM (0xEF 0xBB 0xBF) 红线；
    2. 编译 target/release/mintdisk.exe（可传 -SkipBuild 复用已编译产物）；
    3. 打包 MintDisk-<version>-windows-x64-portable.zip；
    4. 调用 Inno Setup 6 (ISCC.exe) 生成 MintDisk-<version>-windows-x64-setup.exe；
    5. 输出标准 SHA-256 校验文件 MintDisk-<version>-windows-x64.sha256.txt。
#>

[CmdletBinding()]
param(
    [string]$Version = "",
    [switch]$SkipBuild,
    [string]$OutDir = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$CargoTomlPath = Join-Path $RepoRoot "Cargo.toml"
$IssPath = Join-Path $RepoRoot "installer\mintdisk.iss"

# 1. 解析版本号（若未显式传入则自动读取根 Cargo.toml）
if ([string]::IsNullOrWhiteSpace($Version)) {
    $CargoContent = Get-Content -Path $CargoTomlPath -Raw -Encoding UTF8
    if ($CargoContent -match '(?m)^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "无法从 Cargo.toml 解析 [workspace.package].version"
    }
}
$Version = $Version.Trim().TrimStart('v', 'V')
if ([string]::IsNullOrWhiteSpace($Version)) {
    throw "版本号为空，请传入合法版本号（例如 1.0.0）"
}

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $RepoRoot "dist\windows"
}
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$ResolvedOutDir = (Resolve-Path $OutDir).Path

Write-Host "==> MintDisk Windows Packaging (v$Version)" -ForegroundColor Cyan

# 2. 强校验 installer/mintdisk.iss UTF-8 BOM (ef bb bf)
if (-not (Test-Path $IssPath)) {
    throw "找不到安装器脚本: $IssPath"
}
$IssHeader = [System.IO.File]::ReadAllBytes($IssPath)
if ($IssHeader.Length -lt 3 -or $IssHeader[0] -ne 0xEF -or $IssHeader[1] -ne 0xBB -or $IssHeader[2] -ne 0xBF) {
    throw "安全红线拦截: installer/mintdisk.iss 缺少 UTF-8 BOM (0xEF 0xBB 0xBF)！"
}
Write-Host "    [OK] installer/mintdisk.iss UTF-8 BOM verified (ef bb bf)"

# 3. 编译 Release 二进制
if (-not $SkipBuild) {
    Write-Host "==> Building release binary (cargo build --release --locked -p mintdisk)..."
    Push-Location $RepoRoot
    try {
        & cargo build --release --locked -p mintdisk
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build 失败，退出码: $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$BinaryPath = Join-Path $RepoRoot "target\release\mintdisk.exe"
if (-not (Test-Path $BinaryPath)) {
    throw "找不到编译后的二进制文件: $BinaryPath"
}

# 4. 生成绿色便携版 ZIP
$PortableZipName = "MintDisk-$Version-windows-x64-portable.zip"
$PortableZipPath = Join-Path $ResolvedOutDir $PortableZipName
$StageDir = Join-Path $ResolvedOutDir "_portable_stage"
if (Test-Path $StageDir) {
    Remove-Item -Path $StageDir -Recurse -Force
}
New-Item -ItemType Directory -Path $StageDir -Force | Out-Null
try {
    Copy-Item -Path $BinaryPath -Destination (Join-Path $StageDir "mintdisk.exe") -Force
    Copy-Item -Path (Join-Path $RepoRoot "LICENSE") -Destination (Join-Path $StageDir "LICENSE") -Force
    Copy-Item -Path (Join-Path $RepoRoot "README.md") -Destination (Join-Path $StageDir "README.md") -Force

    if (Test-Path $PortableZipPath) {
        Remove-Item -Path $PortableZipPath -Force
    }
    Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $PortableZipPath -CompressionLevel Optimal
    Write-Host "    [OK] Portable ZIP created: $PortableZipPath"
} finally {
    if (Test-Path $StageDir) {
        Remove-Item -Path $StageDir -Recurse -Force
    }
}

# 5. 查找 Inno Setup 6 编译器 (ISCC.exe) 并生成图形安装向导
$IsccCandidates = @()
if (-not [string]::IsNullOrWhiteSpace($env:INNO_SETUP_ISCC)) {
    $IsccCandidates += $env:INNO_SETUP_ISCC
}
$IsccCmd = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
if ($null -ne $IsccCmd) {
    $IsccCandidates += $IsccCmd.Source
}
$IsccCandidates += @(
    "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
    "C:\Program Files\Inno Setup 6\ISCC.exe"
)

$IsccPath = $null
foreach ($Candidate in $IsccCandidates) {
    if (-not [string]::IsNullOrWhiteSpace($Candidate) -and (Test-Path $Candidate)) {
        $IsccPath = $Candidate
        break
    }
}
if ($null -eq $IsccPath) {
    throw "未找到 Inno Setup 6 编译器 (ISCC.exe)。请先安装 Inno Setup 6 或设置环境变量 INNO_SETUP_ISCC。"
}

Write-Host "==> Compiling Inno Setup installer via $IsccPath..."
& $IsccPath "/DMyAppVersion=$Version" "/DMyBinaryPath=$BinaryPath" "/DMyOutputDir=$ResolvedOutDir" $IssPath
if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe 编译安装器失败，退出码: $LASTEXITCODE"
}

$SetupExeName = "MintDisk-$Version-windows-x64-setup.exe"
$SetupExePath = Join-Path $ResolvedOutDir $SetupExeName
if (-not (Test-Path $SetupExePath)) {
    throw "未生成预期的安装向导文件: $SetupExePath"
}
Write-Host "    [OK] Setup EXE created: $SetupExePath"

# 6. 生成标准 SHA-256 校验文件
$ShaFilePath = Join-Path $ResolvedOutDir "MintDisk-$Version-windows-x64.sha256.txt"
$HashLines = @()
foreach ($Artifact in @($SetupExePath, $PortableZipPath)) {
    $Hash = (Get-FileHash -Path $Artifact -Algorithm SHA256).Hash.ToLowerInvariant()
    $Name = [System.IO.Path]::GetFileName($Artifact)
    $HashLines += "$Hash  $Name"
}
[System.IO.File]::WriteAllLines($ShaFilePath, $HashLines, (New-Object System.Text.UTF8Encoding($false)))

Write-Host "==> Windows packaging completed successfully:" -ForegroundColor Green
Get-Content -Path $ShaFilePath | ForEach-Object { Write-Host "    $_" }
