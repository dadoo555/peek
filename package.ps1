# Builds the single self-installing exe to share: dist\Peek.exe
# (the hook exe is embedded; on first run it asks, installs to %USERPROFILE%\.claude\peek,
# adds the hooks, registers autostart and starts).
# With $env:PEEK_VERSION set (e.g. 0.1.6, as the release workflow does), the exe also
# updates itself from GitHub releases. Without it, it never does.
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$manifest = Join-Path $root 'Cargo.toml'
$dist = Join-Path $root 'dist'

# cargo writes progress to stderr; in PowerShell 5.1 that must not become a fatal error.
$ErrorActionPreference = 'Continue'
cargo build --release --manifest-path $manifest --bin peek-hook 2>&1 | ForEach-Object { "$_" }
if ($LASTEXITCODE -ne 0) { throw 'Hook build failed' }
$env:PEEK_HOOK_EXE = Join-Path $root 'target\release\peek-hook.exe'
cargo build --release --manifest-path $manifest --bin peek --features bundle `
    --target-dir (Join-Path $root 'target\bundle') 2>&1 | ForEach-Object { "$_" }
if ($LASTEXITCODE -ne 0) { throw 'App build failed' }
$ErrorActionPreference = 'Stop'

New-Item -ItemType Directory -Force $dist | Out-Null
$out = Join-Path $dist 'Peek.exe'
Copy-Item (Join-Path $root 'target\bundle\release\peek.exe') $out -Force
Get-Item $out | Select-Object FullName, @{ n = 'KB'; e = { [math]::Round($_.Length / 1KB) } }
