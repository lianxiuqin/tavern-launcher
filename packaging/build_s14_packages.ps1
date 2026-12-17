param(
    [Parameter(Mandatory = $false)]
    [string]$BuildDir = "",

    [Parameter(Mandatory = $false)]
    [string]$OutDir = (Join-Path $env:LOCALAPPDATA "TavernLauncher\evidence\s14-packages"),

    [Parameter(Mandatory = $false)]
    [string]$AppVersion = "0.1.0-dev.1",

    [Parameter(Mandatory = $false)]
    [int]$VersionCode = 1,

    [Parameter(Mandatory = $false)]
    [string]$InstallerBaseName = "setup",

    [Parameter(Mandatory = $false)]
    [string]$DevKeystorePath = "",

    [Parameter(Mandatory = $false)]
    [string]$ReplayRoot = (Join-Path $env:LOCALAPPDATA "TavernLauncher\replay")
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

$launcherRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path

if (-not $BuildDir) {
    $BuildDir = Join-Path $OutDir "core-build"
    powershell -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "build.ps1") -OutDir $BuildDir -SkipChecks
    if ($LASTEXITCODE -ne 0) { throw "Core dual-platform build failed" }
}
$BuildDir = (Resolve-Path $BuildDir).Path

$nodeExe = Join-Path $ReplayRoot "node.exe"
$nodeVer = (& $nodeExe -v).Trim()
if ($nodeVer -ne "v24.24.0") {
    throw "Bundled Node.js version mismatch: expected v24.24.0, got $nodeVer"
}

Write-Host "=== [1/2] Build Windows x64 Installer ($InstallerBaseName.exe, v$AppVersion) ==="
$isccCandidates = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
)
$iscc = $isccCandidates | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup 6 ISCC.exe not found" }

$issPath = Join-Path $PSScriptRoot "installer.iss"
& $iscc "/DAppVersion=$AppVersion" "/DDistDir=$BuildDir" "/DNodeDir=$ReplayRoot" "/DOutDir=$OutDir" "/DOutName=$InstallerBaseName" $issPath
if ($LASTEXITCODE -ne 0) { throw "ISCC failed to compile $InstallerBaseName.exe" }
$setupPath = Join-Path $OutDir "$InstallerBaseName.exe"
if (-not (Test-Path -LiteralPath $setupPath)) { throw "Expected installer missing: $setupPath" }
Write-Host "Built Windows installer: $setupPath ($([math]::Round((Get-Item $setupPath).Length / 1MB, 2)) MB)"

Write-Host "=== [2/2] Build Full Android ARM64 Dev APK (v$AppVersion / versionCode=$VersionCode, Node 24.24.0 bundled, 16KB aligned) ==="
$jdkBin = Join-Path $ReplayRoot "jdk\bin"
$buildTools = Join-Path $ReplayRoot "build"
$androidJar = Join-Path $ReplayRoot "platform\android.jar"
$rtDir = Join-Path $ReplayRoot "runtime"
$soCore = Join-Path $BuildDir "android-arm64\libtavern_core.so"
if (-not (Test-Path -LiteralPath $soCore)) { throw "Missing libtavern_core.so at $soCore" }

$apkWork = Join-Path $env:TEMP "tl-apk-work-v$VersionCode"
if (Test-Path -LiteralPath $apkWork) { Remove-Item -Recurse -Force $apkWork }
New-Item -ItemType Directory -Force -Path "$apkWork\classes" | Out-Null

# Compile Java sources
$javaFiles = @(Get-ChildItem -Path (Join-Path $launcherRoot "android\src") -Filter "*.java" -Recurse | ForEach-Object { $_.FullName })
& (Join-Path $jdkBin "javac.exe") -encoding UTF-8 --release 8 -cp $androidJar -d "$apkWork\classes" @javaFiles
if ($LASTEXITCODE -ne 0) { throw "javac failed" }

$classFiles = @(Get-ChildItem -Path "$apkWork\classes" -Filter "*.class" -Recurse | ForEach-Object { $_.FullName })
& (Join-Path $jdkBin "java.exe") -cp (Join-Path $buildTools "lib\d8.jar") com.android.tools.r8.D8 --lib $androidJar --min-api 29 --output $apkWork @classFiles
if ($LASTEXITCODE -ne 0) { throw "d8 failed" }

# Patch versionCode & versionName into staged ASCII copy of AndroidManifest.xml
$manifestSrc = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $launcherRoot "android\AndroidManifest.xml")
$manifestPatched = $manifestSrc -replace 'android:versionCode="\d+"', "android:versionCode=`"$VersionCode`"" -replace 'android:versionName="[^"]+"', "android:versionName=`"$AppVersion`""
$manifestCopy = Join-Path $apkWork "AndroidManifest.xml"
[System.IO.File]::WriteAllText($manifestCopy, $manifestPatched, (New-Object System.Text.UTF8Encoding($false)))

