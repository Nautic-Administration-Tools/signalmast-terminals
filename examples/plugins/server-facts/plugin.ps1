# An example for Signalmast Terminals. It reads one line of JSON and answers with lines of JSON.
$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding $false
[Console]::OutputEncoding = $utf8
$in = New-Object System.IO.StreamReader ([Console]::OpenStandardInput()), $utf8

function Reply($message) { [Console]::WriteLine(($message | ConvertTo-Json -Compress)) }

try {
    $request = $in.ReadLine() | ConvertFrom-Json
    switch ($request.command) {
        'names' {
            $name = $request.session.host
            if (-not $name) { throw 'This session has no server.' }
            $found = [System.Net.Dns]::GetHostEntry($name)
            $lines = @("Name:      $($found.HostName)") + ($found.AddressList | ForEach-Object { "Address:   $_" })
            Reply @{ type = 'show'; title = $name; text = $lines -join "`n" }
        }
        'errors' {
            $lines = @($request.output -split "`r?`n" | Where-Object { $_ -match 'error|failed|denied' })
            if ($lines.Count) { Reply @{ type = 'show'; title = "$($lines.Count) lines"; text = $lines -join "`n" } }
            else { Reply @{ type = 'notice'; text = 'No errors found.' } }
        }
        'quote' {
            $text = $request.selection.Trim() -replace "'", "'\''"
            Reply @{ type = 'insert'; text = "'$text'" }
        }
    }
} catch {
    Reply @{ type = 'error'; text = $_.Exception.Message }
    exit 1
}
