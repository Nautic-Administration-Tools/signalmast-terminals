# Builds the programs of a release: they start on a Windows without extra runtimes, and do not
# contain the path of the build folder with your user name.
$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\.."
$env:CARGO_ENCODED_RUSTFLAGS = "-Ctarget-feature=+crt-static", "--remap-path-prefix=$HOME=~" -join [char]0x1f
cargo build --release --locked
if ($LASTEXITCODE) { throw 'The build failed' }