$resCopy = Join-Path $apkWork "res"
Copy-Item -Recurse -Force (Join-Path $launcherRoot "android\res") $resCopy
$resFlatZip = Join-Path $apkWork "compiled-res.zip"
& (Join-Path $buildTools "aapt2.exe") compile --dir $resCopy -o $resFlatZip
if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }

$rawApk = Join-Path $apkWork "full-unaligned.apk"
& (Join-Path $buildTools "aapt2.exe") link -I $androidJar --manifest $manifestCopy -R $resFlatZip -o $rawApk
if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }

# Runtime library map matching tools/launcher-replay/android/runtime-lock.json + LocalTavernService.java
$rtMap = [ordered]@{
    "node"                = "libnode_rt.so"
    "libc++_shared.so"    = "libc++_shared.so"
    "libcares.so"         = "libcares.so"
    "libsqlite3.so.3.55.0"= "libsqlite3.so"
    "libz.so.1.4"         = "libz.so.1.so"
    "libcrypto.so.4"      = "libcrypto.so.4.so"
    "libssl.so.4"         = "libssl.so.4.so"
    "libicudata.so.79.1"  = "libicudata.so.79.so"
    "libicui18n.so.79.1"  = "libicui18n.so.79.so"
    "libicuuc.so.79.1"    = "libicuuc.so.79.so"
}

$zip = [System.IO.Compression.ZipFile]::Open($rawApk, [System.IO.Compression.ZipArchiveMode]::Update)
try {
    [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, (Join-Path $apkWork "classes.dex"), "classes.dex", [System.IO.Compression.CompressionLevel]::Optimal) | Out-Null
    # Store all native libraries uncompressed for Android 16KB page compatibility
    [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $soCore, "lib/arm64-v8a/libtavern_core.so", [System.IO.Compression.CompressionLevel]::NoCompression) | Out-Null
    foreach ($kv in $rtMap.GetEnumerator()) {
        $srcLib = Join-Path $rtDir $kv.Key
        if (-not (Test-Path -LiteralPath $srcLib)) { throw "Missing Android ARM64 runtime lib: $srcLib" }
        [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $srcLib, "lib/arm64-v8a/$($kv.Value)", [System.IO.Compression.CompressionLevel]::NoCompression) | Out-Null
    }
    $uiRoot = Join-Path $launcherRoot "ui"
    foreach ($uf in Get-ChildItem -LiteralPath $uiRoot -Recurse -File) {
        $relUi = "assets/ui/" + $uf.FullName.Substring($uiRoot.Length + 1).Replace('\', '/')
        [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $uf.FullName, $relUi, [System.IO.Compression.CompressionLevel]::Optimal) | Out-Null
    }
} finally {
    $zip.Dispose()
}

$alignedApk = Join-Path $apkWork "full-aligned.apk"
& (Join-Path $buildTools "zipalign.exe") -f -P 16 4 $rawApk $alignedApk
if ($LASTEXITCODE -ne 0) { throw "zipalign -P 16 failed" }

# Ephemeral dev signing keystore OUTSIDE repo (never probe.p12)
if (-not $DevKeystorePath) {
    $DevKeystorePath = Join-Path $OutDir "ephemeral-dev-only.p12"
}
if (-not (Test-Path -LiteralPath $DevKeystorePath)) {
    & (Join-Path $jdkBin "keytool.exe") -genkeypair -storetype PKCS12 -keystore $DevKeystorePath `
        -alias "tl-dev-ephemeral" -dname "CN=Tavern Launcher Dev Local Verification" `
        -keyalg RSA -keysize 2048 -validity 30 -storepass "devonlypass" -keypass "devonlypass" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "keytool failed" }
}

$signedApk = Join-Path $OutDir "TavernLauncher-$AppVersion-dev-arm64.apk"
& (Join-Path $jdkBin "java.exe") -jar (Join-Path $buildTools "lib\apksigner.jar") sign `
    --ks $DevKeystorePath --ks-pass "pass:devonlypass" --out $signedApk $alignedApk
if ($LASTEXITCODE -ne 0) { throw "apksigner sign failed" }

& (Join-Path $buildTools "zipalign.exe") -c -P 16 4 $signedApk
if ($LASTEXITCODE -ne 0) { throw "Signed APK failed 16KB zipalign check" }

& (Join-Path $jdkBin "java.exe") -jar (Join-Path $buildTools "lib\apksigner.jar") verify --verbose $signedApk | Out-Null
if ($LASTEXITCODE -ne 0) { throw "apksigner verify failed" }

Write-Host "Built & verified full Android ARM64 Dev APK: $signedApk ($([math]::Round((Get-Item $signedApk).Length / 1MB, 2)) MB)"
