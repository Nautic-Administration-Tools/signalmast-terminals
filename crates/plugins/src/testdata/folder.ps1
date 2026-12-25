# Serves a local folder with every action, for the tests.
$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding $false
[Console]::OutputEncoding = $utf8
$in = New-Object System.IO.StreamReader ([Console]::OpenStandardInput()), $utf8
function Answer($m) { [Console]::WriteLine(($m | ConvertTo-Json -Compress -Depth 4)) }
$request = $in.ReadLine() | ConvertFrom-Json
$root = $request.session.host
if ($request.session.user -eq 'ask') {
    Answer @{ type = 'ask'; text = 'Password?'; secret = $true }
    $answer = $in.ReadLine() | ConvertFrom-Json
    if ($answer.text -ne 'open sesame') { Answer @{ type = 'error'; text = 'Wrong password' }; exit 1 }
}
Answer @{ type = 'ready'; can = @('mkdir', 'rename', 'remove') }
function Item($i) {
    $folder = $i -is [IO.DirectoryInfo]
    $e = @{ name = $i.Name; folder = $folder; link = [bool]($i.Attributes -band [IO.FileAttributes]::ReparsePoint) }
    if (-not $folder) { $e.size = $i.Length }
    $e
}
$stream = $null; $part = $null; $final = $null; $replace = $false
$buffer = New-Object byte[] 100000
while ($null -ne ($line = $in.ReadLine())) {
    try {
        $ask = $line | ConvertFrom-Json
        $path = if ($ask.path -eq '.') { '/' } else { $ask.path }
        $local = Join-Path $root "$path"
        switch ($ask.do) {
            'list' { Answer @{ type = 'list'; path = $path; entries = @(Get-ChildItem -Force -LiteralPath $local | ForEach-Object { Item $_ }) } }
            'stat' {
                if ($path -eq '/die') { [Console]::Error.WriteLine('went away'); exit 7 }
                if ($path -eq '/tell') { throw "No login for $($answer.text)" }
                if ($path -eq '/twice') { Answer @{ type = 'missing' } }
                if (Test-Path -LiteralPath $local) { Answer @{ type = 'entry'; entry = (Item (Get-Item -Force -LiteralPath $local)) } }
                else { Answer @{ type = 'missing' } }
            }
            'get' {
                $stream = [IO.File]::OpenRead($local); $part = $null
                # One file claims to be longer than it is.
                $size = $stream.Length; if ($path -eq '/short') { $size++ }
                Answer @{ type = 'done'; size = $size }
            }
            'more' {
                $n = $stream.Read($buffer, 0, $buffer.Length)
                if ($n -eq 0) { $stream.Dispose() }
                Answer @{ type = 'data'; data = [Convert]::ToBase64String($buffer, 0, $n) }
            }
            'put' {
                if (-not $ask.overwrite -and (Test-Path -LiteralPath $local)) { throw 'It exists' }
                $final = $local; $replace = $ask.overwrite; $part = "$local.$([Guid]::NewGuid()).part"
                $stream = [IO.File]::Open($part, [IO.FileMode]::CreateNew); Answer @{ type = 'done' }
            }
            'data' { $b = [Convert]::FromBase64String($ask.data); $stream.Write($b, 0, $b.Length); Answer @{ type = 'done' } }
            'end' {
                $stream.Dispose()
                # Neither of the two leaves the user without a file.
                if ($replace -and (Test-Path -LiteralPath $final)) { [IO.File]::Replace($part, $final, [NullString]::Value) }
                else { [IO.File]::Move($part, $final) }
                $part = $null; Answer @{ type = 'done' }
            }
            'stop' { $stream.Dispose(); if ($part) { [IO.File]::Delete($part) }; Answer @{ type = 'done' } }
            'mkdir' { [void][IO.Directory]::CreateDirectory($local); Answer @{ type = 'done' } }
            'rename' { [IO.Directory]::Move((Join-Path $root $ask.from), (Join-Path $root $ask.to)); Answer @{ type = 'done' } }
            'remove' { if ($ask.folder) { [IO.Directory]::Delete($local) } else { [IO.File]::Delete($local) }; Answer @{ type = 'done' } }
            default { throw 'Unknown' }
        }
    } catch { Answer @{ type = 'error'; text = $_.Exception.GetBaseException().Message } }
}
