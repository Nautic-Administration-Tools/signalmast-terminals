# An example for Signalmast Terminals: a file browser for a ZIP archive that can only be read.
# Signalmast sends one question at a time as a line of JSON and waits for one answer.
$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding $false
[Console]::OutputEncoding = $utf8
$in = New-Object System.IO.StreamReader ([Console]::OpenStandardInput()), $utf8
Add-Type -AssemblyName System.IO.Compression.FileSystem

function Answer($message) { [Console]::WriteLine(($message | ConvertTo-Json -Compress -Depth 4)) }

try {
    $path = ($in.ReadLine() | ConvertFrom-Json).session.host
    $zip = [System.IO.Compression.ZipFile]::OpenRead($path)
} catch {
    Answer @{ type = 'error'; text = $_.Exception.GetBaseException().Message }
    exit 1
}

# Every folder with what it contains. An archive does not have to mention its folders.
# Names that differ only in capitals are different files, which @{ } would mix up.
function New-Table { New-Object System.Collections.Hashtable ([System.StringComparer]::Ordinal) }
$folders = New-Table
$folders['/'] = New-Table
$files = New-Table
function Add-Folder($path) {
    if ($folders.ContainsKey($path)) { return }
    $folders[$path] = New-Table
    $at = $path.LastIndexOf('/')
    $parent = if ($at -eq 0) { '/' } else { $path.Substring(0, $at) }
    Add-Folder $parent
    $name = $path.Substring($at + 1)
    $folders[$parent][$name] = @{ name = $name; folder = $true }
}
foreach ($entry in $zip.Entries) {
    $parts = @($entry.FullName -split '[\\/]' | Where-Object { $_ -and $_ -ne '.' -and $_ -ne '..' })
    if (-not $parts) { continue }
    $path = '/' + ($parts -join '/')
    if ($entry.FullName -match '[\\/]$') { Add-Folder $path; continue }
    $parent = '/' + (@($parts | Select-Object -SkipLast 1) -join '/')
    Add-Folder $parent
    # An archive can have two files with one name.
    $name = $parts[-1]
    for ($i = 2; $folders[$parent].ContainsKey($name); $i++) { $name = "$($parts[-1]) ($i)" }
    $files[$parent.TrimEnd('/') + '/' + $name] = $entry
    $folders[$parent][$name] = @{
        name = $name; size = $entry.Length; modified = $entry.LastWriteTime.ToUnixTimeSeconds()
    }
}

Answer @{ type = 'ready'; can = @() }
$stream = $null
$buffer = New-Object byte[] 196608
while ($null -ne ($line = $in.ReadLine())) {
    try {
        $ask = $line | ConvertFrom-Json
        switch ($ask.do) {
            'list' {
                $path = if ($ask.path -eq '.') { '/' } else { '/' + $ask.path.Trim('/') }
                if (-not $folders.ContainsKey($path)) { throw 'No such folder' }
                Answer @{ type = 'list'; path = $path; entries = @($folders[$path].Values) }
            }
            'stat' {
                $path = '/' + $ask.path.Trim('/')
                $at = $path.LastIndexOf('/')
                $parent = if ($at -eq 0) { '/' } else { $path.Substring(0, $at) }
                $name = $path.Substring($at + 1)
                if ($path -eq '/') { Answer @{ type = 'entry'; entry = @{ name = '/'; folder = $true } } }
                elseif ($folders.ContainsKey($parent) -and $folders[$parent].ContainsKey($name)) {
                    Answer @{ type = 'entry'; entry = $folders[$parent][$name] }
                } else { Answer @{ type = 'missing' } }
            }
            'get' {
                $path = '/' + $ask.path.Trim('/')
                if (-not $files.ContainsKey($path)) { throw 'No such file' }
                $stream = $files[$path].Open()
                Answer @{ type = 'done'; size = $files[$path].Length }
            }
            'more' {
                $n = $stream.Read($buffer, 0, $buffer.Length)
                if ($n -eq 0) { $stream.Dispose() }
                Answer @{ type = 'data'; data = [Convert]::ToBase64String($buffer, 0, $n) }
            }
            'stop' {
                if ($stream) { $stream.Dispose() }
                Answer @{ type = 'done' }
            }
            default { throw 'A ZIP archive can only be read here' }
        }
    } catch {
        Answer @{ type = 'error'; text = $_.Exception.GetBaseException().Message }
    }
}
