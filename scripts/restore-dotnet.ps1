#!/usr/bin/env pwsh
# P5-S3 rollback helper: restore the archived .NET source back into src/tests.
# The archive is a MOVE, not a delete; this script only moves the same folders
# back. Run it only when the Rust cutover must be reversed and .NET source is
# needed to rebuild dist\server / dist\desktop.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$archive = Join-Path $root 'archive\dotnet-20261130'
if (-not (Test-Path -LiteralPath $archive)) { throw 'No archive/dotnet-20261130 to restore.' }
foreach ($rel in @('src\WMS.Server','src\WMS.Desktop','src\WMS.Admin','tests\WMS.Server.Tests','tests\WMS.Admin.Tests','legacy')) {
    $from = Join-Path $archive $rel
    $to = Join-Path $root $rel
    if (-not (Test-Path -LiteralPath $from)) { continue }
    New-Item -ItemType Directory -Path (Split-Path -Parent $to) -Force | Out-Null
    Move-Item -LiteralPath $from -Destination $to -Force
}
Write-Host 'Restored .NET source. Restore the removed WMS.sln project entries from git if needed.'
