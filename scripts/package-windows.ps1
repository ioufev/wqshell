$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
Get-Command perl, nasm, cmake | Out-Null
$target = 'x86_64-pc-windows-msvc'
cargo build --release --locked --target $target -p wqshell-updater --bin wqshell-updater
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$env:WQSHELL_UPDATER_EXE = (Resolve-Path "target/$target/release/wqshell-updater.exe").Path
cargo build --release --locked --target $target --bin wqshell
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$dest = if ($env:WQSHELL_RELEASE -eq '1') { 'dist' } else { 'dist/dev' }
New-Item -ItemType Directory -Force $dest | Out-Null
Compress-Archive -LiteralPath "target/$target/release/wqshell.exe" -DestinationPath "$dest/wqshell-windows-x64.zip" -Force
