#!/usr/bin/env pwsh
# Run the test suites. Two agents must never run this against the same project at
# the same time — the old repo's AGENTS.md says so, and it is the same here: the
# Desktop/Server test hosts bind fixed ports and write into shared temp roots.
$ErrorActionPreference = 'Stop'
$dotnet = Join-Path $env:LOCALAPPDATA 'Microsoft\dotnet\dotnet.exe'
$root = Split-Path -Parent $PSScriptRoot
& $dotnet test (Join-Path $root 'WMS.sln') -c Release @args
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
