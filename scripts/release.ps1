# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 hovervol contributors

<#
.SYNOPSIS
    Automated Release & Packaging Script for hovervol.

.DESCRIPTION
    1. Compiles hovervol with maximum optimization (LTO, strip, opt-level 3).
    2. Packages standalone binary, default configuration, and GPLv3 license into dist/.
    3. Generates hovervol-v0.1.0-windows-x64.zip.
    4. Automatically creates a GitHub release if GitHub CLI (gh) is installed & authenticated.
#>

[CmdletBinding()]
param(
    [string]$Version = "v0.1.0",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"

# Determine repository root directory
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = Split-Path -Parent $ScriptDir
Set-Location $RootDir

Write-Host "=====================================================" -ForegroundColor Cyan
Write-Host "  hovervol Release Packaging Automation ($Version)   " -ForegroundColor Cyan
Write-Host "=====================================================" -ForegroundColor Cyan

# 1. Compile release binary
if (-not $SkipBuild) {
    Write-Host "`n[1/4] Compiling release binary with cargo (LTO + strip)..." -ForegroundColor Yellow
    cargo build --release
    if ($LASTEXITCODE -ne 0) {
        Write-Error "Cargo release build failed."
        exit $LASTEXITCODE
    }
}

$ExePath = Join-Path $RootDir "target\release\hovervol.exe"
if (-not (Test-Path $ExePath)) {
    Write-Error "Release binary not found at: $ExePath"
    exit 1
}

# 2. Setup clean dist directory
Write-Host "`n[2/4] Preparing dist/ directory..." -ForegroundColor Yellow
$DistDir = Join-Path $RootDir "dist"
if (Test-Path $DistDir) {
    Remove-Item -Recurse -Force $DistDir
}
New-Item -ItemType Directory -Path $DistDir | Out-Null

# 3. Copy release artifacts
Write-Host "`n[3/4] Staging artifacts..." -ForegroundColor Yellow
Copy-Item -Path $ExePath -Destination (Join-Path $DistDir "hovervol.exe")
Copy-Item -Path (Join-Path $RootDir "config.toml") -Destination (Join-Path $DistDir "config.toml")
Copy-Item -Path (Join-Path $RootDir "LICENSE") -Destination (Join-Path $DistDir "LICENSE")

# Create ZIP archive
$ZipName = "hovervol-$Version-windows-x64.zip"
$ZipPath = Join-Path $DistDir $ZipName

Write-Host "      Compressing archive: $ZipName" -ForegroundColor Gray
$FilesToZip = @(
    (Join-Path $DistDir "hovervol.exe"),
    (Join-Path $DistDir "config.toml"),
    (Join-Path $DistDir "LICENSE")
)
Compress-Archive -Path $FilesToZip -DestinationPath $ZipPath -Force

$ZipSize = (Get-Item $ZipPath).Length / 1KB
Write-Host ("      Packaged size: {0:N2} KB" -f $ZipSize) -ForegroundColor Green

# 4. GitHub Release Creation (if gh CLI is available & authenticated)
Write-Host "`n[4/4] Checking GitHub CLI (gh) status..." -ForegroundColor Yellow
$ghCommand = Get-Command gh -ErrorAction SilentlyContinue

if ($null -ne $ghCommand) {
    $hasGitRepo = (Test-Path (Join-Path $RootDir ".git"))
    # Check authentication
    & gh auth status 2>$null
    if ($LASTEXITCODE -eq 0 -and $hasGitRepo) {
        Write-Host "      GitHub CLI authenticated and repository detected. Creating release $Version..." -ForegroundColor Green
        $ArtifactFiles = (Get-ChildItem -Path $DistDir -File).FullName
        & gh release create $Version $ArtifactFiles `
            --title "hovervol $Version" `
            --notes "Ultra-low-latency per-app volume mixer for Windows."
    } elseif ($LASTEXITCODE -eq 0 -and -not $hasGitRepo) {
        Write-Host "      GitHub CLI is authenticated, but directory is not yet a Git repository with a remote." -ForegroundColor Yellow
        Write-Host "      Release bundle ready locally in dist/. Initialize git to publish remote release." -ForegroundColor Gray
    } else {
        Write-Host "      GitHub CLI (gh) found but not authenticated. Skipping remote release creation." -ForegroundColor Yellow
        Write-Host "      To publish, run: gh auth login" -ForegroundColor Gray
    }
} else {
    Write-Host "      GitHub CLI (gh) not found in PATH. Skipping remote release creation." -ForegroundColor Yellow
    Write-Host "      Release archive created locally in: $DistDir" -ForegroundColor Gray
}

Write-Host "`n=====================================================" -ForegroundColor Cyan
Write-Host "  Release Packaging Complete!                        " -ForegroundColor Green
Write-Host "  Artifacts ready in: $DistDir                       " -ForegroundColor Green
Write-Host "=====================================================" -ForegroundColor Cyan
