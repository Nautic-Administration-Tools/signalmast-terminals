# An example for Signalmast Terminals: a terminal session over a plain TCP connection.
# Signalmast sends lines of JSON with input, and this program answers with lines of JSON with output.
$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding $false
[Console]::OutputEncoding = $utf8
$in = New-Object System.IO.StreamReader ([Console]::OpenStandardInput()), $utf8

function Send($message) { [Console]::WriteLine(($message | ConvertTo-Json -Compress)) }
function Show([byte[]]$bytes) { Send @{ type = 'output'; data = [Convert]::ToBase64String($bytes) } }

try {
    $session = ($in.ReadLine() | ConvertFrom-Json).session
    $client = New-Object System.Net.Sockets.TcpClient
    $client.Connect($session.host, $session.port)
    $net = $client.GetStream()
    Show $utf8.GetBytes("Connected to $($session.host), port $($session.port)`r`n")

    $buffer = New-Object byte[] 16384
    $data = $net.ReadAsync($buffer, 0, $buffer.Length)
    $line = $in.ReadLineAsync()
    while ($true) {
        [void][System.Threading.Tasks.Task]::WaitAny([System.Threading.Tasks.Task[]]@($data, $line))
        if ($data.IsCompleted) {
            $n = $data.Result
            if ($n -eq 0) { break }
            Show $buffer[0..($n - 1)]
            $data = $net.ReadAsync($buffer, 0, $buffer.Length)
        }
        if ($line.IsCompleted) {
            # The tab is closed.
            if ($null -eq $line.Result) { break }
            $message = $line.Result | ConvertFrom-Json
            if ($message.type -eq 'input') {
                # Enter is one character in a terminal and two in most text protocols.
                # This encoding has one character for every byte, so that all others stay the same.
                $latin = [System.Text.Encoding]::GetEncoding(28591)
                $text = $latin.GetString([Convert]::FromBase64String($message.data)) -replace "`r", "`r`n"
                $bytes = $latin.GetBytes($text)
                Show $bytes
                $net.Write($bytes, 0, $bytes.Length)
            }
            $line = $in.ReadLineAsync()
        }
    }
} catch {
    Send @{ type = 'error'; text = $_.Exception.GetBaseException().Message }
    exit 1
}
