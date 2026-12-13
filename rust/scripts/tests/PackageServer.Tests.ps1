#requires -Version 7.0
# Test the packaged launcher with its own loopback-only PostgreSQL and prebuilt Debug or Release binary.
# Run as a separate pwsh process: its only WMS/PG credentials are temporary test values.
param(
    [Parameter(Mandatory)][string]$CargoTarget,
    [ValidateSet("Debug","Release")][string]$Configuration = "Debug",
    [string]$PostgresBin = (Join-Path $env:ProgramFiles 'PostgreSQL\17\bin')
)
$ErrorActionPreference='Stop'
$bin=(Resolve-Path -LiteralPath $PostgresBin).Path
$env:CARGO_TARGET_DIR=(Resolve-Path -LiteralPath $CargoTarget).Path
$repo=(Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..\..')).Path
Push-Location -LiteralPath $repo
$parent=[IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$tag='wms-packaged-launch-'+[guid]::NewGuid().ToString('N')
$root=Join-Path $parent $tag
$null=New-Item -ItemType Directory -Path $root
$pg=$null
$app=$null
$pass=$false
function Free-Port {
 $sock=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0);$sock.Start()
 try{([Net.IPEndPoint]$sock.LocalEndpoint).Port}finally{$sock.Stop()}
}
try {
 $data=Join-Path $root 'pgdata'
 $password=[guid]::NewGuid().ToString('N')
 $pwFile=Join-Path $root 'init-password.txt'
 [IO.File]::WriteAllText($pwFile,$password)
 & (Join-Path $bin 'initdb.exe') -D $data -U wms_package_fixture --pwfile=$pwFile --auth=scram-sha-256 --encoding=UTF8 --no-locale | Out-Null
 if($LASTEXITCODE -ne 0){throw 'Fixture init failed'}
 # A synthetic fixture password is cleaned when the private folder is removed.
 $pp=Free-Port
 $out=Join-Path $root 'package'
 pwsh -NoProfile -ExecutionPolicy Bypass -File 'rust/scripts/build-rust-release.ps1' -Configuration $Configuration -Package server -SkipBuild -OutputDirectory $out
 if($LASTEXITCODE -ne 0){throw 'Package candidate did not build'}
 $env:PGPASSWORD=$password
 $pspec=@{
   FilePath=Join-Path $bin 'postgres.exe'
   ArgumentList=@('-D',('"' + $data + '"'),'-h','127.0.0.1','-p',"$pp")
   RedirectStandardOutput=Join-Path $root 'pg.out.log'
   RedirectStandardError=Join-Path $root 'pg.err.log'
   WindowStyle='Hidden'
   PassThru=$true
 }
 $pg=Start-Process @pspec
 $ready=$false
 for($i=0;$i -lt 40;$i++){
   & (Join-Path $bin 'pg_isready.exe') -h 127.0.0.1 -p $pp -U wms_package_fixture -d postgres -q
   if($LASTEXITCODE -eq 0){$ready=$true;break}
   Start-Sleep -Milliseconds 500
 }
 if(!$ready){throw 'Private PostgreSQL failed to start'}
 $pidRows=Get-Content -LiteralPath (Join-Path $data 'postmaster.pid')
 if([int]$pidRows[0] -ne $pg.Id -or [int]$pidRows[3] -ne $pp){throw 'Not the packaged-server fixture DB'}
 $env:WMS_DATABASE_URL="postgres://wms_package_fixture:$($password)@127.0.0.1:$pp/postgres"
 $env:WMS_FILE_ROOT=Join-Path $root 'file-store'
 foreach($readOnly in @($false,$true)){
   do {$port=Free-Port} while($port -eq $pp)
   $bind="127.0.0.1:$port"
   $appRoot=Join-Path $out 'server'
   $launch=Join-Path $appRoot 'start-rust-server.ps1'
   $params=@{Bind=$bind;LogDirectory=(Join-Path $root 'private-server-logs');ReadOnly=$readOnly}
   $output=& $launch @params
   $match=[regex]::Match(($output -join [Environment]::NewLine),'\(PID (\d+)\)')
   if(!$match.Success){throw 'Packaged launcher did not identify the PID'}
   $candidate=Get-Process -Id ([int]$match.Groups[1].Value)
   if($candidate.Path -ne (Join-Path $appRoot 'wms-server.exe')){throw 'Not our packaged server process'}
   $app=$candidate
   $doc=Invoke-RestMethod "http://$bind/openapi/v1.json" -TimeoutSec 5
   $patch=$doc.paths.PSObject.Properties['/api/v1/projects/{code}/data-control/rows']
   $reads=$doc.paths.PSObject.Properties['/api/v1/projects/{code}/data-control']
   if(!$reads -or !$reads.Value.get -or ((!$readOnly) -ne ($null -ne $patch -and $null -ne $patch.Value.patch))){throw "Unexpected packaged read/write routes for readOnly=$readOnly"}
   if(!$readOnly){
     python -B scripts/verify-api.py "http://$bind" --check-docs
     if($LASTEXITCODE -ne 0){throw 'Packaged API and docs disagree'}
   }
   $app.Kill(); $app.WaitForExit(); $app=$null
 }
 $pass=$true
 Write-Output 'PASS: packaged server starts on private PostgreSQL in both profiles, with correct read/write routes.'
} finally {
 if($app -and !$app.HasExited){$app.Kill();$app.WaitForExit()}
 $pidFile=Join-Path $data 'postmaster.pid'
 if($pg -and !$pg.HasExited -and (Test-Path -LiteralPath $pidFile) -and [int](Get-Content -LiteralPath $pidFile -TotalCount 1) -eq $pg.Id){
   & (Join-Path $bin 'pg_ctl.exe') stop -D $data -m fast -w
   if($LASTEXITCODE -ne 0){$pass=$false}
 }
 Pop-Location
 if($pass -and (!$pg -or $pg.HasExited)){
   $resolved=(Resolve-Path -LiteralPath $root).Path
   if(([IO.Path]::GetDirectoryName($resolved).TrimEnd('\') -eq $parent.TrimEnd('\')) -and ([IO.Path]::GetFileName($resolved) -eq $tag)){
       Remove-Item -LiteralPath $resolved -Recurse -Force
   }
 }
}
