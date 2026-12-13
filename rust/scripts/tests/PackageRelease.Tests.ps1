#requires -Version 7.0
# Requires the three Windows debug executables already built in CargoTarget.
param([Parameter(Mandatory)][string]$CargoTarget)
$ErrorActionPreference = 'Stop'
$script = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\build-rust-release.ps1')).Path
$source = (Resolve-Path -LiteralPath $CargoTarget).Path
$parent = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$tag = 'wms-package-test-' + [guid]::NewGuid().ToString('N')
$root = Join-Path $parent $tag
$output = Join-Path $root 'out'
$null = New-Item -Path $root -ItemType Directory
$lastTarget = $env:CARGO_TARGET_DIR
$success = $false
function Archive-Identity([string]$Directory) {
    $hashes = @(Get-ChildItem -LiteralPath $Directory -Filter '*.zip' -File |
        Sort-Object Name | ForEach-Object { "{0}:{1}" -f $_.Name, (Get-FileHash -LiteralPath $_.FullName).Hash })
    return ($hashes -join ',')
}
try {
    $env:CARGO_TARGET_DIR = $source
    pwsh -NoProfile -File $script -SkipBuild -Configuration Debug -OutputDirectory $output
    if ($LASTEXITCODE -ne 0) { throw 'Valid debug package did not build.' }
    foreach ($name in @('desktop', 'server', 'manager')) {
        $folder = Join-Path $output $name
        $metadata = Get-Content -Raw -LiteralPath (Join-Path $folder 'package-info.json') | ConvertFrom-Json
        if ($metadata.profile -ne 'debug' -or $metadata.package -ne $name) { throw "Bad package metadata: $name" }
        if ($metadata.sha256 -ne (Get-FileHash -LiteralPath (Join-Path $folder $metadata.executable)).Hash) {
            throw "Published executable digest did not match: $name"
        }
    }
    $before = Archive-Identity $output
    $desktop = Join-Path $output 'desktop'
    $sentinel = Join-Path $desktop 'previous-build-canary.txt'
    'previous build' | Set-Content -LiteralPath $sentinel
    $fake = Join-Path $root 'bad-target'
    $fakeDebug = Join-Path $fake 'debug'
    $null = New-Item -Path $fakeDebug -ItemType Directory -Force
    Copy-Item -LiteralPath (Join-Path $source 'debug\wms-desktop.exe') -Destination $fakeDebug
    'invalid binary' | Set-Content -LiteralPath (Join-Path $fakeDebug 'wms-server.exe')
    $env:CARGO_TARGET_DIR = $fake
    $failure = pwsh -NoProfile -File $script -SkipBuild -Configuration Debug -OutputDirectory $output 2>&1
    if ($LASTEXITCODE -eq 0 -or (($failure -join ' ') -notmatch 'Not a Windows executable')) {
        throw "The corrupt next candidate was not rejected: $failure"
    }
    if (!(Test-Path -LiteralPath $sentinel) -or $before -ne (Archive-Identity $output)) {
        throw 'A rejected candidate changed the previous release.'
    }
    $env:CARGO_TARGET_DIR = $source
    # Windows denies moving this ZIP while its handle disallows delete sharing.
    # Earlier directory and archive moves must be undone on that failure.
    $serverZip = Join-Path $output 'wms-server-debug.zip'
    $reader = [IO.File]::Open($serverZip, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    try {
        $null = pwsh -NoProfile -File $script -SkipBuild -Configuration Debug -OutputDirectory $output 2>&1
        if ($LASTEXITCODE -eq 0) { throw 'An in-use release was replaced unexpectedly.' }
    } finally {
        $reader.Dispose()
    }
    if (!(Test-Path -LiteralPath $sentinel) -or $before -ne (Archive-Identity $output)) {
        throw 'A promotion failure did not roll back the earlier moves.'
    }

    pwsh -NoProfile -File $script -Package desktop -SkipBuild -Configuration Debug -OutputDirectory $output
    if ($LASTEXITCODE -ne 0 -or (Test-Path -LiteralPath $sentinel)) {
        throw 'A valid candidate did not replace the previous desktop extract.'
    }
    if (Get-ChildItem -LiteralPath $output -Filter '.wms-staging-*' -Directory) {
        throw 'A staging directory was left behind.'
    }
    Write-Output 'PASS: archive contents checked, corrupt candidate and locked ZIP preserved old artifacts; valid candidate replaced only Desktop.'
    $success = $true
} finally {
    $env:CARGO_TARGET_DIR = $lastTarget
    if ($success) {
        $resolved = (Resolve-Path -LiteralPath $root).Path
        if ([IO.Path]::GetDirectoryName($resolved).TrimEnd('\') -eq $parent.TrimEnd('\') -and [IO.Path]::GetFileName($resolved) -eq $tag) {
            Remove-Item -LiteralPath $resolved -Recurse -Force
        }
    } else {
        Write-Warning "Temporary package fixture retained for diagnostics: $root"
    }
}
