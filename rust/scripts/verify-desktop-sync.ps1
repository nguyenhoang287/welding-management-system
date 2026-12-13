#requires -Version 7.0
<#
.SYNOPSIS
    Verifies two Desktop API profiles using an isolated WMS Server and PostgreSQL.
.DESCRIPTION
    Creates its own temporary cluster and synthetic users. Never accepts an
    existing server or connection string. Run in a new pwsh process.
#>
param(
    [string]$PostgresBin = (Join-Path $env:ProgramFiles 'PostgreSQL\17\bin'),
    [string]$CargoTarget = (Join-Path ([IO.Path]::GetTempPath()) 'wms-desktop-sync-target'),
    [switch]$RegisterContracts,
    [switch]$WorkspaceChecks,
    [switch]$ImportContracts
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$repo = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$tempParent = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$fixtureId = [guid]::NewGuid().ToString('N')
$root = Join-Path $tempParent "wms-desktop-sync-$fixtureId"
$null = New-Item -Path $root -ItemType Directory
$data = Join-Path $root 'pgdata'
$pg = $null
$server = $null
$success = $false

function Assert-LastExit([string]$Operation) {
    if ($LASTEXITCODE -ne 0) { throw "$Operation failed (exit $LASTEXITCODE)." }
}

function Free-Port {
    $socket = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $socket.Start()
    try { return ([Net.IPEndPoint]$socket.LocalEndpoint).Port }
    finally { $socket.Stop() }
}

function Wait-Until([scriptblock]$Probe, [string]$Operation) {
    $until = (Get-Date).AddSeconds(45)
    while ((Get-Date) -lt $until) {
        if (& $Probe) { return }
        Start-Sleep -Milliseconds 500
    }
    throw "$Operation did not become ready."
}

Push-Location -LiteralPath $repo
try {
    $env:CARGO_TARGET_DIR = [IO.Path]::GetFullPath($CargoTarget)
    $env:CARGO_BUILD_JOBS = '2'
    cargo build --offline --locked --manifest-path rust/Cargo.toml -p wms-server -j 2
    Assert-LastExit 'WMS Server build'

    $pgUser = 'wms_sync_fixture'
    $pgPassword = [guid]::NewGuid().ToString('N')
    $pgPort = Free-Port
    do { $apiPort = Free-Port } while ($apiPort -eq $pgPort -or $apiPort -lt 49152)
    $pwFile = Join-Path $root 'init-password.txt'
    [IO.File]::WriteAllText($pwFile, $pgPassword)
    & (Join-Path $PostgresBin 'initdb.exe') -D $data -U $pgUser --pwfile=$pwFile --auth=scram-sha-256 --encoding=UTF8 --no-locale | Out-Null
    Assert-LastExit 'PostgreSQL fixture init'
    Remove-Item -LiteralPath $pwFile
    $env:PGPASSWORD = $pgPassword
    $pgStart = @{
        FilePath = Join-Path $PostgresBin 'postgres.exe'
        ArgumentList = @('-D', ('"' + $data + '"'), '-h', '127.0.0.1', '-p', "$pgPort")
        RedirectStandardOutput = Join-Path $root 'pg.out.log'
        RedirectStandardError = Join-Path $root 'pg.err.log'
        WindowStyle = 'Hidden'
        PassThru = $true
    }
    $pg = Start-Process @pgStart
    Wait-Until {
        & (Join-Path $PostgresBin 'pg_isready.exe') -h 127.0.0.1 -U $pgUser -d postgres -p $pgPort -q
        $LASTEXITCODE -eq 0
    } 'Private PostgreSQL'
    $pidRows = Get-Content -LiteralPath (Join-Path $data 'postmaster.pid')
    if ([int]$pidRows[0] -ne $pg.Id -or [int]$pidRows[3] -ne $pgPort) {
        throw 'Refusing to seed a database that is not the fixture.'
    }

    $address = "127.0.0.1:$apiPort"
    $project = "SYNC-FIXTURE-$($fixtureId.Substring(0, 10))"
    $env:WMS_DATABASE_URL = "postgres://$($pgUser):$($pgPassword)@127.0.0.1:$pgPort/postgres"
    $env:WMS_MIGRATIONS_DIR = Join-Path $repo 'db\migrations'
    $env:WMS_ENABLE_WRITES = 'true'
    $env:WMS_BIND = $address
    $env:WMS_FILE_ROOT = Join-Path $root 'files'
    $env:WMS_BOOTSTRAP_PASSWORD = "Fixture1!$fixtureId"
    $env:WMS_SYNC_SMOKE_PASSWORD = $env:WMS_BOOTSTRAP_PASSWORD
    $env:WMS_SYNC_SMOKE_PROJECT = $project
    $env:WMS_SYNC_SMOKE_ADDRESS = $address
    $serverExe = Join-Path $env:CARGO_TARGET_DIR 'debug\wms-server.exe'
    & $serverExe --bootstrap-admin sync_writer | Out-Null
    Assert-LastExit 'Fixture bootstrap'
    $seed = @"
BEGIN;
INSERT INTO app_user(org_id, username, display_name, role, password_hash, is_active)
SELECT org_id, 'sync_follower', 'Fixture Follower', 'Admin', password_hash, TRUE
FROM app_user WHERE username = 'sync_writer';

INSERT INTO project (org_id, code, name)
SELECT id, '$project', 'Disposable sync fixture' FROM org WHERE code = 'LOCAL';

INSERT INTO qac_import_batch
  (project_id, dataset_kind, source_name, source_sha256, source_sheet, project_code,
   row_count, mapping_revision, imported_at, created_at, updated_at)
SELECT id, 'WeldMap', 'synthetic.xlsx', repeat('0',64), 'Fixture', code,
       1, 'r1', now(), now(), now()
FROM project WHERE code = '$project';

INSERT INTO weld_map_row (project_id, weld_map_drawing_no, joint_no, batch_id, weld_location)
SELECT project_id, 'SYNC-DRAW', joint, id, 'OLD-SYNC-LOCATION'
FROM qac_import_batch CROSS JOIN (VALUES ('SYNC-JOINT'), ('SYNC-JOINT-2')) AS j(joint)
WHERE project_code = '$project';

INSERT INTO report_document (project_id, kind, report_no)
SELECT id, 'Summary', 'OLD-SYNC-REPORT' FROM project WHERE code = '$project';
INSERT INTO report_document (project_id, kind, report_no, notes)
SELECT id, 'Summary', 'DEST-SYNC-REPORT', 'do not replace destination' FROM project WHERE code = '$project';

INSERT INTO report_document_joint (project_id, report_id, weld_map_drawing_no, joint_no)
SELECT r.project_id, r.id, 'SYNC-DRAW', joint
FROM report_document r JOIN project p ON p.id = r.project_id
CROSS JOIN (VALUES ('SYNC-JOINT'), ('SYNC-JOINT-2')) AS j(joint)
WHERE p.code = '$project' AND r.report_no = 'OLD-SYNC-REPORT';
COMMIT;
"@
    $seed | & (Join-Path $PostgresBin 'psql.exe') -X -w -h 127.0.0.1 -U $pgUser -d postgres -p $pgPort -v ON_ERROR_STOP=1 | Out-Null
    Assert-LastExit 'Fixture data seed'

    $serverStart = @{
        FilePath = $serverExe
        WorkingDirectory = $repo
        RedirectStandardOutput = Join-Path $root 'server.out.log'
        RedirectStandardError = Join-Path $root 'server.err.log'
        WindowStyle = 'Hidden'
        PassThru = $true
    }
    $server = Start-Process @serverStart
    Wait-Until {
        if ($server.HasExited) { throw 'WMS fixture exited before becoming ready.' }
        try { (Invoke-WebRequest -Uri "http://$address/readyz" -TimeoutSec 2).StatusCode -eq 200 }
        catch { $false }
    } 'WMS fixture API'

    $testArgs = @('test','--offline','--locked','--manifest-path','rust/Cargo.toml','-p','wms-api','-j','2','--lib',
        'changes::smoke::real_server_edit_and_unlink_reach_an_offline_profile','--','--exact','--ignored')
    cargo @testArgs
    Assert-LastExit 'Two-profile WMS sync smoke'
    if ($RegisterContracts -or $WorkspaceChecks -or $ImportContracts) {
        $env:WMS_TEST_CONNECTION = "Host=127.0.0.1;Port=$pgPort;Database=postgres;Username=$pgUser;Password=$pgPassword"
    }
    if ($WorkspaceChecks) {
        cargo test --offline --locked --manifest-path rust/Cargo.toml --workspace -j 2 --no-fail-fast -- --test-threads=2
        Assert-LastExit 'WMS workspace with private PostgreSQL'
    } elseif ($RegisterContracts) {
        cargo test --offline --locked --manifest-path rust/Cargo.toml -p wms-server -j 2 --test materials_write --test registers_write
        Assert-LastExit 'PostgreSQL register contracts'
    }
    if ($ImportContracts -and !$WorkspaceChecks) {
        cargo test --offline --locked --manifest-path rust/Cargo.toml -p wms-server -j 2 --lib --test import_write
        Assert-LastExit 'PostgreSQL workbook import contracts'
    }
    $success = $true
}
finally {
    if ($server -and !$server.HasExited) {
        $server.Kill()
        $server.WaitForExit()
    }
    $pidFile = Join-Path $data 'postmaster.pid'
    if ($pg -and !$pg.HasExited -and (Test-Path -LiteralPath $pidFile)) {
        if ([int](Get-Content -LiteralPath $pidFile -TotalCount 1) -eq $pg.Id) {
            & (Join-Path $PostgresBin 'pg_ctl.exe') stop -D $data -m fast -w
            if ($LASTEXITCODE -ne 0) { $success = $false }
        }
    }
    Pop-Location
    if ($success -and (!$pg -or $pg.HasExited)) {
        $resolved = (Resolve-Path -LiteralPath $root).Path
        if (([IO.Path]::GetDirectoryName($resolved).TrimEnd('\') -eq $tempParent.TrimEnd('\')) -and
            ([IO.Path]::GetFileName($resolved) -eq "wms-desktop-sync-$fixtureId")) {
            Remove-Item -LiteralPath $resolved -Recurse -Force
        }
    } else {
        Write-Warning "Synthetic test fixture retained for diagnostics: $root"
    }
}
