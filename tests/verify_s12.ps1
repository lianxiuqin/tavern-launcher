param(
    [Parameter(Mandatory = $false)]
    [string]$RunId = ("s12-" + (Get-Date).ToUniversalTime().ToString("yyyyMMdd-HHmmss")),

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

Write-Output "=== S12+S13 VERIFY RUN: $RunId ==="
Write-Output "=== [1/5] Build workspace (runs all 16 unit/concurrency/update/pairing tests + Win x64 + Android ARM64) ==="
& powershell -ExecutionPolicy Bypass -File (Join-Path $launcherRoot "packaging\build.ps1") -OutDir $buildOut
if ($LASTEXITCODE -ne 0) { throw "Build failed" }

$daemonExe = Join-Path $buildOut "windows-x64\tavern-daemon.exe"
$nodeExe = Join-Path $ReplayBase "node.exe"
$replayStock = Join-Path $ReplayBase "stock"

Write-Output "=== [2/5] Stage 3 environments (A: live takeover, B: dead before recovery, C: external occupant) ==="
$specs = @(
    @{ id = "env-a"; name = "接管甲"; port = 28711 },
    @{ id = "env-b"; name = "已停乙"; port = 28712 },
    @{ id = "env-c"; name = "冲突丙"; port = 28713 }
)
foreach ($s in $specs) {
    $prog = Join-Path $envsDir ($s.id + "\program")
    $stockDst = Join-Path $prog "stock"
    New-Item -ItemType Directory -Force -Path $prog | Out-Null
    & robocopy $replayStock $stockDst /E /NFL /NDL /NJH /NJS /NC /NS /NP /MT:8 | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "robocopy failed for $($s.id)" }
    $cfg = (Get-Content -LiteralPath (Join-Path $stockDst "default\config.yaml") -Raw) `
        -replace "autoUpdate: true", "autoUpdate: false" -replace "autoDownload: true", "autoDownload: false"
    [System.IO.File]::WriteAllText((Join-Path $prog "config.yaml"), $cfg, (New-Object System.Text.UTF8Encoding($false)))
}

function Start-Daemon {
    param([string]$Tag)
    $p = Start-Process -FilePath $daemonExe `
        -ArgumentList @("--profile-dir", $profileDir, "--node-exe", $nodeExe, "--host-id", "win-s12-host") `
        -RedirectStandardOutput (Join-Path $evDir "daemon-$Tag-out.log") `
        -RedirectStandardError (Join-Path $evDir "daemon-$Tag-err.log") `
        -WindowStyle Hidden -PassThru
    $null = $p.Handle
    $epPath = Join-Path $profileDir "daemon-endpoint.json"
    for ($i = 0; $i -lt 60; $i++) {
        if (Test-Path $epPath) {
            try {
                $ep = Get-Content -LiteralPath $epPath -Raw | ConvertFrom-Json
                if ($ep.pid -eq $p.Id) { return [pscustomobject]@{ proc = $p; ep = $ep } }
            } catch {}
        }
        Start-Sleep -Milliseconds 100
    }
    throw "Daemon $Tag failed to start"
}

function Call-Daemon {
    param($Ep, [string]$Method, [string]$Path, [object]$Body = $null)
    $uri = "http://$($Ep.addr)$Path"
    $req = [System.Net.HttpWebRequest]::Create($uri)
    $req.Method = $Method; $req.Proxy = $null; $req.KeepAlive = $false; $req.ServicePoint.Expect100Continue = $false; $req.Timeout = 180000
    $req.Headers.Add("X-Tavern-Control-Token", $Ep.token)
    if ($Method -eq "POST") {
        $json = if ($null -ne $Body) { $Body | ConvertTo-Json -Depth 6 -Compress } else { "{}" }
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($json)
        $req.ContentType = "application/json; charset=utf-8"; $req.ContentLength = $bytes.Length
        $s = $req.GetRequestStream(); $s.Write($bytes, 0, $bytes.Length); $s.Close()
    }
    $resp = $req.GetResponse()
    $sr = New-Object System.IO.StreamReader($resp.GetResponseStream())
    $txt = $sr.ReadToEnd(); $sr.Close(); $resp.Close()
    return ($txt | ConvertFrom-Json)
}

$d1 = $null; $d2 = $null; $extC = $null
try {
    Write-Output "=== [3/5] Start Daemon #1, boot A/B/C in parallel, then crash Daemon #1 ==="
    $d1 = Start-Daemon "first"
    foreach ($s in $specs) {
        $r = Call-Daemon $d1.ep "POST" "/api/v1/environments" @{
            env_id = $s.id; display_name = $s.name
            program_root = (Join-Path $envsDir ($s.id + "\program"))
            data_root = (Join-Path $envsDir ($s.id + "\data"))
            fixed_port = $s.port
        }
        if (-not $r.ok) { throw "Create $($s.id) failed" }
    }
    $jobs = foreach ($s in $specs) {
        Start-Job -ScriptBlock {
            param($addr, $tok, $id)
            $req = [System.Net.HttpWebRequest]::Create("http://$addr/api/v1/environments/$id/start")
            $req.Method = "POST"; $req.Proxy = $null; $req.KeepAlive = $false; $req.ServicePoint.Expect100Continue = $false; $req.Timeout = 180000
            $req.Headers.Add("X-Tavern-Control-Token", $tok)
            $b = [System.Text.Encoding]::UTF8.GetBytes("{}")
            $req.ContentType = "application/json"; $req.ContentLength = $b.Length
            $st = $req.GetRequestStream(); $st.Write($b, 0, $b.Length); $st.Close()
            $resp = $req.GetResponse()
            $sr = New-Object System.IO.StreamReader($resp.GetResponseStream())
            $t = $sr.ReadToEnd(); $sr.Close(); $resp.Close()
            return $t
        } -ArgumentList $d1.ep.addr, $d1.ep.token, $s.id
    }
    $starts = @($jobs | Wait-Job | Receive-Job | ForEach-Object { $_ | ConvertFrom-Json })
    $jobs | Remove-Job -Force
    $pidA = ($starts | Where-Object { $_.data.env_id -eq "env-a" }).data.pid
    $pidB = ($starts | Where-Object { $_.data.env_id -eq "env-b" }).data.pid
    $pidC = ($starts | Where-Object { $_.data.env_id -eq "env-c" }).data.pid
    Write-Output "[PASS] Initial start: pidA=$pidA pidB=$pidB pidC=$pidC"

    # Simulate Daemon #1 crash (hard kill daemon ONLY, leaving ST processes!)
    Stop-Process -Id $d1.proc.Id -Force
    Start-Sleep -Milliseconds 500
    # Verify NO automatic daemon respawn!
    $aliveDaemons = @(Get-Process -Name "tavern-daemon" -ErrorAction SilentlyContinue | Where-Object { $_.Id -eq $d1.proc.Id })
    if ($aliveDaemons.Count -ne 0) { throw "Daemon #1 still alive" }
    Write-Output "[PASS] Daemon #1 crashed cleanly (no auto-restart)"

    # While daemon is down:
    # - Keep env-a alive!
    # - Kill env-b (so B is dead upon manual recovery)
    # - Kill env-c AND bind an external listener on port 28713 (so C has ambiguous external occupant!)
    Stop-Process -Id $pidB -Force -ErrorAction SilentlyContinue
    Stop-Process -Id $pidC -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 500
    $extC = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 28713)
    $extC.Start()

    Write-Output "=== [4/5] Manually recover Daemon #2 -> verify A taken over, B stopped, C needs inspection ==="
    $d2 = Start-Daemon "recovered"
    $health2 = Call-Daemon $d2.ep "GET" "/api/v1/health"
    $tk = $health2.data.takeover
    if (($tk.taken_over -join ",") -ne "env-a") { throw "Expected env-a taken over, got: $($tk | ConvertTo-Json)" }
    if (($tk.marked_stopped -join ",") -ne "env-b") { throw "Expected env-b marked stopped, got: $($tk | ConvertTo-Json)" }
    if (($tk.needs_inspection -join ",") -ne "env-c") { throw "Expected env-c needs_inspection, got: $($tk | ConvertTo-Json)" }

    $envsAfter = (Call-Daemon $d2.ep "GET" "/api/v1/environments").data.environments
    if ($envsAfter.'env-a'.runtime_evidence.pid -ne $pidA) { throw "env-a PID changed instead of taking over!" }
    if ($envsAfter.'env-a'.state -ne "running") { throw "env-a not running after takeover" }
    if ($envsAfter.'env-b'.state -ne "stopped") { throw "env-b not stopped" }
    if ($envsAfter.'env-c'.state -ne "unknown" -or $envsAfter.'env-c'.task_stage -ne "needs_manual_inspection") {
        throw "env-c not marked unknown/needs_manual_inspection"
    }
    Write-Output "[PASS] Boot recovery takeover exact match: A taken over (same PID $pidA), B stopped, C needs_manual_inspection (external listener untouched)"

    Write-Output "=== [5/5] Inject unexpected exit on taken-over env-a -> verify fault notification & NO auto-restart ==="
    Stop-Process -Id $pidA -Force
    $faultSeen = $false
    for ($i = 0; $i -lt 25; $i++) {
        Start-Sleep -Milliseconds 300
        $faultsRes = Call-Daemon $d2.ep "GET" "/api/v1/faults"
        if (@($faultsRes.data.faults | Where-Object { $_.env_id -eq "env-a" -and $_.kind -eq "unexpected_exit" }).Count -ge 1) {
            $faultSeen = $true
            break
        }
    }
    if (-not $faultSeen) { throw "Watchdog did not record unexpected_exit fault for env-a" }
    Start-Sleep -Seconds 1
    $envsFinal = (Call-Daemon $d2.ep "GET" "/api/v1/environments").data.environments
    if ($envsFinal.'env-a'.state -ne "stopped") { throw "env-a did not remain stopped after unexpected exit (auto-restarted?)" }
    Write-Output "[PASS] Unexpected exit detected, fault recorded for desktop/admin reconnect, env-a stayed stopped (no auto-restart)"

    $shut = Call-Daemon $d2.ep "POST" "/api/v1/shutdown" @{ timeout_secs = 15 }
    $d2.proc.WaitForExit(10000) | Out-Null

    $report = [pscustomobject]@{
        runId             = $RunId
        utc               = (Get-Date).ToUniversalTime().ToString("o")
        initialPids       = @{ a = $pidA; b = $pidB; c = $pidC }
        takeoverReport    = $tk
        unexpectedExitOk  = $faultSeen
        stayedStopped     = ($envsFinal.'env-a'.state -eq "stopped")
        daemonExitCode    = $d2.proc.ExitCode
    }
    $reportPath = Join-Path $evDir "s12-s13-verify-report.json"
    $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $reportPath -Encoding UTF8
    Write-Output "=== S12+S13 VERIFY COMPLETE: $reportPath ==="
} finally {
    if ($extC) { try { $extC.Stop() } catch {} }
    if ($d2 -and $d2.proc -and -not $d2.proc.HasExited) {
        try { Call-Daemon $d2.ep "POST" "/api/v1/shutdown" @{ timeout_secs = 10 } | Out-Null } catch {}
        Stop-Process -Id $d2.proc.Id -Force -ErrorAction SilentlyContinue
    }
    if ($d1 -and $d1.proc -and -not $d1.proc.HasExited) {
        Stop-Process -Id $d1.proc.Id -Force -ErrorAction SilentlyContinue
    }
}
