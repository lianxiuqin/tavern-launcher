param(
    [Parameter(Mandatory = $false)]
    [string]$OutDir = (Join-Path $env:LOCALAPPDATA ("TavernLauncher\evidence\" + (Get-Date -Format "yyyyMMdd-HHmm") + "-s10-s11-verify")),

    [Parameter(Mandatory = $false)]
    [string]$BuildDir = ""
)

$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$launcherRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$buildOut = if ($BuildDir) { $BuildDir } else { Join-Path $OutDir "build" }
if (-not (Test-Path -LiteralPath (Join-Path $buildOut "windows-x64\tavern-daemon.exe"))) {
    powershell -ExecutionPolicy Bypass -File (Join-Path $launcherRoot "packaging\build.ps1") -OutDir $buildOut -SkipChecks | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Build failed" }
}

$daemonExe = Join-Path $buildOut "windows-x64\tavern-daemon.exe"
$cliExe = Join-Path $buildOut "windows-x64\tavern-cli.exe"
$replayRoot = Join-Path $env:LOCALAPPDATA "TavernLauncher\replay"
$nodeExe = Join-Path $replayRoot "node.exe"
$stockDir = Join-Path $replayRoot "stock"

function Write-Utf8NoBom([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, $Text, (New-Object System.Text.UTF8Encoding($false)))
}

function Invoke-ApiRaw([string]$Method, [string]$Url, [hashtable]$Headers, [string]$Body = $null) {
    try {
        $params = @{
            Method      = $Method
            Uri         = $Url
            Headers     = $Headers
            UseBasicParsing = $true
            TimeoutSec  = 120
        }
        if ($Method -ne "GET" -and $Body.Length -gt 0) {
            $params["Body"] = ([System.Text.Encoding]::UTF8.GetBytes($Body))
            $params["ContentType"] = "application/json; charset=utf-8"
        }
        $resp = Invoke-WebRequest @params
        return [pscustomobject]@{ status = [int]$resp.StatusCode; body = $resp.Content }
    } catch {
        $webResp = $_.Exception.Response
        if ($webResp) {
            $code = [int]$webResp.StatusCode
            $sr = New-Object System.IO.StreamReader($webResp.GetResponseStream())
            $txt = $sr.ReadToEnd()
            $sr.Close()
            return [pscustomobject]@{ status = $code; body = $txt }
        }
        throw
    }
}

$work = Join-Path $OutDir "work"
$profA = Join-Path $work "pc1"
$profB = Join-Path $work "pc2"
$envADir = Join-Path $work "env-a"
$envBDir = Join-Path $work "env-b"
New-Item -ItemType Directory -Force -Path $profA, $profB, "$envADir\program", "$envADir\data", "$envBDir\program", "$envBDir\data" | Out-Null
cmd /c mklink /J "$envADir\program\stock" "$stockDir" | Out-Null
cmd /c mklink /J "$envBDir\program\stock" "$stockDir" | Out-Null

$p1 = $null; $p2 = $null
try {
    Write-Host "=== [1/6] Launch two PCs with IDENTICAL display name and verify distinct cryptographic identities ==="
    $p1 = Start-Process -FilePath $daemonExe -ArgumentList @("--profile-dir", $profA, "--node-exe", $nodeExe, "--host-name", "My-Gaming-PC", "--lan-bind", "127.0.0.1:0") -PassThru -WindowStyle Hidden
    $null = $p1.Handle
    $p2 = Start-Process -FilePath $daemonExe -ArgumentList @("--profile-dir", $profB, "--node-exe", $nodeExe, "--host-name", "My-Gaming-PC", "--lan-bind", "127.0.0.1:0") -PassThru -WindowStyle Hidden
    $null = $p2.Handle

    foreach ($pf in @($profA, $profB)) {
        $ok = $false
        for ($i = 0; $i -lt 50; $i++) {
            if (Test-Path -LiteralPath (Join-Path $pf "daemon-endpoint.json")) { $ok = $true; break }
            Start-Sleep -Milliseconds 100
        }
        if (-not $ok) { throw "daemon-endpoint.json missing in $pf" }
    }
    $ep1 = Get-Content -Raw (Join-Path $profA "daemon-endpoint.json") | ConvertFrom-Json
    $ep2 = Get-Content -Raw (Join-Path $profB "daemon-endpoint.json") | ConvertFrom-Json
    $h1 = @{ "X-Tavern-Control-Token" = $ep1.token }
    $h2 = @{ "X-Tavern-Control-Token" = $ep2.token }

    $devInfo1 = (Invoke-ApiRaw "GET" "http://$($ep1.addr)/api/v1/pairing/devices" $h1).body | ConvertFrom-Json
    $devInfo2 = (Invoke-ApiRaw "GET" "http://$($ep2.addr)/api/v1/pairing/devices" $h2).body | ConvertFrom-Json
    $lan1 = $devInfo1.data.lan_addr
    $lan2 = $devInfo2.data.lan_addr
    if (-not $lan1 -or -not $lan2) { throw "Expected active LAN gateway addresses" }
    if ($devInfo1.data.host.host_id -eq $devInfo2.data.host.host_id) { throw "Two PCs must have distinct host_id" }
    if ($devInfo1.data.host.public_key_base64 -eq $devInfo2.data.host.public_key_base64) { throw "Two PCs must have distinct Ed25519 keys" }
    Write-Host "PC1=$($devInfo1.data.host.host_id) ($lan1) vs PC2=$($devInfo2.data.host.host_id) ($lan2): PASS"

    # Shut down PC2 now that multi-PC distinct identity is verified
    Invoke-ApiRaw "POST" "http://$($ep2.addr)/api/v1/shutdown" $h2 "{}" | Out-Null
    $p2.WaitForExit(10000) | Out-Null

    Write-Host "=== [2/6] Verify ordinary browser / cross-origin rejected on LAN gateway ==="
    $browserHit = Invoke-ApiRaw "GET" "http://$lan1/lan/v1/host-identity" @{}
    if ($browserHit.status -ne 403) { throw "Expected 403 for ordinary browser, got $($browserHit.status)" }
    $corsHit = Invoke-ApiRaw "GET" "http://$lan1/lan/v1/host-identity" @{ "X-Tavern-Client" = "android-apk"; "Origin" = "http://evil.example" }
    if ($corsHit.status -ne 403) { throw "Expected 403 for Origin header, got $($corsHit.status)" }
    $apkId = Invoke-ApiRaw "GET" "http://$lan1/lan/v1/host-identity" @{ "X-Tavern-Client" = "android-apk" }
    if ($apkId.status -ne 200) { throw "Expected 200 for APK host-identity, got $($apkId.status)" }
    Write-Host "Browser & cross-origin rejection: PASS"

    Write-Host "=== [3/6] Create env-a (28911) and env-b (28912) - default LAN share OFF ==="
    $cA = Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/environments" $h1 (@{ env_id = "env-a"; display_name = "酒馆甲"; program_root = "$envADir\program"; data_root = "$envADir\data"; fixed_port = 28911 } | ConvertTo-Json)
    $cB = Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/environments" $h1 (@{ env_id = "env-b"; display_name = "酒馆乙"; program_root = "$envBDir\program"; data_root = "$envBDir\data"; fixed_port = 28912 } | ConvertTo-Json)
    if ($cA.status -ne 200 -or $cB.status -ne 200) { throw "Failed to create environments" }
    if (($cA.body | ConvertFrom-Json).data.lan_shared -ne $false) { throw "Expected lan_shared=false by default" }

    Write-Host "=== [4/6] Pair Standard device & Admin device via real Ed25519 QR invites + negative tests ==="
    $stdKey = (& $cliExe gen-device-key "Phone-Standard" | ConvertFrom-Json).data
    $admKey = (& $cliExe gen-device-key "Phone-Admin" | ConvertFrom-Json).data

    # Expired invite rejection
    $expInv = ((Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/pairing/invite" $h1 '{"ttl_secs":0}').body | ConvertFrom-Json).data
    Start-Sleep -Seconds 2
    $expInvPath = Join-Path $work "exp-invite.json"
    Write-Utf8NoBom $expInvPath ($expInv | ConvertTo-Json -Depth 6)
    $expClaim = (& $cliExe sign-pair-claim $expInvPath $stdKey.device_id $stdKey.device_name $stdKey.secret_key_base64 | ConvertFrom-Json).data
    $expRes = Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/pairing/confirm" $h1 (@{ claim = $expClaim; grant_admin = $false; allowed_env_ids = @("env-a") } | ConvertTo-Json -Depth 8)
    if ($expRes.status -ne 403) { throw "Expected 403 for expired invite, got $($expRes.status)" }

    # Valid pairing for Standard device (grant_admin=false, allowed env-a only)
    $inv1 = ((Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/pairing/invite" $h1 '{"ttl_secs":180}').body | ConvertFrom-Json).data
    $inv1Path = Join-Path $work "inv1.json"
    Write-Utf8NoBom $inv1Path ($inv1 | ConvertTo-Json -Depth 6)
    $claim1 = (& $cliExe sign-pair-claim $inv1Path $stdKey.device_id $stdKey.device_name $stdKey.secret_key_base64 | ConvertFrom-Json).data
    $conf1 = Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/pairing/confirm" $h1 (@{ claim = $claim1; grant_admin = $false; allowed_env_ids = @("env-a") } | ConvertTo-Json -Depth 8)
    if ($conf1.status -ne 200) { throw "Standard pairing failed: $($conf1.body)" }

    # One-time invite reuse rejection
    $reuseRes = Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/pairing/confirm" $h1 (@{ claim = $claim1; grant_admin = $false; allowed_env_ids = @("env-a") } | ConvertTo-Json -Depth 8)
    if ($reuseRes.status -ne 403) { throw "Expected 403 for reused invite, got $($reuseRes.status)" }

    # Valid pairing for Admin device (grant_admin=true)
    $inv2 = ((Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/pairing/invite" $h1 '{"ttl_secs":180}').body | ConvertFrom-Json).data
    $inv2Path = Join-Path $work "inv2.json"
    Write-Utf8NoBom $inv2Path ($inv2 | ConvertTo-Json -Depth 6)
    $claim2 = (& $cliExe sign-pair-claim $inv2Path $admKey.device_id $admKey.device_name $admKey.secret_key_base64 | ConvertFrom-Json).data
    $conf2 = Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/pairing/confirm" $h1 (@{ claim = $claim2; grant_admin = $true; allowed_env_ids = @() } | ConvertTo-Json -Depth 8)
    if ($conf2.status -ne 200) { throw "Admin pairing failed: $($conf2.body)" }

    # Challenge-response auth for both devices + replay rejection
    function Auth-Device($devKey, [string]$tag) {
        $chRes = Invoke-ApiRaw "POST" "http://$lan1/lan/v1/auth/challenge" @{ "X-Tavern-Client" = "android-apk" } (@{ device_id = $devKey.device_id } | ConvertTo-Json)
        if ($chRes.status -ne 200) { throw "Challenge failed for $tag" }
        $ch = ($chRes.body | ConvertFrom-Json).data
        $chPath = Join-Path $work "ch-$tag.json"
        Write-Utf8NoBom $chPath ($ch | ConvertTo-Json -Depth 6)
        $sigResp = (& $cliExe sign-auth-challenge $chPath $devKey.secret_key_base64 | ConvertFrom-Json).data
        $verBody = ($sigResp | ConvertTo-Json -Depth 6)
        $verRes = Invoke-ApiRaw "POST" "http://$lan1/lan/v1/auth/verify" @{ "X-Tavern-Client" = "android-apk" } $verBody
        if ($verRes.status -ne 200) { throw "Verify failed for ${tag}: $($verRes.body)" }
        # Replay test
        $replay = Invoke-ApiRaw "POST" "http://$lan1/lan/v1/auth/verify" @{ "X-Tavern-Client" = "android-apk" } $verBody
        if ($replay.status -ne 403) { throw "Expected 403 on challenge replay for $tag, got $($replay.status)" }
        return ($verRes.body | ConvertFrom-Json).data.session_token
    }

    $stdTok = Auth-Device $stdKey "std"
    $admTok = Auth-Device $admKey "adm"
    $hStd = @{ "X-Tavern-Client" = "android-apk"; "X-Tavern-Session" = $stdTok }
    $hAdm = @{ "X-Tavern-Client" = "android-apk"; "X-Tavern-Session" = $admTok }
    Write-Host "Ed25519 pairing, invite expiry/reuse, challenge-response & replay rejection: PASS"

    Write-Host "=== [5/6] Verify S11 Permission Matrix, Concurrent Admin+Desktop Start, and Live ST Reverse Proxy ==="
    # Standard device blocked from admin actions
    $stdStart = Invoke-ApiRaw "POST" "http://$lan1/lan/v1/admin/environments/env-a/start" $hStd "{}"
    if ($stdStart.status -ne 403) { throw "Standard device must be blocked from starting env" }
    $stdLogs = Invoke-ApiRaw "GET" "http://$lan1/lan/v1/admin/faults" $hStd
    if ($stdLogs.status -ne 403) { throw "Standard device must be blocked from viewing admin faults" }

    # Concurrent Desktop + Mobile Admin start on env-a -> strictly ONE ST process!
    $jobDesk = Start-Job -ScriptBlock {
        param($url, $tok)
        Invoke-RestMethod -Method POST -Uri $url -Headers @{ "X-Tavern-Control-Token" = $tok } -Body "{}" -ContentType "application/json" -TimeoutSec 120
    } -ArgumentList "http://$($ep1.addr)/api/v1/environments/env-a/start", $ep1.token
    Start-Sleep -Milliseconds 150
    $admStartRes = Invoke-ApiRaw "POST" "http://$lan1/lan/v1/admin/environments/env-a/start" $hAdm "{}"
    $deskStartRes = Receive-Job -Job $jobDesk -Wait
    Remove-Job $jobDesk
    if ($admStartRes.status -ne 200) { throw "Admin concurrent start failed: $($admStartRes.body)" }
    $admOutcome = ($admStartRes.body | ConvertFrom-Json).data.outcome
    $deskOutcome = $deskStartRes.data.outcome
    Write-Host "Concurrent start outcomes: desktop=$deskOutcome, mobile_admin=$admOutcome"
    if (-not (($deskOutcome -eq "accepted" -and $admOutcome -eq "reused") -or ($deskOutcome -eq "reused" -and $admOutcome -eq "accepted"))) {
        throw "Expected one accepted and one reused, got desktop=$deskOutcome admin=$admOutcome"
    }

    # Wait until env-a is fully running (in case reused returned while starting)
    $runningOk = $false
    for ($i = 0; $i -lt 120; $i++) {
        $stSnap = (Invoke-ApiRaw "GET" "http://$($ep1.addr)/api/v1/environments" $h1).body | ConvertFrom-Json
        if ($stSnap.data.environments.'env-a'.state -eq "running") { $runningOk = $true; break }
        Start-Sleep -Milliseconds 500
    }
    if (-not $runningOk) { throw "env-a did not reach running state" }

    # While lan_shared=false: Standard sees 0 envs & proxy denied; Admin sees both envs!
    $stdList0 = ((Invoke-ApiRaw "GET" "http://$lan1/lan/v1/environments" $hStd).body | ConvertFrom-Json).data.environments
    $admList0 = ((Invoke-ApiRaw "GET" "http://$lan1/lan/v1/environments" $hAdm).body | ConvertFrom-Json).data.environments
    if (($stdList0.PSObject.Properties | Measure-Object).Count -ne 0) { throw "Standard device should see 0 envs before sharing" }
    if (($admList0.PSObject.Properties | Measure-Object).Count -ne 2) { throw "Admin device should see all 2 envs even before sharing" }
    $proxyBlocked = Invoke-ApiRaw "GET" "http://$lan1/lan/v1/tavern/env-a/version" $hStd
    if ($proxyBlocked.status -ne 403) { throw "Expected 403 before LAN share enabled, got $($proxyBlocked.status)" }

    # Admin enables LAN share on env-a -> Standard device enters live ST 1.19.1 via reverse proxy!
    $shOn = Invoke-ApiRaw "POST" "http://$lan1/lan/v1/admin/environments/env-a/toggle-lan-share" $hAdm '{"enabled":true}'
    if ($shOn.status -ne 200) { throw "Admin toggle-lan-share failed" }
    $proxyOk = Invoke-ApiRaw "GET" "http://$lan1/lan/v1/tavern/env-a/version" $hStd
    if ($proxyOk.status -ne 200 -or $proxyOk.body -notmatch "1\.19\.1") {
        throw "Live LAN reverse proxy to ST 1.19.1 failed: status=$($proxyOk.status) body=$($proxyOk.body)"
    }
    Write-Host "Live LAN reverse proxy to ST 1.19.1 /version: PASS ($($proxyOk.body.Trim()))"

    Write-Host "=== [6/6] Verify Grant-Without-Repairing, Instant Revoke, Share Toggle Preview, Unpair, and Admin Shutdown Confirmation ==="
    # Grant Standard device access to env-b without re-pairing + enable env-b share
    (Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/pairing/devices/$($stdKey.device_id)/grant-env" $h1 '{"env_id":"env-b"}').status | Out-Null
    (Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/environments/env-b/toggle-lan-share" $h1 '{"enabled":true}').status | Out-Null
    $stdList2 = ((Invoke-ApiRaw "GET" "http://$lan1/lan/v1/environments" $hStd).body | ConvertFrom-Json).data.environments
    if (($stdList2.PSObject.Properties | Measure-Object).Count -ne 2) { throw "Expected Standard device to see 2 envs after grant" }

    # Revoke env-a only -> env-a proxy immediately 403, env-b still visible!
    Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/pairing/devices/$($stdKey.device_id)/revoke-env" $h1 '{"env_id":"env-a"}' | Out-Null
    $revokedProxy = Invoke-ApiRaw "GET" "http://$lan1/lan/v1/tavern/env-a/version" $hStd
    if ($revokedProxy.status -ne 403) { throw "Expected immediate 403 after revoking env-a" }
    $stdListAfterRevoke = ((Invoke-ApiRaw "GET" "http://$lan1/lan/v1/environments" $hStd).body | ConvertFrom-Json).data.environments
    if (($stdListAfterRevoke.PSObject.Properties.Name) -ne "env-b") { throw "Expected only env-b to remain visible" }

    # Disable share on env-b and preview restored devices before re-enabling
    Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/environments/env-b/toggle-lan-share" $h1 '{"enabled":false}' | Out-Null
    $preview = ((Invoke-ApiRaw "GET" "http://$($ep1.addr)/api/v1/environments/env-b/share-restore-preview" $h1).body | ConvertFrom-Json).data.will_restore_devices
    if ($preview.Count -lt 2) { throw "Expected both Standard and Admin in share-restore-preview" }

    # Unpair Standard device -> immediately invalidates Standard session while Admin stays valid!
    Invoke-ApiRaw "POST" "http://$($ep1.addr)/api/v1/pairing/devices/$($stdKey.device_id)/unpair" $h1 "{}" | Out-Null
    $stdAfterUnpair = Invoke-ApiRaw "GET" "http://$lan1/lan/v1/environments" $hStd
    if ($stdAfterUnpair.status -ne 401 -and $stdAfterUnpair.status -ne 403) { throw "Expected 401/403 after unpair" }
    $admStillOk = Invoke-ApiRaw "GET" "http://$lan1/lan/v1/admin/faults" $hAdm
    if ($admStillOk.status -ne 200) { throw "Admin session must remain unaffected after unpairing Standard device" }

    # Admin global shutdown requires explicit confirmed=true
    $noConf = Invoke-ApiRaw "POST" "http://$lan1/lan/v1/admin/shutdown" $hAdm "{}"
    if ($noConf.status -ne 400) { throw "Expected 400 when Admin global shutdown lacks confirmed=true" }
    $yesConf = Invoke-ApiRaw "POST" "http://$lan1/lan/v1/admin/shutdown" $hAdm '{"confirmed":true}'
    if ($yesConf.status -ne 200) { throw "Admin confirmed global shutdown failed: $($yesConf.body)" }
    $p1.WaitForExit(15000) | Out-Null

    $report = [ordered]@{
        stage = "S10_S11"
        timestamp = (Get-Date -Format "o")
        multi_pc_same_name_distinct_identity = $true
        browser_and_cors_blocked = $true
        default_lan_share_off = $true
        expired_and_reused_invite_blocked = $true
        challenge_replay_blocked = $true
        standard_admin_matrix_enforced = $true
        concurrent_desktop_admin_start_single_instance = [ordered]@{
            desktop_outcome = $deskOutcome
            mobile_admin_outcome = $admOutcome
        }
        live_st_reverse_proxy_ok = $true
        grant_without_repairing_ok = $true
        instant_single_env_revoke_ok = $true
        share_restore_preview = $preview
        unpair_isolated_other_devices = $true
        admin_shutdown_single_confirmation_enforced = $true
        status = "PASS"
    }
    $reportPath = Join-Path $OutDir "s10-s11-verify-report.json"
    Write-Utf8NoBom $reportPath ($report | ConvertTo-Json -Depth 6)
    Write-Host "S10/S11 Live Verification PASSED! Report: $reportPath"
} finally {
    if ($p1 -and -not $p1.HasExited) { Stop-Process -Id $p1.Id -Force -ErrorAction SilentlyContinue }
    if ($p2 -and -not $p2.HasExited) { Stop-Process -Id $p2.Id -Force -ErrorAction SilentlyContinue }
}
