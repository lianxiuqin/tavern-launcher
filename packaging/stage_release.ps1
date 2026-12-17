param(
    [Parameter(Mandatory = $false)]
    [string]$Version = "0.1.0-dev.1",

    [Parameter(Mandatory = $false)]
    [int]$VersionCode = 1,

    [Parameter(Mandatory = $false)]
    [string]$BuildDir = "",

    [Parameter(Mandatory = $false)]
    [string]$ReleaseOutDir = (Join-Path $env:LOCALAPPDATA "TavernLauncher\evidence\release-staging\0.1.0-dev.1"),

    [Parameter(Mandatory = $false)]
    [string]$ReplayRoot = (Join-Path $env:LOCALAPPDATA "TavernLauncher\replay")
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$launcherRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$workspaceRoot = (Resolve-Path (Join-Path $launcherRoot "..")).Path
$stRepo = Join-Path $workspaceRoot "resources\sillytavern"

$pubDir = Join-Path $ReleaseOutDir "public"
$privDir = Join-Path $ReleaseOutDir "private-evidence"
if (Test-Path -LiteralPath $ReleaseOutDir) { Remove-Item -Recurse -Force $ReleaseOutDir }
New-Item -ItemType Directory -Force -Path $pubDir, $privDir | Out-Null

function Write-Utf8NoBom([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, $Text, (New-Object System.Text.UTF8Encoding($false)))
}

if (-not $BuildDir) {
    $BuildDir = Join-Path $privDir "core-build"
    powershell -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "build.ps1") -OutDir $BuildDir
    if ($LASTEXITCODE -ne 0) { throw "Core build failed" }
}
$BuildDir = (Resolve-Path $BuildDir).Path

Write-Host "=== [1/5] Package Windows setup.exe & Full Android ARM64 Dev APK ==="
$s14Work = Join-Path $privDir "s14-work"
$ephemeralKs = Join-Path $privDir "dev-ephemeral-signing.p12"
powershell -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "build_s14_packages.ps1") `
    -BuildDir $BuildDir -OutDir $s14Work -AppVersion $Version -VersionCode $VersionCode `
    -InstallerBaseName "setup" -DevKeystorePath $ephemeralKs -ReplayRoot $ReplayRoot
if ($LASTEXITCODE -ne 0) { throw "S14 packaging failed" }

Copy-Item -Force (Join-Path $s14Work "setup.exe") (Join-Path $pubDir "setup.exe")
$apkFileName = "TavernLauncher-$Version-dev-arm64.apk"
Copy-Item -Force (Join-Path $s14Work $apkFileName) (Join-Path $pubDir $apkFileName)

Write-Host "=== [2/5] Pack & Ed25519-Sign Stock ST 1.19.1 Bundles (Windows x64 & Android ARM64) ==="
$cliExe = Join-Path $BuildDir "windows-x64\tavern-cli.exe"
$kpFile = Join-Path $privDir "dev-manifest-keypair.json"
$kpInfo = (& $cliExe keygen "dev-rc-key-1" $kpFile | ConvertFrom-Json).data

$stWork = Join-Path $privDir "st-bundles"
New-Item -ItemType Directory -Force -Path $stWork | Out-Null
& python (Join-Path $PSScriptRoot "pack_st_bundle.py") --stock-dir (Join-Path $ReplayRoot "stock") --out-dir $stWork --build-number 1 --key-id $kpInfo.key_id
if ($LASTEXITCODE -ne 0) { throw "pack_st_bundle.py failed" }

foreach ($plat in @("win-x64", "android-arm64")) {
    $zipName = "st-1.19.1-$plat-b1.zip"
    $mfName = "st-1.19.1-$plat-b1.manifest.json"
    $sigName = "st-1.19.1-$plat-b1.signed.json"
    Copy-Item -Force (Join-Path $stWork $zipName) (Join-Path $pubDir $zipName)
    & $cliExe sign-manifest (Join-Path $stWork $mfName) $kpFile (Join-Path $pubDir $sigName) | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "sign-manifest failed for $plat" }
}

Write-Host "=== [3/5] Bundle Licenses & User Guide ==="
Copy-Item -Force (Join-Path $launcherRoot "docs\USER_GUIDE_ZH_CN.md") (Join-Path $pubDir "user-guide-zh-CN.md")
$licWork = Join-Path $privDir "licenses-stage"
New-Item -ItemType Directory -Force -Path $licWork | Out-Null
Copy-Item -Force (Join-Path $launcherRoot "LICENSE") (Join-Path $licWork "TAVERN_LAUNCHER_MIT_LICENSE.txt")
if (Test-Path -LiteralPath (Join-Path $stRepo "LICENSE")) {
    Copy-Item -Force (Join-Path $stRepo "LICENSE") (Join-Path $licWork "SILLYTAVERN_AGPL3_LICENSE.txt")
}
if (Test-Path -LiteralPath (Join-Path $workspaceRoot "tools\launcher-replay\android\runtime-lock.json")) {
    Copy-Item -Force (Join-Path $workspaceRoot "tools\launcher-replay\android\runtime-lock.json") (Join-Path $licWork "ANDROID_RUNTIME_LOCK.json")
}
$licZip = Join-Path $pubDir "LICENSES.zip"
[System.IO.Compression.ZipFile]::CreateFromDirectory($licWork, $licZip)

