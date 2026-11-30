function ConvertTo-PostgresUrl {
    param([Parameter(Mandatory)][string]$InputText)

    # SQLx expects a PostgreSQL URL. Existing URLs are already in that form and
    # must not be encoded a second time. Npgsql's semicolon form is accepted for
    # the shared test/launcher configuration.
    $connectionText = $InputText
    if ($connectionText -match '^(?i:postgres(?:ql)?://)') { return $connectionText }

    # Parse one key/value at a time so a quoted ';' stays inside the value and
    # the parser never mistakes a delimiter inside a password for a new option.
    $connectionLength = $connectionText.Length
    $fields = [ordered]@{}
    $cursor = 0
    while ($cursor -lt $connectionLength) {
        while ($cursor -lt $connectionLength -and [char]::IsWhiteSpace($connectionText[$cursor])) {
            $cursor = $cursor + 1
        }
        if ($cursor -ge $connectionLength) { break }

        $separator = $connectionText.IndexOf('=', $cursor)
        if ($separator -lt 0) { throw "Malformed PostgreSQL connection string near position $cursor." }
        $key = $connectionText.Substring($cursor, $separator - $cursor).Trim()
        if (-not $key) { throw 'PostgreSQL connection string contains an empty option name.' }

        $start = $separator + 1
        while ($start -lt $connectionLength -and [char]::IsWhiteSpace($connectionText[$start])) { $start++ }
        $end = $start
        $quoted = $start -lt $connectionLength -and $connectionText[$start] -eq '"'
        if ($quoted) {
            $end = $start + 1
            while ($end -lt $connectionLength) {
                if ($connectionText[$end] -ne '"') { $end++; continue }
                if ($end + 1 -lt $connectionLength -and $connectionText[$end + 1] -eq '"') { $end += 2; continue }
                break
            }
            if ($end -ge $connectionLength) { throw "Unterminated quoted value for '$key'." }
            $raw = $connectionText.Substring($start + 1, $end - $start - 1)
            $value = $raw.Replace('""', '"')
            $cursor = $end + 1
            while ($cursor -lt $connectionLength -and [char]::IsWhiteSpace($connectionText[$cursor])) { $cursor++ }
            if ($cursor -lt $connectionLength -and $connectionText[$cursor] -ne ';') {
                throw "Unexpected text after quoted value for '$key'."
            }
        } else {
            $end = $connectionText.IndexOf(';', $start)
            if ($end -lt 0) { $end = $connectionLength }
            $value = $connectionText.Substring($start, $end - $start).Trim()
            $cursor = $end
        }

        $normalizedKey = $key.ToLowerInvariant()
        if ($fields.Contains($normalizedKey)) {
            throw "PostgreSQL connection string repeats option '$key'."
        }
        $fields[$normalizedKey] = [string]$value
        if ($cursor -lt $connectionLength -and $connectionText[$cursor] -eq ';') {
            $cursor = $cursor + 1
        }
    }

    if ($fields.Count -eq 0) { throw 'PostgreSQL connection string contains no options.' }
    $hostName = if ($fields['host']) { $fields['host'] } else { $fields['server'] }
    $port = if ($fields['port']) { $fields['port'] } else { '5432' }
    $database = if ($fields['database']) { $fields['database'] } else { $fields['initial catalog'] }
    $username = if ($fields['username']) { $fields['username'] } else { $fields['user id'] }
    $password = $fields['password']
    if ([string]::IsNullOrWhiteSpace($hostName)) { throw 'PostgreSQL connection string lacks Host.' }
    if ([string]::IsNullOrWhiteSpace($database)) { throw 'PostgreSQL connection string lacks Database.' }
    if ([string]::IsNullOrWhiteSpace($port)) { $port = '5432' }
    if (-not $port -or $port -notmatch '^\d+$' -or [int]$port -lt 1 -or [int]$port -gt 65535) {
        throw 'PostgreSQL connection string has an invalid port.'
    }

    $query = [ordered]@{}
    $knownOptions = [ordered]@{
        'application name' = 'application_name'
        'enlist' = 'enlist'
        'max pool size' = 'max_connections'
        'min pool size' = 'min_connections'
        'pooling' = 'pooling'
        'timeout' = 'connect_timeout'
        'command timeout' = 'statement_timeout'
        'keepalive' = 'keepalives'
        'tcp keepalive' = 'tcp_keepalives'
        'tcp keepalive time' = 'tcp_keepalives_idle'
    }
    foreach ($name in $knownOptions.Keys) {
        if (-not $fields[$name]) { continue }
        $value = $fields[$name]
        if ($value -notmatch '^(true|false|\d+)$') {
            throw "PostgreSQL connection option '$name' must be a boolean or integer."
        }
        $query[$knownOptions[$name]] = $value
    }

    $sslMode = $fields['ssl mode']
    if ($sslMode) {
        # Npgsql "No SSL" means prefer plaintext, not "disable TLS entirely".
        # The latter is the stronger statement a workshop deployment may not want.
        $query['sslmode'] = switch ($sslMode.ToLowerInvariant()) {
            'disable' { 'disable' }
            'allow' { 'prefer' }
            'prefer' { 'prefer' }
            'require' { 'require' }
            'verify-ca' { 'verify-ca' }
            'verify-full' { 'verify-full' }
            default { throw "Unsupported SSL Mode: $sslMode" }
        }
    }

    $escape = { param([string]$Text) [Uri]::EscapeDataString($Text) }
    if ($fields.Contains('username') -and $fields.Contains('user id') -and
        $fields['username'] -cne $fields['user id']) {
        throw 'PostgreSQL connection string specifies conflicting Username and User ID values.'
    }
    $userInfo = if ([string]::IsNullOrEmpty($username)) {
        if ($password) { ":$(& $escape $password)" } else { '' }
    } elseif ([string]::IsNullOrEmpty($password)) {
        (& $escape $username)
    } else {
        "$(& $escape $username):$(& $escape $password)"
    }
    $authority = if ($userInfo) { "$userInfo@" } else { '' }
    $path = (& $escape $database)
    $url = "postgresql://${authority}${hostName}:${port}/${path}"
    if ($query.Count -gt 0) {
        $parts = foreach ($item in $query.GetEnumerator()) {
            "$($item.Key)=$(& $escape ([string]$item.Value))"
        }
        $url += '?' + ($parts -join '&')
    }
    $url
}
