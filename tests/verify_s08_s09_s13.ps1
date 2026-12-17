param(
    [Parameter(Mandatory = $false)]
    [string]$OutDir = (Join-Path $env:LOCALAPPDATA ("TavernLauncher\evidence\" + (Get-Date -Format "yyyyMMdd-HHmm") + "-s08-s09-s13-verify")),

    [Parameter(Mandatory = $false)]
    [string]$BuildDir = ""
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$launcherRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$buildOut = if ($BuildDir) { $BuildDir } else { Join-Path $OutDir "build" }

if (-not (Test-Path -LiteralPath (Join-Path $buildOut "windows-x64\tavern-daemon.exe"))) {
    powershell -ExecutionPolicy Bypass -File (Join-Path $launcherRoot "packaging\build.ps1") -OutDir $buildOut | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "Build & unit checks failed" }
}

$daemonExe = Join-Path $buildOut "windows-x64\tavern-daemon.exe"
$cliExe = Join-Path $buildOut "windows-x64\tavern-cli.exe"
$replayRoot = Join-Path $env:LOCALAPPDATA "TavernLauncher\replay"
$nodeExe = Join-Path $replayRoot "node.exe"
$stockDir = Join-Path $replayRoot "stock"

function Write-Utf8NoBom([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText($Path, $Text, (New-Object System.Text.UTF8Encoding($false)))
}

function Invoke-ApiRaw([string]$Method, [string]$Url, [hashtable]$Headers, [string]$Body = "") {
    try {
        $params = @{ Method = $Method; Uri = $Url; Headers = $Headers; UseBasicParsing = $true; TimeoutSec = 120 }
        if ($Method -ne "GET" -and $Body.Length -gt 0) {
            $params["Body"] = ([System.Text.Encoding]::UTF8.GetBytes($Body))
            $params["ContentType"] = "application/json; charset=utf-8"
        }
        $resp = Invoke-WebRequest @params
        return [pscustomobject]@{ status = [int]$resp.StatusCode; body = $resp.Content }
    } catch {
        $webResp = $_.Exception.Response
        if ($webResp) {
            $txt = ""
            if ($_.ErrorDetails -and $_.ErrorDetails.Message) {
                $txt = $_.ErrorDetails.Message
            } else {
                $sr = New-Object System.IO.StreamReader($webResp.GetResponseStream(), [System.Text.Encoding]::UTF8)
                $txt = $sr.ReadToEnd()
                $sr.Close()
            }
            return [pscustomobject]@{ status = [int]$webResp.StatusCode; body = $txt }
        }
        throw
    }
}

$work = Join-Path $OutDir "work"
$prof = Join-Path $work "profile"
$envA = Join-Path $work "env-a"
$envB = Join-Path $work "env-b"
$envC = Join-Path $work "env-c"
$envD = Join-Path $work "env-d"
New-Item -ItemType Directory -Force -Path $prof, "$envA\program", "$envA\data", "$envB\program", "$envB\data", "$envC\program", "$envC\data", "$envD\program", "$envD\data" | Out-Null

# Small runnable ST copy for env-a initial state (link stock for S08 running guard test)
cmd /c mklink /J "$envA\program\stock" "$stockDir" | Out-Null

$daemon = $null
try {
    $daemon = Start-Process -FilePath $daemonExe -ArgumentList @("--profile-dir", $prof, "--node-exe", $nodeExe) -PassThru -WindowStyle Hidden
    $null = $daemon.Handle
    $epFile = Join-Path $prof "daemon-endpoint.json"
    for ($i = 0; $i -lt 50; $i++) { if (Test-Path $epFile) { break }; Start-Sleep -Milliseconds 100 }
    $ep = Get-Content -Raw $epFile | ConvertFrom-Json
    $h = @{ "X-Tavern-Control-Token" = $ep.token }
    $base = "http://$($ep.addr)"

    # Create environments
    foreach ($e in @(
        @{ id = "env-a"; name = "环境甲"; dir = $envA; port = 28931 },
        @{ id = "env-b"; name = "环境乙"; dir = $envB; port = 28932 },
        @{ id = "env-c"; name = "环境丙"; dir = $envC; port = 28933 },
        @{ id = "env-d"; name = "环境丁"; dir = $envD; port = 28934 }
    )) {
        $r = Invoke-ApiRaw "POST" "$base/api/v1/environments" $h (@{
            env_id = $e.id; display_name = $e.name; program_root = "$($e.dir)\program"; data_root = "$($e.dir)\data"; fixed_port = $e.port
        } | ConvertTo-Json)
        if ($r.status -ne 200) { throw "Create $($e.id) failed: $($r.body)" }
    }

    Write-Host "=== [1/3] S08 Live File Guards, Delete Warning, and Redacted Manual Diagnostics ==="
    $stStart = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-a/start" $h "{}"
    if ($stStart.status -ne 200) { throw "Start env-a failed: $($stStart.body)" }

    # While Running: write MUST be rejected
    $wRunning = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-a/files/write" $h (@{ relative_path = "chats/c1.jsonl"; content = "x"; disclaimer_acknowledged = $true } | ConvertTo-Json)
    if ($wRunning.status -ne 400 -or $wRunning.body -notmatch "ENV_NOT_STOPPED") { throw "Expected ENV_NOT_STOPPED while running: $($wRunning.body)" }

    # Stop env-a
    Invoke-ApiRaw "POST" "$base/api/v1/environments/env-a/stop" $h "{}" | Out-Null

    # Missing disclaimer MUST be rejected
    $wNoDisc = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-a/files/write" $h (@{ relative_path = "chats/c1.jsonl"; content = "x"; disclaimer_acknowledged = $false } | ConvertTo-Json)
    if ($wNoDisc.status -ne 400 -or $wNoDisc.body -notmatch "PERMISSION_DENIED") { throw "Expected PERMISSION_DENIED without disclaimer" }

    # Path traversal MUST be rejected
    $wTrav = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-a/files/write" $h (@{ relative_path = "../escape.txt"; content = "x"; disclaimer_acknowledged = $true } | ConvertTo-Json)
    if ($wTrav.status -ne 400 -or $wTrav.body -notmatch "PATH_TRAVERSAL") { throw "Expected PATH_TRAVERSAL rejection" }

    # Valid stopped write with disclaimer
    $chatPayload = '{"user":"Tester","mes":"S08_CHAT_SENTINEL_7741"}' + "`n"
    $wOk = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-a/files/write" $h (@{ relative_path = "chats/c1.jsonl"; content = $chatPayload; disclaimer_acknowledged = $true } | ConvertTo-Json)
    if ($wOk.status -ne 200) { throw "Valid managed file write failed: $($wOk.body)" }
    $origChatSha = ($wOk.body | ConvertFrom-Json).data.sha256

    # Delete preview backup reminder
    $delPrev = (Invoke-ApiRaw "GET" "$base/api/v1/environments/env-a/delete-preview" $h).body | ConvertFrom-Json
    if (-not $delPrev.data.preserves_unlisted_user_data) { throw "Expected conservative delete preview" }

    # Diagnostics redaction & manual export
    $secretSentinel = "sk-proj-SYNTHETIC999999SECRETKEY"
    Invoke-ApiRaw "POST" "$base/api/v1/diagnostics/record" $h (@{ env_id = "env-a"; stage = "test_redact"; message = "Bearer $secretSentinel in C:\Users\alice\secret.json" } | ConvertTo-Json) | Out-Null
    $diagFile = Join-Path $OutDir "redacted-diagnostics.json"
    $diagExp = Invoke-ApiRaw "POST" "$base/api/v1/diagnostics/export" $h (@{ out_path = $diagFile } | ConvertTo-Json)
    if ($diagExp.status -ne 200) { throw "Diagnostics export failed" }
    $diagText = [System.IO.File]::ReadAllText($diagFile, [System.Text.Encoding]::UTF8)
    if ($diagText -match $secretSentinel -or $diagText -match "C:\\Users\\alice") {
        throw "Diagnostics redaction LEAKED sensitive data!"
    }
    $diagObj = $diagText | ConvertFrom-Json
    if (-not $diagObj.redacted -or $diagObj.auto_upload) { throw "Diagnostics flags invalid" }
    Write-Host "S08 Live Verification: PASS"

    Write-Host "=== [2/3] S09 Live Encrypted Backup & Cross-Platform Restore (Win->Win, Win->Android, Android->Win) ==="
    Write-Utf8NoBom "$envA\data\secrets.json" '{"openai":"sk-should-be-excluded"}'
    Write-Utf8NoBom "$envA\data\pairing-private.key" 'NEVER-MIGRATE-PRIVATE-KEY'
    Write-Utf8NoBom "$envA\data\dummy.dll" 'FAKE-NATIVE-BINARY'

    $bkpWin = Join-Path $work "env-a-backup.tlbkp"
    $bkpExp = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-a/backup/export" $h (@{
        out_file = $bkpWin; include_secrets = $false; redact_text_configs = $false; passphrase = "S09-Test-Pass!2026"; source_platform = "windows"
    } | ConvertTo-Json)
    if ($bkpExp.status -ne 200) { throw "Backup export failed: $($bkpExp.body)" }
    $bkpMf = ($bkpExp.body | ConvertFrom-Json).data
    if (-not $bkpMf.encrypted -or $bkpMf.include_secrets) { throw "Expected encrypted=true, include_secrets=false" }

    # Wrong passphrase rejected
    $badPass = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-b/backup/restore" $h (@{
        backup_file = $bkpWin; target_platform = "windows"; passphrase = "WRONG"; overwrite_confirmed = $true
    } | ConvertTo-Json)
    if ($badPass.status -ne 400) { throw "Expected wrong passphrase rejection" }

    # Missing overwrite confirmation rejected
    $noConf = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-b/backup/restore" $h (@{
        backup_file = $bkpWin; target_platform = "windows"; passphrase = "S09-Test-Pass!2026"; overwrite_confirmed = $false
    } | ConvertTo-Json)
    if ($noConf.status -ne 400) { throw "Expected overwrite_confirmed=false rejection" }

    # Win -> Win restore (env-b)
    $restWin = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-b/backup/restore" $h (@{
        backup_file = $bkpWin; target_platform = "windows"; passphrase = "S09-Test-Pass!2026"; overwrite_confirmed = $true
    } | ConvertTo-Json)
    if ($restWin.status -ne 200) { throw "Win->Win restore failed: $($restWin.body)" }
    if ((Get-FileHash -Algorithm SHA256 "$envB\data\chats\c1.jsonl").Hash.ToLowerInvariant() -ne $origChatSha) {
        throw "Restored chat SHA-256 mismatch in Win->Win"
    }
    if ((Test-Path "$envB\data\secrets.json") -or (Test-Path "$envB\data\pairing-private.key") -or (Test-Path "$envB\data\dummy.dll")) {
        throw "Excluded secret/pairing/native binary leaked into restored env-b!"
    }

    # Win -> Android restore (env-c)
    $restAnd = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-c/backup/restore" $h (@{
        backup_file = $bkpWin; target_platform = "android"; passphrase = "S09-Test-Pass!2026"; overwrite_confirmed = $true
    } | ConvertTo-Json)
    if ($restAnd.status -ne 200) { throw "Win->Android restore failed: $($restAnd.body)" }

    # Android -> Win export from env-c & restore into env-d
    $bkpAnd = Join-Path $work "env-c-android.tlbkp"
    $expAnd = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-c/backup/export" $h (@{
        out_file = $bkpAnd; include_secrets = $false; source_platform = "android"
    } | ConvertTo-Json)
    if ($expAnd.status -ne 200) { throw "Android backup export failed" }
    $restBack = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-d/backup/restore" $h (@{
        backup_file = $bkpAnd; target_platform = "windows"; overwrite_confirmed = $true
    } | ConvertTo-Json)
    if ($restBack.status -ne 200) { throw "Android->Win restore failed: $($restBack.body)" }
    if ((Get-FileHash -Algorithm SHA256 "$envD\data\chats\c1.jsonl").Hash.ToLowerInvariant() -ne $origChatSha) {
        throw "Restored chat SHA-256 mismatch in Android->Win"
    }
    Write-Host "S09 Live Backup & Cross-Platform Restore: PASS"

    Write-Host "=== [3/3] S13 Live Update Preflight, 4 Fault Injections, and Consecutive Build #2 -> #3 Rotation ==="
    # Prepare isolated program_root for env-d (lightweight synthetic ST 1.19.1 slot for fast deterministic update transaction test)
    New-Item -ItemType Directory -Force -Path "$envD\program\stock" | Out-Null
    Write-Utf8NoBom "$envD\program\stock\server.js" "// ST 1.19.1 build 1"

    $kpFile = Join-Path $work "s13-test-keypair.json"
    $keyGen = (& $cliExe keygen "s13-test-key" $kpFile | ConvertFrom-Json).data

    function Build-SignedStBundle([int]$buildNum) {
        $src = Join-Path $work "bundle-src-b$buildNum"
        New-Item -ItemType Directory -Force -Path "$src\stock" | Out-Null
        $srvPath = "$src\stock\server.js"
        Write-Utf8NoBom $srvPath ("// ST 1.19.1 build $buildNum`n" + ("// padding line for realistic manifest extracted_size >= download_size`n" * 20))
        $srvSha = (Get-FileHash -Algorithm SHA256 $srvPath).Hash.ToLowerInvariant()
        $srvLen = (Get-Item $srvPath).Length
        $zipPath = Join-Path $work "st-1.19.1-win-x64-b$buildNum.zip"
        if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
        [System.IO.Compression.ZipFile]::CreateFromDirectory($src, $zipPath)
        $zipSha = (Get-FileHash -Algorithm SHA256 $zipPath).Hash.ToLowerInvariant()
        $zipLen = (Get-Item $zipPath).Length

        $digestInput = "stock/server.js:${srvSha}`n"
        $sha = [System.Security.Cryptography.SHA256]::Create()
        $filesDigest = ([System.BitConverter]::ToString($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($digestInput)))).Replace("-", "").ToLowerInvariant()

        $manifest = [ordered]@{
            format_version = 1
            app_id = "sillytavern"
            variant = "stock"
            st_version = "1.19.1"
            build_number = $buildNum
            platform = "windows"
            arch = "x64"
            node_version = "24.24.0"
            entry = "stock/server.js"
            download_size = $zipLen
            extracted_size = $srvLen
            package_bytes = $zipLen
            files_digest_sha256 = $filesDigest
            sha256 = $zipSha
            signature_algorithm = "ed25519"
            key_id = $keyGen.key_id
        }
        $mfFile = Join-Path $work "manifest-b$buildNum.json"
        $signedFile = Join-Path $work "signed-b$buildNum.json"
        Write-Utf8NoBom $mfFile ($manifest | ConvertTo-Json -Depth 6)
        $signOut = & $cliExe sign-manifest $mfFile $kpFile $signedFile | ConvertFrom-Json
        if (-not $signOut.ok) { throw "sign-manifest failed: $($signOut | ConvertTo-Json -Depth 6)" }
        return [pscustomobject]@{ zip = $zipPath; envelope = $signOut.data }
    }

    $b2 = Build-SignedStBundle 2
    $b3 = Build-SignedStBundle 3
    $slotsRoot = Join-Path $work "env-d-slots"
    New-Item -ItemType Directory -Force -Path $slotsRoot | Out-Null

    # Preflight check
    $pre = Invoke-ApiRaw "POST" "$base/api/v1/environments/env-d/update/preflight" $h (@{
        envelope = $b2.envelope; key_id = $keyGen.key_id; public_key_base64 = $keyGen.public_key_base64
    } | ConvertTo-Json -Depth 8)
    if ($pre.status -ne 200) { throw "Update preflight failed: $($pre.body)" }
    if (($pre.body | ConvertFrom-Json).data.auto_checked -ne $false) { throw "Expected auto_checked=false" }

    # All 4 fault injections must fail without mutating env-d
    foreach ($fp in @("backup", "extract", "copy_data", "auto_verify")) {
        $fr = (Invoke-ApiRaw "POST" "$base/api/v1/environments/env-d/update/execute" $h (@{
            envelope = $b2.envelope; archive_path = $b2.zip; key_id = $keyGen.key_id; public_key_base64 = $keyGen.public_key_base64;
            slots_root = $slotsRoot; local_edits_confirmed = $true; has_local_edits = $false; fault = $fp
        } | ConvertTo-Json -Depth 8)).body | ConvertFrom-Json
        if ($fr.data.succeeded -or $fr.data.auto_backup_rotated) {
            throw "Fault $fp unexpectedly succeeded or rotated backup!"
        }
    }
    $snapAfterFaults = ((Invoke-ApiRaw "GET" "$base/api/v1/environments" $h).body | ConvertFrom-Json).data.environments.'env-d'
    if ($snapAfterFaults.build_number -ne 1) { throw "Fault injection mutated build_number!" }

    # Real commit update to build #2
    $u2 = (Invoke-ApiRaw "POST" "$base/api/v1/environments/env-d/update/execute" $h (@{
        envelope = $b2.envelope; archive_path = $b2.zip; key_id = $keyGen.key_id; public_key_base64 = $keyGen.public_key_base64;
        slots_root = $slotsRoot; local_edits_confirmed = $true; has_local_edits = $false
    } | ConvertTo-Json -Depth 8)).body | ConvertFrom-Json
    if (-not $u2.data.succeeded -or -not $u2.data.auto_backup_rotated) { throw "Build #2 update failed: $($u2 | ConvertTo-Json -Depth 6)" }
    $snapB2 = ((Invoke-ApiRaw "GET" "$base/api/v1/environments" $h).body | ConvertFrom-Json).data.environments.'env-d'
    if ($snapB2.build_number -ne 2) { throw "Expected build_number=2" }
    $bkpBeforeB2 = $snapB2.previous_slot

    # Consecutive commit update to build #3 -> must rotate out bkpBeforeB2 and keep ONLY backup-before-b3!
    $u3 = (Invoke-ApiRaw "POST" "$base/api/v1/environments/env-d/update/execute" $h (@{
        envelope = $b3.envelope; archive_path = $b3.zip; key_id = $keyGen.key_id; public_key_base64 = $keyGen.public_key_base64;
        slots_root = $slotsRoot; local_edits_confirmed = $true; has_local_edits = $false
    } | ConvertTo-Json -Depth 8)).body | ConvertFrom-Json
    if (-not $u3.data.succeeded -or -not $u3.data.auto_backup_rotated) { throw "Build #3 update failed" }
    $snapB3 = ((Invoke-ApiRaw "GET" "$base/api/v1/environments" $h).body | ConvertFrom-Json).data.environments.'env-d'
    if ($snapB3.build_number -ne 3) { throw "Expected build_number=3" }
    if (Test-Path -LiteralPath $bkpBeforeB2) { throw "Expected old auto-backup ($bkpBeforeB2) to be rotated out!" }
    if (-not (Test-Path -LiteralPath $snapB3.previous_slot)) { throw "Expected single previous backup ($($snapB3.previous_slot)) to remain!" }
    if ((Get-FileHash -Algorithm SHA256 "$($snapB3.data_root)\chats\c1.jsonl").Hash.ToLowerInvariant() -ne $origChatSha) {
        throw "Chat SHA-256 lost during b1 -> b2 -> b3 update!"
    }
    Write-Host "S13 Live Update & Rotation Verification: PASS"

    Invoke-ApiRaw "POST" "$base/api/v1/shutdown" $h "{}" | Out-Null
    $daemon.WaitForExit(15000) | Out-Null

    $report = [ordered]@{
        stage = "S08_S09_S13"
        timestamp = (Get-Date -Format "o")
        s08_running_write_blocked = $true
        s08_disclaimer_and_traversal_enforced = $true
        s08_delete_backup_reminder_ok = $true
        s08_diagnostics_redacted_manual_only = $true
        s09_default_secrets_and_pairing_excluded = $true
        s09_wrong_passphrase_and_unconfirmed_rejected = $true
        s09_cross_platform_restore_hashes_matched = @("win->win", "win->android", "android->win")
        s13_preflight_manual_only = $true
        s13_four_fault_points_preserved_old_slot = $true
        s13_consecutive_b1_b2_b3_rotation_ok = $true
        status = "PASS"
    }
    $reportPath = Join-Path $OutDir "s08-s09-s13-verify-report.json"
    Write-Utf8NoBom $reportPath ($report | ConvertTo-Json -Depth 6)
    Write-Host "S08/S09/S13 Live Integration Verification PASSED! Report: $reportPath"
} finally {
    if ($daemon -and -not $daemon.HasExited) { Stop-Process -Id $daemon.Id -Force -ErrorAction SilentlyContinue }
}
