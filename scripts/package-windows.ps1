$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
Get-Command perl, nasm, cmake | Out-Null
$target = 'x86_64-pc-windows-msvc'
cargo build --release --locked --target $target --bin wqshell
if ($LASTEXITCODE) { exit $LASTEXITCODE }
New-Item -ItemType Directory -Force dist | Out-Null
Compress-Archive -LiteralPath "target/$target/release/wqshell.exe" -DestinationPath dist/wqshell-windows-x64.zip -Force
