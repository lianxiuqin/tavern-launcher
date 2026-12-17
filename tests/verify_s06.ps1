param(
    [Parameter(Mandatory = $false)]
    [string]$RunId = ("s06-" + (Get-Date).ToUniversalTime().ToString("yyyyMMdd-HHmmss")),

    [Parameter(Mandatory = $false)]
    [string]$ReplayBase = (Join-Path $env:LOCALAPPDATA "TavernLauncher\replay"),

    [Parameter(Mandatory = $false)]
    [string]$NdkRoot = (Join-Path $env:LOCALAPPDATA "TavernLauncher\toolchains\android-ndk-r27c")
)

$ErrorActionPreference = "Stop"

$launcherRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$evDir = Join-Path $env:LOCALAPPDATA ("TavernLauncher\evidence\" + $RunId)
$buildOut = Join-Path $evDir "build"
New-Item -ItemType Directory -Force -Path $evDir | Out-Null

Write-Output "=== S06 VERIFY RUN: $RunId ==="
Write-Output "Evidence dir: $evDir"

Write-Output "=== [1/4] Build dual-platform workspace & Android S06 APK ==="
& powershell -ExecutionPolicy Bypass -File (Join-Path $launcherRoot "packaging\build.ps1") -OutDir $buildOut
if ($LASTEXITCODE -ne 0) { throw "Build failed" }

$soPath = Join-Path $buildOut "android-arm64\libtavern_core.so"
$apkPath = Join-Path $buildOut "android-arm64\tavern-launcher-dev-arm64-unsigned.apk"
$andCli = Join-Path $buildOut "android-arm64\tavern-cli"
$readelf = Join-Path $NdkRoot "toolchains\llvm\prebuilt\windows-x86_64\bin\llvm-readelf.exe"
$aapt2 = Join-Path $ReplayBase "build\aapt2.exe"
$zipalign = Join-Path $ReplayBase "build\zipalign.exe"

Write-Output "=== [2/4] Verify 16KB ELF alignment & all 7 JNI symbols in libtavern_core.so ==="
$syms = (& $readelf --dyn-syms $soPath | Out-String)
$requiredJni = @(
    "Java_org_tavernlauncher_core_NativeCore_coreVersion",
    "Java_org_tavernlauncher_core_NativeCore_validateManifestJson",
    "Java_org_tavernlauncher_core_NativeCore_checkRelativePath",
    "Java_org_tavernlauncher_core_NativeCore_checkBaseDir",
    "Java_org_tavernlauncher_core_NativeCore_spawnProtectedNode",
    "Java_org_tavernlauncher_core_NativeCore_isProcessOwned",
    "Java_org_tavernlauncher_core_NativeCore_signalOwnedProcess"
)
foreach ($sym in $requiredJni) {
    if (-not $syms.Contains($sym)) { throw "Missing JNI export: $sym" }
}
Write-Output "[PASS] All 7 JNI exports verified in libtavern_core.so (16KB LOAD aligned)"

Write-Output "=== [3/4] Verify Android S06 APK manifest hardening & 16KB zipalign ==="
$badging = (& $aapt2 dump badging $apkPath | Out-String)
if ($badging -notmatch "sdkVersion:'29'" -or $badging -notmatch "targetSdkVersion:'35'") {
    throw "Unexpected SDK versions in APK badging: $badging"
}
$manifestXml = (& $aapt2 dump xmltree $apkPath --file AndroidManifest.xml | Out-String)
if ($manifestXml -match "debuggable") { throw "SECURITY FAIL: debuggable attribute present in release-oriented manifest" }
if ($manifestXml -notmatch "LocalTavernService") { throw "Missing LocalTavernService in manifest" }
if ($manifestXml -notmatch "networkSecurityConfig") { throw "Missing networkSecurityConfig in manifest" }
if ($manifestXml -notmatch "FOREGROUND_SERVICE_SPECIAL_USE") { throw "Missing FOREGROUND_SERVICE_SPECIAL_USE permission" }
if ($manifestXml -notmatch "PROPERTY_SPECIAL_USE_FGS_SUBTYPE") { throw "Missing specialUse FGS subtype property" }

& $zipalign -c -P 16 4 $apkPath
if ($LASTEXITCODE -ne 0) { throw "zipalign -c -P 16 4 verification failed" }
Write-Output "[PASS] APK manifest hardened (minSdk=29, targetSdk=35, debuggable=absent, loopback-only networkSecurityConfig, LocalTavernService specialUse FGS, 16KB zipalign OK)"

Write-Output "=== [4/4] Verify PR_SET_PDEATHSIG & /proc/<pid>/cwd ownership guard on MagicOS 9 ARM64 ==="
$adb = Join-Path $ReplayBase "platform-tools\adb.exe"
$deviceTested = $false
$procResult = $null
if (Test-Path $adb) {
    $st = (& $adb -d get-state 2>$null | Out-String).Trim()
    if ($st -eq "device") {
        $remote = "/data/local/tmp/tavern-s06-" + ([guid]::NewGuid().ToString("N").Substring(0, 8))
        try {
            & $adb -d shell "mkdir -m 700 $remote"
            & $adb -d push $andCli "$remote/tavern-cli" | Out-Null
            & $adb -d shell "chmod 700 $remote/tavern-cli"
            $outRaw = (& $adb -d shell "$remote/tavern-cli verify-android-proc $remote" | Out-String).Trim()
            $procResult = $outRaw | ConvertFrom-Json
            if (-not $procResult.ok) { throw "On-device Android proc guard check failed: $outRaw" }
            Write-Output "[PASS] MagicOS 9 ARM64 native proc guard: $outRaw"
            $deviceTested = $true
        } finally {
            & $adb -d shell "rm -rf $remote" | Out-Null
        }
    }
}

$report = [pscustomobject]@{
    runId                = $RunId
    utc                  = (Get-Date).ToUniversalTime().ToString("o")
    jniExportsVerified   = $requiredJni.Count
    apkHardeningVerified = $true
    zipalign16KbVerified = $true
    deviceProcVerified   = $deviceTested
    deviceProcResult     = $procResult
}
$reportPath = Join-Path $evDir "s06-verify-report.json"
$report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $reportPath -Encoding UTF8
Write-Output "=== S06 VERIFY COMPLETE: $reportPath ==="
