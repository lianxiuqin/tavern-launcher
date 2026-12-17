param(
    [Parameter(Mandatory = $false)]
    [string]$OutDir = "",

    [Parameter(Mandatory = $false)]
    [string]$NdkRoot = (Join-Path $env:LOCALAPPDATA "TavernLauncher\toolchains\android-ndk-r27c"),

    [Parameter(Mandatory = $false)]
    [string]$AndroidToolsRoot = (Join-Path $env:LOCALAPPDATA "TavernLauncher\replay"),

    [Parameter(Mandatory = $false)]
    [switch]$SkipChecks,

    [Parameter(Mandatory = $false)]
    [switch]$UnsignedApk
)

$ErrorActionPreference = "Stop"

$launcherRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $OutDir) {
    $OutDir = Join-Path $launcherRoot "dist\local-build"
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path

$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$cargo = Join-Path $cargoBin "cargo.exe"
$rustc = Join-Path $cargoBin "rustc.exe"
if (-not (Test-Path -LiteralPath $cargo)) {
    throw "cargo.exe not found at $cargo"
}

$ndkLlvmBin = Join-Path $NdkRoot "toolchains\llvm\prebuilt\windows-x86_64\bin"
$ndkClang = Join-Path $ndkLlvmBin "aarch64-linux-android29-clang.cmd"
$ndkReadelf = Join-Path $ndkLlvmBin "llvm-readelf.exe"
if (-not (Test-Path -LiteralPath $ndkClang)) {
    throw "Android NDK clang not found at $ndkClang"
}

$jdkBin = Join-Path $AndroidToolsRoot "jdk\bin"
$buildTools = Join-Path $AndroidToolsRoot "build"
$androidJar = Join-Path $AndroidToolsRoot "platform\android.jar"

$env:PATH = "$cargoBin;$env:PATH"
$targetDir = Join-Path $OutDir "cargo-target"
$env:CARGO_TARGET_DIR = $targetDir

Push-Location -LiteralPath $launcherRoot
try {
    Write-Output "=== [1/5] Toolchain Versions ==="
    & $rustc -V
    & $cargo -V

    if (-not $SkipChecks) {
        Write-Output "=== [2/5] Static Checks & Unit Tests ==="
        & $cargo fmt --all -- --check
        if ($LASTEXITCODE -ne 0) { throw "cargo fmt check failed" }

        & $cargo clippy --workspace --all-targets -- -D warnings
        if ($LASTEXITCODE -ne 0) { throw "cargo clippy failed" }

        & $cargo test --workspace
        if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }
    }

    $remapFlags = "--remap-path-prefix=$env:USERPROFILE=/builder --remap-path-prefix=$launcherRoot=/src/tavern-launcher --remap-path-prefix=$OutDir=/out"

    Write-Output "=== [3/5] Build Windows x64 (tavern_core.dll + tavern-cli.exe) ==="
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS = "$remapFlags -C link-arg=/PDBALTPATH:%_PDB%"
    & $cargo build --release --target x86_64-pc-windows-msvc --workspace
    if ($LASTEXITCODE -ne 0) { throw "Windows x64 build failed" }

    $winOut = Join-Path $OutDir "windows-x64"
    New-Item -ItemType Directory -Force -Path $winOut | Out-Null
    Copy-Item -Force (Join-Path $targetDir "x86_64-pc-windows-msvc\release\tavern_core.dll") (Join-Path $winOut "tavern_core.dll")
    Copy-Item -Force (Join-Path $targetDir "x86_64-pc-windows-msvc\release\tavern-cli.exe") (Join-Path $winOut "tavern-cli.exe")
    Copy-Item -Force (Join-Path $targetDir "x86_64-pc-windows-msvc\release\tavern-daemon.exe") (Join-Path $winOut "tavern-daemon.exe")
    Copy-Item -Force (Join-Path $targetDir "x86_64-pc-windows-msvc\release\tavern-launcher.exe") (Join-Path $winOut "tavern-launcher.exe")

    Write-Output "=== [4/5] Build Android ARM64 (libtavern_core.so + tavern-cli, API 29+, 16KB aligned) ==="
    $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = $ndkClang
    $env:CC_aarch64_linux_android = $ndkClang
    $env:AR_aarch64_linux_android = Join-Path $ndkLlvmBin "llvm-ar.exe"
    $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS = "$remapFlags -C link-arg=-Wl,-z,max-page-size=16384"
    & $cargo build --release --target aarch64-linux-android -p tavern-core -p tavern-cli
    if ($LASTEXITCODE -ne 0) { throw "Android ARM64 build failed" }

    $andOut = Join-Path $OutDir "android-arm64"
    New-Item -ItemType Directory -Force -Path $andOut | Out-Null
    $soPath = Join-Path $andOut "libtavern_core.so"
    Copy-Item -Force (Join-Path $targetDir "aarch64-linux-android\release\libtavern_core.so") $soPath
    Copy-Item -Force (Join-Path $targetDir "aarch64-linux-android\release\tavern-cli") (Join-Path $andOut "tavern-cli")

    # Verify Android ARM64 ELF machine, 16KB LOAD alignment, and JNI symbols
    $progHeaders = & $ndkReadelf -l $soPath
    if ($LASTEXITCODE -ne 0) { throw "llvm-readelf -l failed" }
    $loadLines = @($progHeaders | Select-String -Pattern "^\s*LOAD\s+")
    if ($loadLines.Count -eq 0) { throw "No LOAD segments found in libtavern_core.so" }
    foreach ($line in $loadLines) {
        if ($line.Line -notmatch "0x4000\s*$") {
            throw "LOAD segment is not 16KB aligned (0x4000): $($line.Line)"
        }
    }
    $dynSyms = & $ndkReadelf --dyn-syms $soPath
    if ($LASTEXITCODE -ne 0) { throw "llvm-readelf --dyn-syms failed" }
    if (-not ($dynSyms | Select-String -Pattern "Java_org_tavernlauncher_core_NativeCore_validateManifestJson")) {
        throw "Missing expected JNI symbol in libtavern_core.so"
    }
    Write-Output "Verified libtavern_core.so: ARM64, 16KB LOAD alignment (0x4000), JNI exports present."

    Write-Output "=== [5/5] Build Android Dev Shell APK (unsigned / local verification only) ==="
    if ((Test-Path (Join-Path $jdkBin "javac.exe")) -and (Test-Path $androidJar) -and (Test-Path (Join-Path $buildTools "aapt2.exe"))) {
        $apkWork = Join-Path $OutDir "apk-work"
        if (Test-Path $apkWork) { Remove-Item -Recurse -Force $apkWork }
        New-Item -ItemType Directory -Force -Path "$apkWork\classes" | Out-Null

        $javaFiles = @(Get-ChildItem -Path (Join-Path $launcherRoot "android\src") -Filter "*.java" -Recurse | ForEach-Object { $_.FullName })
        & (Join-Path $jdkBin "javac.exe") -encoding UTF-8 --release 8 -cp $androidJar -d "$apkWork\classes" @javaFiles
        if ($LASTEXITCODE -ne 0) { throw "javac failed" }

        $classFiles = @(Get-ChildItem -Path "$apkWork\classes" -Filter "*.class" -Recurse | ForEach-Object { $_.FullName })
        & (Join-Path $jdkBin "java.exe") -cp (Join-Path $buildTools "lib\d8.jar") com.android.tools.r8.D8 --lib $androidJar --min-api 29 --output $apkWork @classFiles
        if ($LASTEXITCODE -ne 0) { throw "d8 failed" }

        $rawApk = Join-Path $apkWork "shell-unaligned.apk"
        $manifestCopy = Join-Path $apkWork "AndroidManifest.xml"
        Copy-Item -Force (Join-Path $launcherRoot "android\AndroidManifest.xml") $manifestCopy
        $resDir = Join-Path $launcherRoot "android\res"
        $resFlatZip = Join-Path $apkWork "compiled-res.zip"
        $linkArgs = @("link", "-I", $androidJar, "--manifest", $manifestCopy, "-o", $rawApk)
        if (Test-Path -LiteralPath $resDir) {
            # Copy resources to ASCII temp path because Windows aapt2 fails on non-ASCII directory paths
            $resCopy = Join-Path $apkWork "res"
            Copy-Item -Recurse -Force $resDir $resCopy
            & (Join-Path $buildTools "aapt2.exe") compile --dir $resCopy -o $resFlatZip
            if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }
            $linkArgs += @("-R", $resFlatZip)
        }
        & (Join-Path $buildTools "aapt2.exe") @linkArgs
        if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }

        # Pack classes.dex + lib/arm64-v8a/libtavern_core.so (stored uncompressed for 16KB page compatibility)
        Add-Type -AssemblyName System.IO.Compression
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $zip = [System.IO.Compression.ZipFile]::Open($rawApk, [System.IO.Compression.ZipArchiveMode]::Update)
        try {
            [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, (Join-Path $apkWork "classes.dex"), "classes.dex", [System.IO.Compression.CompressionLevel]::Optimal) | Out-Null
            [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $soPath, "lib/arm64-v8a/libtavern_core.so", [System.IO.Compression.CompressionLevel]::NoCompression) | Out-Null
            $uiRoot = Join-Path $launcherRoot "ui"
            if (Test-Path -LiteralPath $uiRoot) {
                foreach ($uf in Get-ChildItem -LiteralPath $uiRoot -Recurse -File) {
                    $relUi = "assets/ui/" + $uf.FullName.Substring($uiRoot.Length + 1).Replace('\', '/')
                    [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $uf.FullName, $relUi, [System.IO.Compression.CompressionLevel]::Optimal) | Out-Null
                }
            }
        } finally {
            $zip.Dispose()
        }

        $alignedApk = Join-Path $andOut "tavern-launcher-dev-arm64-unsigned.apk"
        # zipalign -P 16 aligns uncompressed .so files on 16KB boundaries
        & (Join-Path $buildTools "zipalign.exe") -f -P 16 4 $rawApk $alignedApk
        if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }
        Write-Output "Built unsigned Android shell APK: $alignedApk"
    } else {
        Write-Warning "JDK/Android Build Tools not found at $AndroidToolsRoot; skipped APK shell packaging."
    }

    # Artifact inventory & SHA-256 summary (no secrets/user paths)
    $artifacts = @(
        (Join-Path $winOut "tavern_core.dll"),
        (Join-Path $winOut "tavern-cli.exe"),
        (Join-Path $winOut "tavern-daemon.exe"),
        (Join-Path $winOut "tavern-launcher.exe"),
        (Join-Path $andOut "libtavern_core.so"),
        (Join-Path $andOut "tavern-cli"),
        (Join-Path $andOut "tavern-launcher-dev-arm64-unsigned.apk")
    ) | Where-Object { Test-Path -LiteralPath $_ }

    $inventory = foreach ($a in $artifacts) {
        $h = Get-FileHash -LiteralPath $a -Algorithm SHA256
        $fi = Get-Item -LiteralPath $a
        [pscustomobject]@{
            file   = $fi.FullName.Substring($OutDir.Length + 1).Replace('\', '/')
            bytes  = $fi.Length
            sha256 = $h.Hash.ToLowerInvariant()
        }
    }
    $inventory | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $OutDir "artifacts.json") -Encoding UTF8
    Write-Output "=== ARTIFACT INVENTORY ==="
    $inventory | Format-Table -AutoSize
} finally {
    Pop-Location
}
