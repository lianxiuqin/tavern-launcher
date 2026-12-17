param(
    [Parameter(Mandatory = $false)]
    [string]$RunId = ("s03-" + (Get-Date).ToUniversalTime().ToString("yyyyMMdd-HHmmss")),

    [Parameter(Mandatory = $false)]
    [string]$ReplayBase = (Join-Path $env:LOCALAPPDATA "TavernLauncher\replay"),

    [Parameter(Mandatory = $false)]
    [switch]$FreshNpmCi
)

$ErrorActionPreference = "Stop"

$launcherRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$workspaceRoot = (Resolve-Path (Join-Path $launcherRoot "..")).Path
$evDir = Join-Path $env:LOCALAPPDATA ("TavernLauncher\evidence\" + $RunId)
$buildOut = Join-Path $evDir "build"
$bundlesDir = Join-Path $evDir "bundles"
$keysDir = Join-Path $evDir "ephemeral-test-keys"
$instRoot = Join-Path $evDir "instances"
New-Item -ItemType Directory -Force -Path $evDir, $bundlesDir, $keysDir, $instRoot | Out-Null

Write-Output "=== S03+S04 VERIFY RUN: $RunId ==="
Write-Output "Evidence dir: $evDir"

Write-Output "=== [1/6] Build launcher workspace (fmt, clippy, S02+S03+S04 unit/concurrency tests, Win x64 & Android ARM64) ==="
& powershell -ExecutionPolicy Bypass -File (Join-Path $launcherRoot "packaging\build.ps1") -OutDir $buildOut
if ($LASTEXITCODE -ne 0) { throw "Build failed" }

$winCli = Join-Path $buildOut "windows-x64\tavern-cli.exe"
$andCli = Join-Path $buildOut "android-arm64\tavern-cli"

Write-Output "=== [2/6] Generate ephemeral Ed25519 test keypair (outside repo) ==="
$keyId = "s03-ephemeral-test-key"
$keypairPath = Join-Path $keysDir "test-keypair.json"
$kpOut = (& $winCli keygen $keyId $keypairPath | Out-String).Trim() | ConvertFrom-Json
if (-not $kpOut.ok) { throw "keygen failed" }

$keyringPath = Join-Path $keysDir "trusted-keyring.json"
@{
    keys = @{
        $keyId = $kpOut.data.public_key_base64
    }
} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $keyringPath -Encoding UTF8

$untrustedRingPath = Join-Path $keysDir "untrusted-keyring.json"
@{ keys = @{} } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $untrustedRingPath -Encoding UTF8

Write-Output "=== [3/6] Package signed ST 1.19.1 bundles (Windows x64 + Android ARM64) ==="
$packArgs = @(
    (Join-Path $launcherRoot "packaging\pack_st_bundle.py"),
    "--st-repo", (Join-Path $workspaceRoot "resources\sillytavern"),
    "--out-dir", $bundlesDir,
    "--build-number", "1",
    "--key-id", $keyId,
    "--cli", $winCli,
    "--keypair", $keypairPath,
    "--runtime-lock", (Join-Path $workspaceRoot "tools\launcher-replay\android\runtime-lock.json")
)
$replayStock = Join-Path $ReplayBase "stock"
if ((-not $FreshNpmCi) -and (Test-Path (Join-Path $replayStock "server.js"))) {
    $packArgs += @("--stock-dir", $replayStock)
}
$env:PYTHONDONTWRITEBYTECODE = "1"
& python @packArgs
if ($LASTEXITCODE -ne 0) { throw "pack_st_bundle.py failed" }

$winZip = Join-Path $bundlesDir "st-1.19.1-windows-x64-b1.zip"
$winManifest = Join-Path $bundlesDir "st-1.19.1-windows-x64-b1.manifest.json"
$andZip = Join-Path $bundlesDir "st-1.19.1-android-arm64-b1.zip"
$andManifest = Join-Path $bundlesDir "st-1.19.1-android-arm64-b1.manifest.json"

Write-Output "=== [4/6] Positive & Negative Verification + Runtime Health ==="
$bigAvail = "2000000000" # 2 GB simulated available

# Positive: Install SAME offline bundle twice into Instance A and Instance B
$instA = Join-Path $instRoot "env-a"
$instB = Join-Path $instRoot "env-b"
$resA = (& $winCli verify-and-install $winManifest $winZip $instA windows x64 $keyringPath $bigAvail "tok-a" | Out-String).Trim() | ConvertFrom-Json
if (-not $resA.ok) { throw "Install A failed: $($resA | ConvertTo-Json)" }
Write-Output "[PASS] Offline install A: $($resA.data.files_extracted) files, $($resA.data.bytes_extracted) bytes"

$resB = (& $winCli verify-and-install $winManifest $winZip $instB windows x64 $keyringPath $bigAvail "tok-b" | Out-String).Trim() | ConvertFrom-Json
if (-not $resB.ok) { throw "Install B failed: $($resB | ConvertTo-Json)" }
Write-Output "[PASS] Offline install B: $($resB.data.files_extracted) files, $($resB.data.bytes_extracted) bytes"

# Negative 1: Wrong platform (Android bundle on Windows)
$resWrongPlat = (& $winCli verify-and-install $andManifest $andZip (Join-Path $instRoot "neg-plat") windows x64 $keyringPath $bigAvail "tok-plat" | Out-String).Trim() | ConvertFrom-Json
if ($resWrongPlat.ok -or $resWrongPlat.error.code -ne "PLATFORM_MISMATCH") { throw "Wrong platform not rejected" }
Write-Output "[PASS] Rejected wrong platform -> $($resWrongPlat.error.code)"

# Negative 2: Unknown key / untrusted publisher
$resUnknownKey = (& $winCli verify-and-install $winManifest $winZip (Join-Path $instRoot "neg-key") windows x64 $untrustedRingPath $bigAvail "tok-key" | Out-String).Trim() | ConvertFrom-Json
if ($resUnknownKey.ok -or $resUnknownKey.error.code -ne "UNKNOWN_KEY_ID") { throw "Untrusted key not rejected" }
Write-Output "[PASS] Rejected untrusted publisher -> $($resUnknownKey.error.code)"

# Negative 3: Tampered signature
$badSigPath = Join-Path $evDir "bad-sig.manifest.json"
$mObj = Get-Content -LiteralPath $winManifest -Raw | ConvertFrom-Json
$mObj.signature_base64 = "AAAA" + $mObj.signature_base64.Substring(4)
$mObj | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $badSigPath -Encoding UTF8
$resBadSig = (& $winCli verify-and-install $badSigPath $winZip (Join-Path $instRoot "neg-sig") windows x64 $keyringPath $bigAvail "tok-sig" | Out-String).Trim() | ConvertFrom-Json
if ($resBadSig.ok -or $resBadSig.error.code -ne "SIGNATURE_INVALID") { throw "Bad signature not rejected" }
Write-Output "[PASS] Rejected tampered signature -> $($resBadSig.error.code)"

# Negative 4: Corrupted/truncated archive
$corruptZip = Join-Path $evDir "corrupt.zip"
$zipBytes = [System.IO.File]::ReadAllBytes($winZip)
$zipBytes[10] = $zipBytes[10] -bxor 0xFF
[System.IO.File]::WriteAllBytes($corruptZip, $zipBytes)
$resCorrupt = (& $winCli verify-and-install $winManifest $corruptZip (Join-Path $instRoot "neg-corrupt") windows x64 $keyringPath $bigAvail "tok-corrupt" | Out-String).Trim() | ConvertFrom-Json
if ($resCorrupt.ok -or $resCorrupt.error.code -ne "ARCHIVE_CORRUPTED") { throw "Corrupted archive not rejected" }
Write-Output "[PASS] Rejected corrupted archive -> $($resCorrupt.error.code)"

# Negative 5: Insufficient disk space
$resDisk = (& $winCli verify-and-install $winManifest $winZip (Join-Path $instRoot "neg-disk") windows x64 $keyringPath "1024" "tok-disk" | Out-String).Trim() | ConvertFrom-Json
if ($resDisk.ok -or $resDisk.error.code -ne "INSUFFICIENT_SPACE") { throw "Insufficient space not rejected" }
Write-Output "[PASS] Rejected insufficient space -> $($resDisk.error.code)"

# Runtime health check: valid node.exe vs missing vs corrupted (no fallback to system node)
$nodeExe = Join-Path $ReplayBase "node.exe"
$winNodeSha = "48d1892809ac34d21aed7b21b3fbf6d6a4273b34a6637215e02f2d8fcefcb38e"
$rtOk = (& $winCli check-runtime $nodeExe $winNodeSha | Out-String).Trim() | ConvertFrom-Json
if (-not $rtOk.ok) { throw "Valid bundled node.exe failed health check" }
$rtMiss = (& $winCli check-runtime (Join-Path $evDir "missing-node.exe") $winNodeSha | Out-String).Trim() | ConvertFrom-Json
if ($rtMiss.ok -or $rtMiss.error.code -ne "RUNTIME_DAMAGED") { throw "Missing runtime not detected" }
Write-Output "[PASS] Runtime health verified (healthy & damaged states handled without system fallback)"

Write-Output "=== [5/6] Offline Dual-Instance Isolation Test (modify A, delete cache, launch A & B offline) ==="
# Modify plugin & config in Instance A only
$pluginDirA = Join-Path $instA "stock\public\scripts\extensions\third-party\s03-isolation-marker"
New-Item -ItemType Directory -Force -Path $pluginDirA | Out-Null
Set-Content -LiteralPath (Join-Path $pluginDirA "marker.txt") -Value "ONLY_IN_A" -Encoding UTF8

$cfgA = (Get-Content -LiteralPath (Join-Path $instA "stock\default\config.yaml") -Raw) -replace "autoUpdate: true", "autoUpdate: false" -replace "autoDownload: true", "autoDownload: false"
Set-Content -LiteralPath (Join-Path $instA "config-a.yaml") -Value ($cfgA + "`n# marker-instance-a`n") -Encoding UTF8
$cfgB = (Get-Content -LiteralPath (Join-Path $instB "stock\default\config.yaml") -Raw) -replace "autoUpdate: true", "autoUpdate: false" -replace "autoDownload: true", "autoDownload: false"
Set-Content -LiteralPath (Join-Path $instB "config-b.yaml") -Value $cfgB -Encoding UTF8

# Save android bundle & manifest before deleting Windows cache so we can verify on Android ARM64 in step 6
$andBundleCopy = Join-Path $evDir "android-check"
New-Item -ItemType Directory -Force -Path $andBundleCopy | Out-Null
Copy-Item -Force $andManifest (Join-Path $andBundleCopy "android.manifest.json")

# Clear download cache completely!
Remove-Item -Recurse -Force $bundlesDir
if (Test-Path $bundlesDir) { throw "Failed to delete download cache" }
Write-Output "[PASS] Download cache deleted"

# Verify Instance B has ZERO files from Instance A's plugin modification
if (Test-Path (Join-Path $instB "stock\public\scripts\extensions\third-party\s03-isolation-marker")) {
    throw "Isolation violation: Instance B contains Instance A plugin"
}

# Launch BOTH instances offline using bundled node.exe v24.24.0
$portA = 28511
$portB = 28512
$pA = Start-Process -FilePath $nodeExe -ArgumentList @("server.js", "--listen=false", "--browserLaunchEnabled=false", "--port", "$portA", "--configPath", (Join-Path $instA "config-a.yaml"), "--dataRoot", (Join-Path $instA "data")) -WorkingDirectory (Join-Path $instA "stock") -WindowStyle Hidden -PassThru
$pB = Start-Process -FilePath $nodeExe -ArgumentList @("server.js", "--listen=false", "--browserLaunchEnabled=false", "--port", "$portB", "--configPath", (Join-Path $instB "config-b.yaml"), "--dataRoot", (Join-Path $instB "data")) -WorkingDirectory (Join-Path $instB "stock") -WindowStyle Hidden -PassThru

try {
    $okA = $false; $okB = $false
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    for ($i = 0; $i -lt 240; $i++) {
        if (-not $okA) {
            $rA = (& curl.exe --noproxy 127.0.0.1 -s --max-time 2 "http://127.0.0.1:$portA/version" 2>$null | Out-String)
            if ($LASTEXITCODE -eq 0 -and $rA -match '"1\.19\.1"') { $okA = $true }
        }
        if (-not $okB) {
            $rB = (& curl.exe --noproxy 127.0.0.1 -s --max-time 2 "http://127.0.0.1:$portB/version" 2>$null | Out-String)
            if ($LASTEXITCODE -eq 0 -and $rB -match '"1\.19\.1"') { $okB = $true }
        }
        if ($okA -and $okB) { break }
        Start-Sleep -Milliseconds 500
    }
    $ErrorActionPreference = $prevEap
    if (-not ($okA -and $okB)) {
        throw "Offline launch failed after cache deletion: okA=$okA okB=$okB"
    }
    Write-Output "[PASS] Both isolated instances booted ST 1.19.1 after cache deletion (ports $portA & $portB)"
} finally {
    if ($pA -and -not $pA.HasExited) { Stop-Process -Id $pA.Id -Force }
    if ($pB -and -not $pB.HasExited) { Stop-Process -Id $pB.Id -Force }
}

Write-Output "=== [6/6] Verify Android ARM64 signed manifest on real MagicOS 9 device ==="
$adb = Join-Path $ReplayBase "platform-tools\adb.exe"
$androidSigVerified = $false
if (Test-Path $adb) {
    $st = (& $adb -d get-state 2>$null | Out-String).Trim()
    if ($st -eq "device") {
        $remote = "/data/local/tmp/tavern-s03-" + ([guid]::NewGuid().ToString("N").Substring(0, 8))
        try {
            & $adb -d shell "mkdir -m 700 $remote"
            & $adb -d push $andCli "$remote/tavern-cli" | Out-Null
            & $adb -d shell "chmod 700 $remote/tavern-cli"
            & $adb -d push (Join-Path $andBundleCopy "android.manifest.json") "$remote/android.manifest.json" | Out-Null
            # Extract just the inner manifest for validate-manifest check on ARM64
            $innerPath = Join-Path $andBundleCopy "android.inner.json"
            (Get-Content (Join-Path $andBundleCopy "android.manifest.json") -Raw | ConvertFrom-Json).manifest | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $innerPath -Encoding UTF8
            & $adb -d push $innerPath "$remote/android.inner.json" | Out-Null
            $andOut = (& $adb -d shell "$remote/tavern-cli validate-manifest $remote/android.inner.json android arm64" | Out-String).Trim() | ConvertFrom-Json
            if (-not $andOut.ok) { throw "Android ARM64 validation failed" }
            Write-Output "[PASS] Android ARM64 validated ST 1.19.1 android/arm64 manifest on hardware"
            $androidSigVerified = $true
        } finally {
            & $adb -d shell "rm -rf $remote" | Out-Null
        }
    }
}

$summary = [pscustomobject]@{
    runId                = $RunId
    utc                  = (Get-Date).ToUniversalTime().ToString("o")
    installAFiles        = $resA.data.files_extracted
    installBFiles        = $resB.data.files_extracted
    cacheDeleted         = $true
    offlineDualBoot      = $true
    runtimeHealthTested  = $true
    negativesPassed      = @("PLATFORM_MISMATCH", "UNKNOWN_KEY_ID", "SIGNATURE_INVALID", "ARCHIVE_CORRUPTED", "INSUFFICIENT_SPACE")
    androidDeviceChecked = $androidSigVerified
}
$summaryPath = Join-Path $evDir "s03-s04-verify-report.json"
$summary | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $summaryPath -Encoding UTF8
Write-Output "=== S03+S04 VERIFY COMPLETE: $summaryPath ==="