Write-Host "=== [4/5] Generate release.json, Release Notes & SHA256SUMS (excluding self) ==="
$launcherCommit = (git -C $launcherRoot rev-parse HEAD).Trim()
$stCommit = (git -C $stRepo rev-parse HEAD).Trim()

$publicFiles = Get-ChildItem -LiteralPath $pubDir -File | Sort-Object Name
$assetRecords = foreach ($f in $publicFiles) {
    [ordered]@{
        name   = $f.Name
        bytes  = $f.Length
        sha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $f.FullName).Hash.ToLowerInvariant()
    }
}

$releaseIndex = [ordered]@{
    format_version = 1
    channel = "local-dev-candidate"
    version = $Version
    android_version_code = $VersionCode
    launcher_commit = $launcherCommit
    sillytavern_version = "1.19.1"
    sillytavern_commit = $stCommit
    fixed_node_version = "24.24.0"
    signing_status = "DEV_EPHEMERAL_ONLY_NOT_FOR_PUBLIC_RELEASE"
    public_key_id = $kpInfo.key_id
    public_key_base64 = $kpInfo.public_key_base64
    assets = $assetRecords
}
$releaseJsonPath = Join-Path $pubDir "release.json"
Write-Utf8NoBom $releaseJsonPath ($releaseIndex | ConvertTo-Json -Depth 6)

# SHA256SUMS covers all frozen public assets INCLUDING release.json and EXCLUDING SHA256SUMS itself
$allFrozen = Get-ChildItem -LiteralPath $pubDir -File | Where-Object { $_.Name -ne "SHA256SUMS" } | Sort-Object Name
$shaLines = foreach ($f in $allFrozen) {
    $h = (Get-FileHash -Algorithm SHA256 -LiteralPath $f.FullName).Hash.ToLowerInvariant()
    "$h  $($f.Name)"
}
Write-Utf8NoBom (Join-Path $pubDir "SHA256SUMS") (($shaLines -join "`n") + "`n")

$notes = @"
# Tavern Launcher $Version（本地候选预演包 · 非正式公开发行）

- **状态**：本地开发候选演练（使用临时开发密钥签名，**不可直接对外发布**；正式发行前须在 S15 切换为正式签名凭据与正式应用标识）。
- **适用平台**：Windows 11 x64 (`setup.exe`) · Android 10+ ARM64 (`$apkFileName`)
- **内置固定运行时**：Node.js `24.24.0`（升级启动器不改变 Node 版本）
- **支持应用**：仅原版 SillyTavern `1.19.1`（上游固定提交 ``$stCommit``，AGPL-3.0）
- **启动器提交**：``$launcherCommit``（自有代码 MIT 许可）

## 校验方式
请先核验 `SHA256SUMS` 与签名清单后再安装。使用步骤与备份恢复见 `user-guide-zh-CN.md`。
"@
Write-Utf8NoBom (Join-Path $ReleaseOutDir "release-notes.md") $notes

Write-Host "=== [5/5] Write Private Build Record (Strict Public Hygiene Audit) ==="
$pubNames = @(Get-ChildItem -LiteralPath $pubDir -File | ForEach-Object { $_.Name })
foreach ($forbidden in @("probe.p12", "tavern-replay.apk", "dev-manifest-keypair.json", "dev-ephemeral-signing.p12")) {
    if ($pubNames -contains $forbidden) { throw "HYGIENE VIOLATION: $forbidden found in public/!" }
}

$buildRec = [ordered]@{
    timestamp = (Get-Date -Format "o")
    version = $Version
    launcher_commit = $launcherCommit
    sillytavern_commit = $stCommit
    fixed_node_version = "24.24.0"
    public_asset_count = $pubNames.Count
    public_assets = $pubNames
    hygiene_audit = "PASS"
    signing_note = "Ephemeral dev-only keys kept strictly inside private-evidence/; production keys UNSET per RELEASE_REGISTRY.md"
}
Write-Utf8NoBom (Join-Path $privDir "build-record.json") ($buildRec | ConvertTo-Json -Depth 6)
Write-Host "Release Staging COMPLETE: $ReleaseOutDir (public assets: $($pubNames.Count))"
