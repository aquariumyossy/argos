# Argos v1.0 release packaging script
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

# Add Rust / cargo to PATH
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $CargoBin) {
    $env:PATH = "$CargoBin;$env:PATH"
}

# Load MSVC environment when available
$VsWhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path $VsWhere) {
    $VsPath = & $VsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if ($VsPath) {
        $VcVars = Join-Path $VsPath "VC\Auxiliary\Build\vcvars64.bat"
        if (Test-Path $VcVars) {
            Write-Host "Loading MSVC environment..."
            cmd /c "`"$VcVars`" && set" | ForEach-Object {
                if ($_ -match '^([^=]+)=(.*)$') {
                    [System.Environment]::SetEnvironmentVariable($matches[1], $matches[2], "Process")
                }
            }
        }
    }
}

$Version = (Get-Content (Join-Path $Root "package.json") -Raw | ConvertFrom-Json).version
$OutDir = Join-Path $Root "release\Argos-v$Version"
$BundleDir = Join-Path $Root "src-tauri\target\release\bundle\nsis"

# `tauri build` rewrites src-tauri/Cargo.toml (feature injection; on Windows also
# CRLF -> LF) and never puts the original bytes back. That edit is only needed
# while cargo runs. There is no CLI/env switch to skip it in tauri-cli 2.11.x,
# so keep a byte copy and restore it when this script leaves, including on failure.
$CargoToml = Join-Path $Root "src-tauri\Cargo.toml"
if (-not (Test-Path -LiteralPath $CargoToml)) {
    throw "Cargo.toml not found: $CargoToml"
}

# LICENSE, NOTICE, and THIRD_PARTY_LICENSES.
# Regenerate THIRD_PARTY_LICENSES before a release:
#   python3 scripts/generate_third_party_licenses.py
# src-tauri/tauri.conf.json bundle.resources puts the same files inside the
# NSIS installer. The copies after the build put them in the zip, next to the
# setup exe and next to the portable exe.
$LicenseNames = @("LICENSE", "NOTICE", "THIRD_PARTY_LICENSES")
$TauriConfPath = Join-Path $Root "src-tauri\tauri.conf.json"
if (-not (Test-Path -LiteralPath $TauriConfPath)) {
    throw "tauri.conf.json not found: $TauriConfPath"
}
$TauriConf = Get-Content -LiteralPath $TauriConfPath -Raw
foreach ($LicenseName in $LicenseNames) {
    $LicenseSrc = Join-Path $Root $LicenseName
    if (-not (Test-Path -LiteralPath $LicenseSrc)) {
        throw "License file not found: $LicenseSrc"
    }
    if ($TauriConf -notlike "*$LicenseName*") {
        throw "src-tauri/tauri.conf.json bundle resources must include $LicenseName so the installer ships it"
    }
}

$CargoTomlBackup = Join-Path ([System.IO.Path]::GetTempPath()) ("argos-Cargo.toml." + [guid]::NewGuid().ToString("n") + ".bak")
[System.IO.File]::Copy($CargoToml, $CargoTomlBackup, $true)

try {
    Write-Host "=== Argos v$Version package ==="
    Write-Host "Building (first run may take a long time)..."

    # GitHub Actions sets GITHUB_ACTIONS=true. CI builds stay unsigned and NSIS-only
    # (windows-latest is x64; no 32-bit target). Local packaging is unchanged.
    # tauri still rewrites Cargo.toml for the duration of the build; the finally
    # block below restores the original bytes. Do not commit that side effect.
    if ($env:GITHUB_ACTIONS -eq "true") {
        Write-Host "GitHub Actions: tauri build --ci --no-sign --bundles nsis"
        npm run tauri -- build --ci --no-sign --bundles nsis
    } else {
        npm run tauri -- build
    }
    if ($LASTEXITCODE -ne 0) {
        throw "tauri build failed (exit $LASTEXITCODE)"
    }

    if (-not (Test-Path $BundleDir)) {
        throw "Installer directory not found: $BundleDir"
    }

    $Setup = Get-ChildItem $BundleDir -Filter "*-setup.exe" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (-not $Setup) {
        throw "NSIS setup exe not found"
    }

    if (Test-Path $OutDir) {
        Remove-Item $OutDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null

    $DestName = "Argos-Setup-v$Version.exe"
    Copy-Item $Setup.FullName (Join-Path $OutDir $DestName)

    # Also include portable exe
    $Exe = Join-Path $Root "src-tauri\target\release\argos.exe"
    $PortableDir = Join-Path $OutDir "portable"
    if (Test-Path $Exe) {
        New-Item -ItemType Directory -Path $PortableDir -Force | Out-Null
        Copy-Item $Exe (Join-Path $PortableDir "Argos.exe")
    }

    foreach ($LicenseName in $LicenseNames) {
        $LicenseSrc = Join-Path $Root $LicenseName
        Copy-Item -LiteralPath $LicenseSrc -Destination (Join-Path $OutDir $LicenseName)
        if (Test-Path -LiteralPath $PortableDir) {
            Copy-Item -LiteralPath $LicenseSrc -Destination (Join-Path $PortableDir $LicenseName)
        }
    }

    # Japanese install guide (template with version placeholder)
    $GuideSrc = Join-Path $PSScriptRoot "install-guide.ja.txt"
    $GuideText = (Get-Content $GuideSrc -Raw -Encoding UTF8).Replace("{VERSION}", $Version)
    $Utf8Bom = New-Object System.Text.UTF8Encoding $true
    [System.IO.File]::WriteAllText((Join-Path $OutDir "INSTALL.txt"), $GuideText, $Utf8Bom)

    # ZIP for easy distribution
    $ZipPath = Join-Path $Root "release\Argos-v$Version-windows-x64.zip"
    if (Test-Path $ZipPath) {
        Remove-Item $ZipPath -Force
    }
    Compress-Archive -Path (Join-Path $OutDir "*") -DestinationPath $ZipPath -CompressionLevel Optimal

    Write-Host ""
    Write-Host "Done."
    Write-Host "  Folder: $OutDir"
    Write-Host "  ZIP:    $ZipPath"
    Get-ChildItem $OutDir -Recurse -File | ForEach-Object {
        $mb = [math]::Round($_.Length / 1MB, 2)
        $rel = $_.FullName.Substring($OutDir.Length + 1)
        Write-Host ("  - {0} ({1} MB)" -f $rel, $mb)
    }
    $zipMb = [math]::Round((Get-Item $ZipPath).Length / 1MB, 2)
    Write-Host ("  ZIP size: {0} MB" -f $zipMb)
}
finally {
    if (Test-Path -LiteralPath $CargoTomlBackup) {
        [System.IO.File]::Copy($CargoTomlBackup, $CargoToml, $true)
        Remove-Item -LiteralPath $CargoTomlBackup -Force -ErrorAction SilentlyContinue
    }
}
