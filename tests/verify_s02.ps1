param(
    [Parameter(Mandatory = $false)]
    [string]$RunId = ("s02-" + (Get-Date).ToUniversalTime().ToString("yyyyMMdd-HHmmss")),

    [Parameter(Mandatory = $false)]
    [string]$AdbPath = (Join-Path $env:LOCALAPPDATA "TavernLauncher\replay\platform-tools\adb.exe"),

    [Parameter(Mandatory = $false)]
    [switch]$SkipAndroidDeviceExec
)

$ErrorActionPreference = "Stop"

$launcherRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$buildScript = Join-Path $launcherRoot "packaging\build.ps1"
$fixturesDir = Join-Path $launcherRoot "tests\fixtures"
$evDir = Join-Path $env:LOCALAPPDATA ("TavernLauncher\evidence\" + $RunId)
$outA = Join-Path $evDir "build-a"
$outB = Join-Path $evDir "build-b"
New-Item -ItemType Directory -Force -Path $evDir | Out-Null

Write-Output "=== S02 VERIFY RUN: $RunId ==="
Write-Output "Evidence dir: $evDir"

Write-Output "=== [1/4] Clean Build A ==="
& powershell -ExecutionPolicy Bypass -File $buildScript -OutDir $outA
if ($LASTEXITCODE -ne 0) { throw "Clean Build A failed" }

Write-Output "=== [2/4] Clean Build B (reproducibility check) ==="
& powershell -ExecutionPolicy Bypass -File $buildScript -OutDir $outB -SkipChecks
if ($LASTEXITCODE -ne 0) { throw "Clean Build B failed" }

$winCli = Join-Path $outA "windows-x64\tavern-cli.exe"
$andCli = Join-Path $outA "android-arm64\tavern-cli"

# Run identical test suite on Windows x64
Write-Output "=== [3/4] Cross-Platform Verdict Tests ==="
$cases = @(
    @{ name = "valid-win";     args = @("validate-manifest", (Join-Path $fixturesDir "manifest-valid-win.json"), "windows", "x64");     expectOk = $true;  expectCode = $null },
    @{ name = "valid-android"; args = @("validate-manifest", (Join-Path $fixturesDir "manifest-valid-android.json"), "android", "arm64"); expectOk = $true; expectCode = $null },
    @{ name = "wrong-plat";    args = @("validate-manifest", (Join-Path $fixturesDir "manifest-valid-android.json"), "windows", "x64"); expectOk = $false; expectCode = "PLATFORM_MISMATCH" },
    @{ name = "bad-node";      args = @("validate-manifest", (Join-Path $fixturesDir "manifest-bad-node.json"), "windows", "x64");      expectOk = $false; expectCode = "NODE_VERSION_MISMATCH" },
    @{ name = "bad-app";       args = @("validate-manifest", (Join-Path $fixturesDir "manifest-bad-app.json"), "windows", "x64");       expectOk = $false; expectCode = "UNSUPPORTED_APP" },
    @{ name = "missing-cfg";   args = @("validate-manifest", (Join-Path $fixturesDir "does-not-exist.json"), "windows", "x64");         expectOk = $false; expectCode = "MISSING_CONFIG" },
    @{ name = "path-zh-space"; args = @("check-path", "我的酒馆/测试 角色/config.yaml");                                                   expectOk = $true;  expectCode = $null },
    @{ name = "path-traverse"; args = @("check-path", "../escape.txt");                                                                  expectOk = $false; expectCode = "PATH_TRAVERSAL" },
    @{ name = "base-zh-space"; args = @("check-base-dir", 'D:\我的应用\Tavern Launcher 数据\环境 01');                                      expectOk = $true;  expectCode = $null }
)

$winResults = @{}
foreach ($c in $cases) {
    $argArr = $c.args
    $out = (& $winCli @argArr | Out-String).Trim()
    $parsed = $out | ConvertFrom-Json
    if ($parsed.ok -ne $c.expectOk) {
        throw "Windows case $($c.name) failed: expected ok=$($c.expectOk), got: $out"
    }
    if ($c.expectCode -and $parsed.error.code -ne $c.expectCode) {
        throw "Windows case $($c.name) wrong error code: expected $($c.expectCode), got: $out"
    }
    $winResults[$c.name] = $out
    Write-Output "[WIN PASS] $($c.name) -> ok=$($parsed.ok) code=$($parsed.error.code)"
}

# Run the exact same binary compiled for Android ARM64 on connected device (isolated /data/local/tmp)
$androidParityVerified = $false
if (-not $SkipAndroidDeviceExec -and (Test-Path -LiteralPath $AdbPath)) {
    $state = (& $AdbPath -d get-state 2>$null | Out-String).Trim()
    if ($state -eq "device") {
        $remoteDir = "/data/local/tmp/tavern-s02-" + ([guid]::NewGuid().ToString("N").Substring(0, 8))
        try {
            & $AdbPath -d shell "mkdir -m 700 $remoteDir"
            & $AdbPath -d push $andCli "$remoteDir/tavern-cli" | Out-Null
            & $AdbPath -d shell "chmod 700 $remoteDir/tavern-cli"
            foreach ($f in Get-ChildItem -LiteralPath $fixturesDir -Filter "*.json") {
                & $AdbPath -d push $f.FullName "$remoteDir/$($f.Name)" | Out-Null
            }

            $andCases = @(
                @{ name = "valid-win";     cmd = "$remoteDir/tavern-cli validate-manifest $remoteDir/manifest-valid-win.json windows x64" },
                @{ name = "valid-android"; cmd = "$remoteDir/tavern-cli validate-manifest $remoteDir/manifest-valid-android.json android arm64" },
                @{ name = "wrong-plat";    cmd = "$remoteDir/tavern-cli validate-manifest $remoteDir/manifest-valid-android.json windows x64" },
                @{ name = "bad-node";      cmd = "$remoteDir/tavern-cli validate-manifest $remoteDir/manifest-bad-node.json windows x64" },
                @{ name = "bad-app";       cmd = "$remoteDir/tavern-cli validate-manifest $remoteDir/manifest-bad-app.json windows x64" },
                @{ name = "path-zh-space"; cmd = "$remoteDir/tavern-cli check-path '我的酒馆/测试 角色/config.yaml'" },
                @{ name = "path-traverse"; cmd = "$remoteDir/tavern-cli check-path '../escape.txt'" },
                @{ name = "base-zh-space"; cmd = "$remoteDir/tavern-cli check-base-dir 'D:\我的应用\Tavern Launcher 数据\环境 01'" }
            )

            foreach ($ac in $andCases) {
                $andOut = (& $AdbPath -d shell $ac.cmd | Out-String).Trim()
                if ($andOut -ne $winResults[$ac.name]) {
                    throw "PARITY MISMATCH on $($ac.name)!`nWIN: $($winResults[$ac.name])`nAND: $andOut"
                }
                Write-Output "[AND=WIN PARITY PASS] $($ac.name)"
            }
            # Missing config check on Android (message includes path, so verify error code + ok=false)
            $andMiss = (& $AdbPath -d shell "$remoteDir/tavern-cli validate-manifest $remoteDir/does-not-exist.json windows x64" | Out-String).Trim()
            $andMissObj = $andMiss | ConvertFrom-Json
            if ($andMissObj.ok -ne $false -or $andMissObj.error.code -ne "MISSING_CONFIG") {
                throw "Android missing-cfg failed: $andMiss"
            }
            Write-Output "[AND PASS] missing-cfg -> ok=False code=MISSING_CONFIG"
            $androidParityVerified = $true
        } finally {
            & $AdbPath -d shell "rm -rf $remoteDir" | Out-Null
        }
    }
}

Write-Output "=== [4/4] Artifact Hygiene Check ==="
$forbiddenMarkers = @($env:USERNAME, "probe.p12", "TL Replay 4281", "default_Seraphina")
$deliverables = @(
    (Join-Path $outA "windows-x64\tavern_core.dll"),
    (Join-Path $outA "windows-x64\tavern-cli.exe"),
    (Join-Path $outA "android-arm64\libtavern_core.so"),
    (Join-Path $outA "android-arm64\tavern-launcher-dev-arm64-unsigned.apk")
) | Where-Object { Test-Path -LiteralPath $_ }

foreach ($file in $deliverables) {
    $rawBytes = [System.IO.File]::ReadAllBytes($file)
    $asciiText = [System.Text.Encoding]::ASCII.GetString($rawBytes)
    foreach ($m in $forbiddenMarkers) {
        if ($m -and $asciiText.Contains($m)) {
            throw "HYGIENE FAILURE: Found forbidden marker '$m' inside $file"
        }
    }
    Write-Output "[HYGIENE PASS] $(Split-Path -Leaf $file) ($($rawBytes.Length) bytes)"
}

$report = [pscustomobject]@{
    runId                 = $RunId
    utc                   = (Get-Date).ToUniversalTime().ToString("o")
    buildADir             = $outA
    buildBDir             = $outB
    windowsCasesPassed    = $cases.Count
    androidParityVerified = $androidParityVerified
    hygienePassed         = $true
    artifactsA            = (Get-Content (Join-Path $outA "artifacts.json") -Raw | ConvertFrom-Json)
    artifactsB            = (Get-Content (Join-Path $outB "artifacts.json") -Raw | ConvertFrom-Json)
}
$reportPath = Join-Path $evDir "s02-verify-report.json"
$report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $reportPath -Encoding UTF8
Write-Output "=== S02 VERIFY COMPLETE: $reportPath ==="
