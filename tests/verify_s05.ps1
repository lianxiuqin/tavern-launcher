param(
    [Parameter(Mandatory = $false)]
    [string]$RunId = ("s05-" + (Get-Date).ToUniversalTime().ToString("yyyyMMdd-HHmmss")),

    [Parameter(Mandatory = $false)]
    [string]$ReplayBase = (Join-Path $env:LOCALAPPDATA "TavernLauncher\replay")
)

$ErrorActionPreference = "Stop"

$launcherRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$evDir = Join-Path $env:LOCALAPPDATA ("TavernLauncher\evidence\" + $RunId)
$buildOut = Join-Path $evDir "build"
$profileDir = Join-Path $evDir "daemon-profile"
$envsDir = Join-Path $evDir "envs"
New-Item -ItemType Directory -Force -Path $evDir, $profileDir, $envsDir | Out-Null

Write-Output "=== S05 VERIFY RUN: $RunId ==="
Write-Output "Evidence dir: $evDir"

Write-Output "=== [1/7] Build launcher workspace (including tavern-daemon.exe) ==="
& powershell -ExecutionPolicy Bypass -File (Join-Path $launcherRoot "packaging\build.ps1") -OutDir $buildOut
if ($LASTEXITCODE -ne 0) { throw "Build failed" }

$daemonExe = Join-Path $buildOut "windows-x64\tavern-daemon.exe"
$nodeExe = Join-Path $ReplayBase "node.exe"
$replayStock = Join-Path $ReplayBase "stock"
if (-not (Test-Path $nodeExe) -or -not (Test-Path (Join-Path $replayStock "server.js"))) {
    throw "Replay node.exe or stock ST 1.19.1 not found under $ReplayBase"
}

Write-Output "=== [2/7] Stage three isolated ST 1.19.1 instances (A, B with userAccounts, C standard) ==="
$envSpecs = @(
    @{ id = "env-a"; name = "环境甲"; port = 28601; userAccounts = $true },
    @{ id = "env-b"; name = "环境乙"; port = 28602; userAccounts = $true },
    @{ id = "env-c"; name = "环境丙"; port = 28603; userAccounts = $false }
)
foreach ($e in $envSpecs) {
    $prog = Join-Path $envsDir ($e.id + "\program")
    $stockDst = Join-Path $prog "stock"
    New-Item -ItemType Directory -Force -Path $prog | Out-Null
    # Fast robocopy mirror of clean stock ST
    & robocopy $replayStock $stockDst /E /NFL /NDL /NJH /NJS /NC /NS /NP /MT:8 | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "robocopy failed for $($e.id) with code $LASTEXITCODE" }

    $cfg = (Get-Content -LiteralPath (Join-Path $stockDst "default\config.yaml") -Raw) `
        -replace "autoUpdate: true", "autoUpdate: false" `
        -replace "autoDownload: true", "autoDownload: false" `
        -replace "enableServerPluginsAutoUpdate: true", "enableServerPluginsAutoUpdate: false"
    if ($e.userAccounts) {
        $cfg = $cfg -replace "enableUserAccounts: false", "enableUserAccounts: true"
    }
    [System.IO.File]::WriteAllText((Join-Path $prog "config.yaml"), $cfg, (New-Object System.Text.UTF8Encoding($false)))
}
Write-Output "Staged 3 clean ST 1.19.1 environments."

Write-Output "=== [3/7] Start tavern-daemon.exe & verify single-instance mutex + IPC security ==="
$daemonOutLog = Join-Path $evDir "daemon-stdout.log"
$daemonErrLog = Join-Path $evDir "daemon-stderr.log"
$daemonProc = Start-Process -FilePath $daemonExe `
    -ArgumentList @("--profile-dir", $profileDir, "--node-exe", $nodeExe, "--host-id", "win-s05-host") `
    -RedirectStandardOutput $daemonOutLog -RedirectStandardError $daemonErrLog `
    -WindowStyle Hidden -PassThru
# Cache process handle in PowerShell 5.1 so ExitCode is populated after WaitForExit
$null = $daemonProc.Handle

$endpointPath = Join-Path $profileDir "daemon-endpoint.json"
for ($i = 0; $i -lt 50; $i++) {
    if (Test-Path $endpointPath) { break }
    Start-Sleep -Milliseconds 100
}
if (-not (Test-Path $endpointPath)) { throw "Daemon failed to write daemon-endpoint.json" }
$ep = Get-Content -LiteralPath $endpointPath -Raw | ConvertFrom-Json
$baseUrl = "http://$($ep.addr)"
$token = $ep.token
Write-Output "[PASS] Daemon started: pid=$($ep.pid) addr=$($ep.addr)"

# Duplicate daemon launch must fail with exit code 3 (ALREADY_RUNNING)
$dupProc = Start-Process -FilePath $daemonExe `
    -ArgumentList @("--profile-dir", $profileDir, "--node-exe", $nodeExe) `
    -WindowStyle Hidden -PassThru -Wait
if ($dupProc.ExitCode -ne 3) { throw "Expected duplicate daemon exit code 3, got $($dupProc.ExitCode)" }
Write-Output "[PASS] Duplicate daemon launch blocked by Win32 named mutex (exit=3)"

function Invoke-DaemonApi {
    param([string]$Method, [string]$Path, [object]$Body = $null, [hashtable]$ExtraHeaders = @{}, [bool]$SendToken = $true)
    $headers = @{}
    if ($SendToken) { $headers["X-Tavern-Control-Token"] = $token }
    foreach ($k in $ExtraHeaders.Keys) { $headers[$k] = $ExtraHeaders[$k] }
    $jsonBody = if ($null -ne $Body) { $Body | ConvertTo-Json -Depth 6 -Compress } else { "" }
    $uri = "$baseUrl$Path"
    $req = [System.Net.HttpWebRequest]::Create($uri)
    $req.Method = $Method
    $req.Proxy = $null
    $req.KeepAlive = $false
    $req.ServicePoint.Expect100Continue = $false
    $req.Timeout = 180000
    foreach ($k in $headers.Keys) {
        if ($k -eq "Origin") { $req.Headers.Add("Origin", $headers[$k]) }
        else { $req.Headers.Add($k, $headers[$k]) }
    }
    if ($Method -eq "POST") {
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($jsonBody)
        $req.ContentType = "application/json; charset=utf-8"
        $req.ContentLength = $bytes.Length
        $st = $req.GetRequestStream()
        $st.Write($bytes, 0, $bytes.Length)
        $st.Close()
    }
    try {
        $resp = $req.GetResponse()
        $code = [int]$resp.StatusCode
        $sr = New-Object System.IO.StreamReader($resp.GetResponseStream())
        $txt = $sr.ReadToEnd()
        $sr.Close()
        $resp.Close()
        return [pscustomobject]@{ status = $code; json = ($txt | ConvertFrom-Json); raw = $txt }
    } catch [System.Net.WebException] {
        $resp = $_.Exception.Response
        $code = if ($resp) { [int]$resp.StatusCode } else { 0 }
        $txt = ""
        if ($resp) {
            $sr = New-Object System.IO.StreamReader($resp.GetResponseStream())
            $txt = $sr.ReadToEnd()
            $sr.Close()
            $resp.Close()
        }
        $parsed = $null
        try { $parsed = $txt | ConvertFrom-Json } catch {}
        return [pscustomobject]@{ status = $code; json = $parsed; raw = $txt }
    }
}

try {
    # Security check 1: Missing token rejected (401)
    $unauth = Invoke-DaemonApi -Method "GET" -Path "/api/v1/environments" -SendToken $false
    if ($unauth.status -ne 401) { throw "Expected 401 without token, got $($unauth.status)" }
    # Security check 2: Cross-origin request from ST page rejected (403)
    $corsBlock = Invoke-DaemonApi -Method "GET" -Path "/api/v1/environments" -ExtraHeaders @{ Origin = "http://st-env-a.localhost:28601" }
    if ($corsBlock.status -ne 403) { throw "Expected 403 for Origin header, got $($corsBlock.status)" }
    Write-Output "[PASS] IPC auth enforced (401 missing token, 403 ST browser Origin blocked)"

    Write-Output "=== [4/7] Register 3 environments & launch all 3 in parallel + concurrent duplicate start ==="
    foreach ($e in $envSpecs) {
        $r = Invoke-DaemonApi -Method "POST" -Path "/api/v1/environments" -Body @{
            env_id       = $e.id
            display_name = $e.name
            program_root = (Join-Path $envsDir ($e.id + "\program"))
            data_root    = (Join-Path $envsDir ($e.id + "\data"))
            fixed_port   = $e.port
        }
        if ($r.status -ne 200 -or -not $r.json.ok) { throw "Create $($e.id) failed: $($r.raw)" }
    }

    # Start A, B, C in parallel via PowerShell jobs
    $jobs = foreach ($e in $envSpecs) {
        Start-Job -ScriptBlock {
            param($u, $tok, $id)
            $req = [System.Net.HttpWebRequest]::Create("$u/api/v1/environments/$id/start")
            $req.Method = "POST"; $req.Proxy = $null; $req.KeepAlive = $false; $req.ServicePoint.Expect100Continue = $false; $req.Timeout = 180000
            $req.Headers.Add("X-Tavern-Control-Token", $tok)
            $bytes = [System.Text.Encoding]::UTF8.GetBytes("{}")
            $req.ContentType = "application/json"; $req.ContentLength = $bytes.Length
            $s = $req.GetRequestStream(); $s.Write($bytes, 0, $bytes.Length); $s.Close()
            $resp = $req.GetResponse()
            $sr = New-Object System.IO.StreamReader($resp.GetResponseStream())
            $txt = $sr.ReadToEnd(); $sr.Close(); $resp.Close()
            return $txt
        } -ArgumentList $baseUrl, $token, $e.id
    }
    # Immediately fire a concurrent duplicate start for env-a while it is starting!
    Start-Sleep -Milliseconds 600
    $dupStart = Invoke-DaemonApi -Method "POST" -Path "/api/v1/environments/env-a/start" -Body @{}
    if ($dupStart.status -ne 200 -or $dupStart.json.data.outcome -ne "reused") {
        throw "Concurrent start for env-a did not reuse active start: $($dupStart.raw)"
    }
    Write-Output "[PASS] Concurrent duplicate start for env-a returned outcome=reused"

    $startOutputs = @($jobs | Wait-Job | Receive-Job | ForEach-Object { $_ | ConvertFrom-Json })
    $jobs | Remove-Job -Force
    $pids = @()
    foreach ($so in $startOutputs) {
        if (-not $so.ok) { throw "Parallel start failed: $($so | ConvertTo-Json)" }
        $pids += $so.data.pid
        Write-Output "[PASS] Started $($so.data.env_id): pid=$($so.data.pid) origin=$($so.data.origin) ready=$($so.data.ready_ms)ms"
    }
    if (($pids | Select-Object -Unique).Count -ne 3) { throw "Expected 3 unique PIDs, got: $($pids -join ',')" }

    Write-Output "=== [5/7] Chromium multi-host account login, multi-tab reuse, and logout isolation ==="
    $env:PYTHONDONTWRITEBYTECODE = "1"
    $browserJson = (& python (Join-Path $launcherRoot "tests\verify_s05_browser.py") `
        --origin-a "http://st-env-a.localhost:28601" `
        --origin-b "http://st-env-b.localhost:28602" `
        --origin-c "http://st-env-c.localhost:28603" | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) { throw "Chromium isolation test failed" }
    Write-Output "[PASS] Chromium multi-host login/logout isolation: $browserJson"

    Write-Output "=== [6/7] Graceful stop A, external port conflict, warm restart A, and PID-reuse force-kill guard ==="
    $stopA = Invoke-DaemonApi -Method "POST" -Path "/api/v1/environments/env-a/stop" -Body @{ timeout_secs = 30 }
    if ($stopA.status -ne 200 -or -not $stopA.json.data.stopped -or -not $stopA.json.data.port_released) {
        throw "Graceful stop A failed: $($stopA.raw)"
    }
    Write-Output "[PASS] Graceful stop env-a: exit=$($stopA.json.data.exit_code) waited=$($stopA.json.data.waited_ms)ms port_released=True"

    # Verify B (userAccounts -> /login?noauto=1) and C (standard -> /version) still respond
    $prevEap = $ErrorActionPreference; $ErrorActionPreference = "Continue"
    $loginB = (& curl.exe --noproxy 127.0.0.1 -s --max-time 3 "http://127.0.0.1:28602/login?noauto=1" | Out-String)
    $verC = (& curl.exe --noproxy 127.0.0.1 -s --max-time 3 "http://127.0.0.1:28603/version" | Out-String)
    $ErrorActionPreference = $prevEap
    if ($loginB -notmatch "SillyTavern" -or $verC -notmatch "1\.19\.1") { throw "Stopping A disturbed B or C" }
    Write-Output "[PASS] env-b and env-c unaffected after stopping env-a"

    # Occupy port 28601 externally -> daemon must refuse PORT_IN_USE without changing fixed port
    $extListener = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 28601)
    $extListener.Start()
    try {
        $conflictStart = Invoke-DaemonApi -Method "POST" -Path "/api/v1/environments/env-a/start" -Body @{}
        if ($conflictStart.status -ne 409 -or $conflictStart.json.error.code -ne "PORT_IN_USE") {
            throw "Expected 409 PORT_IN_USE on occupied port, got: $($conflictStart.raw)"
        }
        Write-Output "[PASS] External port 28601 conflict rejected (PORT_IN_USE), external listener untouched"
    } finally {
        $extListener.Stop()
    }

    # Warm restart A on the exact same port 28601
    $warmA = Invoke-DaemonApi -Method "POST" -Path "/api/v1/environments/env-a/start" -Body @{}
    if ($warmA.status -ne 200 -or -not $warmA.json.ok) { throw "Warm restart A failed: $($warmA.raw)" }
    Write-Output "[PASS] Warm restart env-a on same port 28601: pid=$($warmA.json.data.pid) ready=$($warmA.json.data.ready_ms)ms"

    # PID-reuse force-kill ownership guard: pass OUR PowerShell $PID -> daemon MUST refuse without killing us!
    $mismatchKill = Invoke-DaemonApi -Method "POST" -Path "/api/v1/environments/env-a/force-kill" -Body @{ override_pid = $PID }
    if ($mismatchKill.status -ne 409 -or $mismatchKill.json.error.code -ne "CONFLICT_OPERATION") {
        throw "Force-kill ownership guard did not reject mismatched PID: $($mismatchKill.raw)"
    }
    Write-Output "[PASS] Force-kill ownership guard rejected PID-reuse mismatch safely"

    Write-Output "=== [7/7] Global shutdown (blocks new starts, gracefully exits all 3 instances, removes endpoint) ==="
    $shut = Invoke-DaemonApi -Method "POST" -Path "/api/v1/shutdown" -Body @{ timeout_secs = 30 }
    if ($shut.status -ne 200 -or -not $shut.json.data.exiting) {
        throw "Global shutdown failed: $($shut.raw)"
    }
    $daemonProc.WaitForExit(10000) | Out-Null
    if (-not $daemonProc.HasExited -or $daemonProc.ExitCode -ne 0) {
        throw "Daemon did not exit cleanly: hasExited=$($daemonProc.HasExited) code=$($daemonProc.ExitCode)"
    }
    if (Test-Path $endpointPath) { throw "daemon-endpoint.json was not cleaned up on shutdown" }
    $leftoverPorts = Get-NetTCPConnection -LocalPort 28601,28602,28603 -State Listen -ErrorAction SilentlyContinue
    if ($leftoverPorts) { throw "Managed ports still listening after global shutdown!" }
    Write-Output "[PASS] Global shutdown cleanly stopped all 3 instances, released all ports, and exited daemon (code=0)"

    $report = [pscustomobject]@{
        runId             = $RunId
        utc               = (Get-Date).ToUniversalTime().ToString("o")
        daemonSingleMutex = $true
        ipcAuthAndOrigin  = $true
        parallelPids      = $pids
        warmRestartMs     = $warmA.json.data.ready_ms
        gracefulStopA     = $stopA.json.data
        portConflictGuard = $true
        forceKillPidGuard = $true
        browserIsolation  = ($browserJson | ConvertFrom-Json)
        globalShutdown    = $shut.json.data
    }
    $reportPath = Join-Path $evDir "s05-verify-report.json"
    $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $reportPath -Encoding UTF8
    Write-Output "=== S05 VERIFY COMPLETE: $reportPath ==="
} finally {
    if ($daemonProc -and -not $daemonProc.HasExited) {
        try { Invoke-DaemonApi -Method "POST" -Path "/api/v1/shutdown" -Body @{ timeout_secs = 15 } | Out-Null } catch {}
        Start-Sleep -Seconds 2
        if (-not $daemonProc.HasExited) { Stop-Process -Id $daemonProc.Id -Force -ErrorAction SilentlyContinue }
    }
}
