param(
    [Parameter(Mandatory = $false)]
    [string]$BuildDir = (Join-Path $env:LOCALAPPDATA "TavernLauncher\evidence\20261217-s07-build"),

    [Parameter(Mandatory = $false)]
    [string]$OutDir = (Join-Path $env:LOCALAPPDATA ("TavernLauncher\evidence\" + (Get-Date -Format "yyyyMMdd-HHmm") + "-s07-verify"))
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$launcherRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$daemonExe = Join-Path $BuildDir "windows-x64\tavern-daemon.exe"
$guiExe = Join-Path $BuildDir "windows-x64\tavern-launcher.exe"
$apkPath = Join-Path $BuildDir "android-arm64\tavern-launcher-dev-arm64-unsigned.apk"
$replayRoot = Join-Path $env:LOCALAPPDATA "TavernLauncher\replay"
$nodeExe = Join-Path $replayRoot "node.exe"
$stockDir = Join-Path $replayRoot "stock"
$zipalign = Join-Path $replayRoot "build\zipalign.exe"

foreach ($p in @($daemonExe, $guiExe, $apkPath, $nodeExe, $stockDir)) {
    if (-not (Test-Path -LiteralPath $p)) {
        throw "Required artifact missing: $p"
    }
}

Write-Host "=== [1/4] Verify Android APK embeds shared assets/ui/* and 16 KB alignment ==="
$zip = [System.IO.Compression.ZipFile]::OpenRead($apkPath)
try {
    $entries = $zip.Entries | ForEach-Object { $_.FullName }
    foreach ($req in @("assets/ui/index.html", "assets/ui/app.css", "assets/ui/app.js", "assets/ui/art.js", "assets/ui/i18n/zh-CN.json", "lib/arm64-v8a/libtavern_core.so")) {
        if ($entries -notcontains $req) {
            throw "APK missing required asset/lib: $req"
        }
    }
} finally {
    $zip.Dispose()
}
& $zipalign -c -P 16 4 $apkPath
if ($LASTEXITCODE -ne 0) { throw "APK failed 16 KB zipalign verification" }
Write-Host "APK assets & 16 KB alignment: PASS"

Write-Host "=== [2/4] Launch tavern-daemon + tavern-launcher (headless UI proxy) ==="
$workDir = Join-Path $OutDir "work"
$profileDir = Join-Path $workDir "profile"
$envDataDir = Join-Path $workDir "env-s07-root"
$envProgramDir = Join-Path $envDataDir "program"
New-Item -ItemType Directory -Force -Path $profileDir, $envDataDir, $envProgramDir | Out-Null

# Stage stock ST 1.19.1 via directory junction for fast test setup
cmd /c mklink /J "$envProgramDir\stock" "$stockDir" | Out-Null
if (-not (Test-Path -LiteralPath (Join-Path $envProgramDir "stock\server.js"))) {
    throw "Failed to link stock ST 1.19.1"
}

$daemonLog = Join-Path $OutDir "daemon.log"
$daemonProc = Start-Process -FilePath $daemonExe `
    -ArgumentList @("--profile-dir", $profileDir, "--node-exe", $nodeExe) `
    -RedirectStandardOutput $daemonLog `
    -RedirectStandardError (Join-Path $OutDir "daemon.err.log") `
    -PassThru -WindowStyle Hidden
$null = $daemonProc.Handle

$epFile = Join-Path $profileDir "daemon-endpoint.json"
$epReady = $false
for ($i = 0; $i -lt 50; $i++) {
    if (Test-Path -LiteralPath $epFile) { $epReady = $true; break }
    Start-Sleep -Milliseconds 100
}
if (-not $epReady) { throw "daemon-endpoint.json did not appear" }
$ep = Get-Content -Raw -LiteralPath $epFile | ConvertFrom-Json

$uiPort = 28890
$envPort = 28811
$guiProc = Start-Process -FilePath $guiExe `
    -ArgumentList @("--profile-dir", $profileDir, "--headless-ui-port", "$uiPort") `
    -PassThru -WindowStyle Hidden
$null = $guiProc.Handle

$uiReady = $false
for ($i = 0; $i -lt 40; $i++) {
    try {
        $r = Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:$uiPort/" -TimeoutSec 2
        if ($r.StatusCode -eq 200) { $uiReady = $true; break }
    } catch {}
    Start-Sleep -Milliseconds 150
}
if (-not $uiReady) { throw "UI proxy failed to become ready" }

try {
    Write-Host "=== [3/4] Run Playwright S07 Desktop + Mobile + i18n + Theme + Start Verification ==="
    $pyOut = & python (Join-Path $PSScriptRoot "verify_s07_ui.py") "http://127.0.0.1:$uiPort" $envDataDir "$envPort" $OutDir
    if ($LASTEXITCODE -ne 0) { throw "verify_s07_ui.py failed" }
    $uiResult = ($pyOut | Out-String) | ConvertFrom-Json

    Write-Host "=== [4/4] DESK-20: Kill GUI shell, prove Daemon + ST stay alive, reopen GUI and reconnect ==="
    $headers = @{ "X-Tavern-Control-Token" = $ep.token }
    $before = Invoke-RestMethod -Uri "http://$($ep.addr)/api/v1/environments" -Headers $headers
    $stPidBefore = $before.data.environments.'env-s07'.runtime_evidence.pid
    if (-not $stPidBefore) { throw "Expected running runtime_evidence.pid for env-s07" }

    Stop-Process -Id $guiProc.Id -Force
    Start-Sleep -Milliseconds 500
    if ($daemonProc.HasExited) { throw "Daemon unexpectedly exited when GUI was killed" }

    $stAlive = Get-Process -Id $stPidBefore -ErrorAction SilentlyContinue
    if (-not $stAlive) { throw "ST process $stPidBefore died when GUI was killed" }
    $verResp = Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:$envPort/version" -TimeoutSec 5
    if ($verResp.StatusCode -ne 200) { throw "ST /version not 200 after GUI kill" }

    # Reopen GUI shell and verify seamless reconnect
    $guiProc2 = Start-Process -FilePath $guiExe `
        -ArgumentList @("--profile-dir", $profileDir, "--headless-ui-port", "$uiPort") `
        -PassThru -WindowStyle Hidden
    $null = $guiProc2.Handle
    Start-Sleep -Milliseconds 500

    $reconnected = Invoke-RestMethod -Uri "http://127.0.0.1:$uiPort/api/v1/environments"
    $stPidAfter = $reconnected.data.environments.'env-s07'.runtime_evidence.pid
    $stStateAfter = $reconnected.data.environments.'env-s07'.state
    if ($stStateAfter -ne "running" -or $stPidAfter -ne $stPidBefore) {
        throw "GUI reconnect mismatch: state=$stStateAfter pid=$stPidAfter expected=$stPidBefore"
    }

    # Clean global shutdown through UI proxy
    $shut = Invoke-RestMethod -Method POST -Uri "http://127.0.0.1:$uiPort/api/v1/shutdown" -Body "{}" -ContentType "application/json"
    if (-not $shut.ok) { throw "Shutdown via UI proxy failed" }

    $daemonProc.WaitForExit(15000) | Out-Null
    Stop-Process -Id $guiProc2.Id -Force -ErrorAction SilentlyContinue

    $report = [ordered]@{
        stage = "S07"
        timestamp = (Get-Date -Format "o")
        apk_assets_and_16kb_aligned = $true
        playwright_ui = $uiResult
        desk20_gui_crash_isolation = [ordered]@{
            st_pid_before = $stPidBefore
            st_pid_after_reconnect = $stPidAfter
            daemon_survived = $true
            st_http_200_survived = $true
            reconnected_state = $stStateAfter
        }
        clean_shutdown = $daemonProc.HasExited
        status = "PASS"
    }
    $reportPath = Join-Path $OutDir "s07-verify-report.json"
    [System.IO.File]::WriteAllText($reportPath, ($report | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))
    Write-Host "S07 Verification PASSED! Report: $reportPath"
} finally {
    if ($guiProc -and -not $guiProc.HasExited) { Stop-Process -Id $guiProc.Id -Force -ErrorAction SilentlyContinue }
    if ($guiProc2 -and -not $guiProc2.HasExited) { Stop-Process -Id $guiProc2.Id -Force -ErrorAction SilentlyContinue }
    if ($daemonProc -and -not $daemonProc.HasExited) {
        try {
            Invoke-RestMethod -Method POST -Uri "http://$($ep.addr)/api/v1/shutdown" -Headers @{ "X-Tavern-Control-Token" = $ep.token } -Body "{}" -ContentType "application/json" | Out-Null
            $daemonProc.WaitForExit(10000) | Out-Null
        } catch {}
        if (-not $daemonProc.HasExited) { Stop-Process -Id $daemonProc.Id -Force -ErrorAction SilentlyContinue }
    }
}
