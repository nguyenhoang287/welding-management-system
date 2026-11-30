$ErrorActionPreference = 'Stop'
$launcher = Join-Path $PSScriptRoot '..\start-rust-server.ps1'
$launcherText = Get-Content -LiteralPath $launcher -Raw
$tokens = $null
$errors = $null
[System.Management.Automation.Language.Parser]::ParseInput($launcherText, [ref]$tokens, [ref]$errors) | Out-Null
if ($errors.Count -ne 0) { throw 'The launcher must parse before its converter can be tested.' }

if (-not $launcherText.Contains('ConvertTo-PostgresUrl')) { throw 'The launcher does not use ConvertTo-PostgresUrl.' }
$builder = Join-Path $PSScriptRoot '..\build-rust-release.ps1'
$builderText = Get-Content -LiteralPath $builder -Raw
if (-not $builderText.Contains(". (Join-Path `$PSScriptRoot 'ConnectionString.ps1')")) {
    throw 'The packaged launcher must stage and load ConnectionString.ps1.'
}
if (-not $builderText.Contains("Copy-Item (Join-Path `$PSScriptRoot 'ConnectionString.ps1')")) {
    throw 'The server package must include ConnectionString.ps1.'
}
. (Join-Path $PSScriptRoot '..\ConnectionString.ps1')

function Assert-Equal($Expected, $Actual, [string]$Message) {
    if ($Expected -cne $Actual) { throw "$Message Expected '$Expected', got '$Actual'." }
}

Assert-Equal 'postgresql://wms:p%40ssword@127.0.0.1:5433/wms' `
    (ConvertTo-PostgresUrl 'Host=127.0.0.1;Port=5433;Database=wms;Username=wms;Password=p@ssword') `
    'Reserved URL characters in the password must be encoded.'

Assert-Equal 'postgresql://user%2Bname:p%2Fss%3Aword@db.example:5432/wms' `
    (ConvertTo-PostgresUrl 'Server=db.example;User ID=user+name;Password=p/ss:word;Database=wms') `
    'User ID aliases and URL delimiters must survive conversion.'

Assert-Equal 'postgresql://u:p%3Bq%3Dr@host:5433/wms' `
    (ConvertTo-PostgresUrl 'Host=host;Port=5433;Database=wms;Username=u;Password="p;q=r"') `
    'Quoted Npgsql values must preserve semicolons and equals signs.'

Assert-Equal 'postgresql://db.example:5432/wms' `
    (ConvertTo-PostgresUrl 'Host=db.example;Database=wms;Username=') `
    'An absent password must not leave an empty user-info delimiter.'

Assert-Equal 'postgresql://:p%40ssword@db.example:5432/wms' `
    (ConvertTo-PostgresUrl 'Host=db.example;Database=wms;Password=p@ssword') `
    'A password without a username must retain the empty user field.'

Assert-Equal 'postgresql://db.example:5432/wms' `
    (ConvertTo-PostgresUrl 'Host=db.example;Database=wms') `
    'Integrated authentication may omit both user and password.'

$rejected = $false
try {
    ConvertTo-PostgresUrl 'Host=db.example;Database=wms;Username=u;Port=0' | Out-Null
} catch {
    $rejected = $_.Exception.Message -eq 'PostgreSQL connection string has an invalid port.'
}
if (-not $rejected) { throw 'An invalid port must be refused.' }

$rejected = $false
try {
    ConvertTo-PostgresUrl 'Host=db.example;Database=wms;Host=other;Username=u;Password=p' | Out-Null
} catch {
    $rejected = $_.Exception.Message -eq "PostgreSQL connection string repeats option 'Host'."
}
if (-not $rejected) { throw 'A repeated option must be refused instead of silently changing the database target.' }

$rejected = $false
try {
    ConvertTo-PostgresUrl 'Host=db.example;Database=wms;Username=u;User ID=other;Password=p' | Out-Null
} catch {
    $rejected = $_.Exception.Message -eq 'PostgreSQL connection string specifies conflicting Username and User ID values.'
}
if (-not $rejected) { throw 'Conflicting username aliases must be refused.' }

Assert-Equal 'postgresql://u:p@host:5433/wms?sslmode=disable' `
    (ConvertTo-PostgresUrl 'Host=host;Port=5433;Database=wms;Username=u;Password=p;SSL Mode=Disable') `
    'Npgsql SSL Mode must become a URL query option.'

Assert-Equal 'postgresql://u:p@host:5433/wms?connect_timeout=15&sslmode=require' `
    (ConvertTo-PostgresUrl 'Host=host;Port=5433;Database=wms;Username=u;Password=p;Timeout=15;SSL Mode=Require') `
    'Known URL-compatible Npgsql options must be retained.'

Assert-Equal 'postgresql://u:p@host:5433/wms' `
    (ConvertTo-PostgresUrl 'Host=host;Port=5433;Database=wms;Username=u;Password=p;Search Path=public') `
    'Unsupported Npgsql options must not become invented query keys.'

Assert-Equal 'postgresql://u:p@host:5433/wms' `
    (ConvertTo-PostgresUrl 'postgresql://u:p@host:5433/wms') `
    'An existing PostgreSQL URL must pass through unchanged.'

Assert-Equal 'postgres://u:p@host:5433/wms' `
    (ConvertTo-PostgresUrl 'postgres://u:p@host:5433/wms') `
    'The postgres scheme alias must also pass through unchanged.'

$rejected = $false
try { ConvertTo-PostgresUrl 'https://not-postgres.example/wms' | Out-Null } catch {
    $rejected = $_.Exception.Message -like 'Malformed PostgreSQL connection string*'
}
if (-not $rejected) { throw 'A non-PostgreSQL URL must not be mistaken for a connection string.' }

$url = [Uri]'postgresql://user%2Bname:p%2Fss%3Aword@db.example:5432/wms?connect_timeout=15&sslmode=require'
Assert-Equal 'user+name' ([Uri]::UnescapeDataString($url.UserInfo.Split(':')[0])) 'Username round-trip'
Assert-Equal 'p/ss:word' ([Uri]::UnescapeDataString($url.UserInfo.Split(':')[1])) 'Password round-trip'
Assert-Equal 'connect_timeout=15&sslmode=require' $url.Query.TrimStart('?') 'Query round-trip'

Write-Host 'PASS: launcher connection-string conversion (11 inputs + 4 rejections + URI round-trip)'
