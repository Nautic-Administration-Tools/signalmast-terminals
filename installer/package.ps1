# Makes the files of a release in target\package. Run build.ps1 first.
param([string]$Programs = 'target\release')
$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\.."
$version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
$out = Join-Path (Get-Location) 'target\package'
if (Test-Path $out) { Remove-Item $out -Recurse -Force }
$stage = "$out\files"
New-Item -ItemType Directory $stage >$null

foreach ($name in 'term', 'cli', 'share') { Copy-Item "$Programs\signalmast-$name.exe" $stage }
Copy-Item vendor\conpty\conpty.dll, vendor\conpty\OpenConsole.exe $stage
Copy-Item vendor\conpty\LICENSE "$stage\ConPTY-LICENSE.txt"
# Only files that git knows, so that nothing private comes along.
$files = git ls-files README.md CHANGELOG.md CONTRIBUTING.md SECURITY.md LICENSE THIRD-PARTY-LICENSES.txt docs screenshots assets examples deploy
foreach ($file in $files | Where-Object { $_ -notlike '*.cjs' }) {
    $to = Join-Path $stage $file
    New-Item -ItemType Directory -Force (Split-Path $to) >$null
    Copy-Item $file $to
}

# Links that lead nowhere, and traces of whoever built this.
$bad = @(foreach ($page in Get-ChildItem $stage -Recurse -Filter *.md) {
    $text = Get-Content $page.FullName -Raw
    foreach ($m in [regex]::Matches($text, '\]\(([^)#\s]+)[^)]*\)|src(?:set)?="([^"]+)"')) {
        $link = $m.Groups[1].Value + $m.Groups[2].Value
        if ($link -match '^\w+:') { continue }
        if (-not (Test-Path (Join-Path $page.DirectoryName $link))) { "$($page.Name): $link" }
    }
})
$latin = [Text.Encoding]::Latin1
$home1 = $latin.GetString([Text.Encoding]::UTF8.GetBytes($HOME))
$bad += foreach ($exe in Get-ChildItem $stage -Filter signalmast-*.exe) {
    $text = $latin.GetString([IO.File]::ReadAllBytes($exe.FullName))
    if ($text.IndexOf($home1, [StringComparison]::OrdinalIgnoreCase) -ge 0) { "$($exe.Name) contains $HOME" }
    if ($text -match '(?i)vcruntime\d+\.dll') { "$($exe.Name) needs $($Matches[0]), which a new Windows does not have" }
}
if ($bad) { throw "Fix this first:`n$($bad -join "`n")" }

Compress-Archive "$stage\*" "$out\Signalmast-Terminals-Portable.zip" -CompressionLevel Optimal

$tools = 'target\inno-7.1.1'
if (-not (Test-Path "$tools\tools\ISCC.exe")) {
    $zip = "$tools.zip"
    Invoke-WebRequest https://www.nuget.org/api/v2/package/Tools.InnoSetup/7.1.1 -OutFile $zip
    if ((Get-FileHash $zip).Hash -ne '116CC1548C861F2F9BB9AEF9B3017ED834E49804B6435853A8B6BA2E8F76BA67') { throw 'Inno Setup has another checksum' }
    Expand-Archive $zip $tools -Force
}
$numbers = ($version -replace '-.*') + '.0'
& "$tools\tools\ISCC.exe" /Qp "/DVersion=$version" "/DNumbers=$numbers" "/DStage=$stage" "/DOutput=$out" installer\signalmast.iss
if ($LASTEXITCODE) { throw 'The installer was not made' }

Remove-Item $stage -Recurse -Force
$sums = Get-ChildItem $out -File | ForEach-Object { "$((Get-FileHash $_.FullName).Hash.ToLower())  $($_.Name)" }
[IO.File]::WriteAllText("$out\SHA256SUMS.txt", ($sums -join "`n") + "`n")
$sums
