#!/usr/bin/env pwsh
# Build the solution in Release. Wave 0 rule: the domain layer is a VERBATIM copy of
# the old WMS.Domain, so a build failure there means someone edited a file that
# must stay byte-identical to the rules the old system shipped.
$ErrorActionPreference = 'Stop'
$dotnet = Join-Path $env:LOCALAPPDATA 'Microsoft\dotnet\dotnet.exe'
$root = Split-Path -Parent $PSScriptRoot
& $dotnet build (Join-Path $root 'WMS.sln') -c Release @args
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
