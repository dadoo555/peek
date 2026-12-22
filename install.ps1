# Developer install: builds, copies to .\bin and (re)starts Peek from there.
#   .\install.ps1              build, copy and start
#   .\install.ps1 -Hooks       also add the hooks to ~/.claude/settings.json (with backup)
#   .\install.ps1 -Autostart   also start it with Windows (shortcut in the Startup folder)
#   .\install.ps1 -StartMenu   also add it to the Start menu (and so to Windows search)
# Run -Autostart and -StartMenu from a normal terminal, not from inside the Claude app:
# the app is packaged, so a shortcut written from there may land in a private copy of
# the folder.
param([switch]$Hooks, [switch]$Autostart, [switch]$StartMenu, [switch]$NoStart)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$bin = Join-Path $root 'bin'

# cargo writes progress to stderr; in PowerShell 5.1 that must not become a fatal error.
$ErrorActionPreference = 'Continue'
cargo build --release --manifest-path (Join-Path $root 'Cargo.toml') 2>&1 | ForEach-Object { "$_" }
if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
$ErrorActionPreference = 'Stop'

New-Item -ItemType Directory -Force (Join-Path $bin 'state') | Out-Null
# 'claude-status' is the app's earlier name.
Get-Process peek, claude-status -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 300
Remove-Item (Join-Path $bin 'claude-status*.exe') -ErrorAction SilentlyContinue
foreach ($exe in 'peek.exe', 'peek-hook.exe') {
    for ($i = 0; ; $i++) {
        try { Copy-Item (Join-Path $root "target\release\$exe") $bin -Force; break }
        catch { if ($i -ge 20) { throw } ; Start-Sleep -Milliseconds 150 }
    }
}

if ($Hooks) { & (Join-Path $bin 'peek-hook.exe') install }

if ($Autostart) {
    $startup = [Environment]::GetFolderPath('Startup')
    Remove-Item (Join-Path $startup 'Claude Status.lnk') -ErrorAction SilentlyContinue
    $lnk = Join-Path $startup 'Peek.lnk'
    $sh = (New-Object -ComObject WScript.Shell).CreateShortcut($lnk)
    $sh.TargetPath = Join-Path $bin 'peek.exe'
    $sh.WorkingDirectory = $bin
    $sh.Description = 'Peek: Claude Code at a glance'
    $sh.Save()
    "Autostart shortcut: $lnk"
}

if ($StartMenu) {
    # The Start menu entry is what makes Peek show up in Windows search.
    $lnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'Peek.lnk'
    $sh = (New-Object -ComObject WScript.Shell).CreateShortcut($lnk)
    $sh.TargetPath = Join-Path $bin 'peek.exe'
    $sh.WorkingDirectory = $bin
    $sh.Description = 'Peek: Claude Code at a glance'
    $sh.Save()
    "Start menu shortcut: $lnk"
}

# Started through explorer so it runs as an independent process.
if (-not $NoStart) { Start-Process explorer.exe (Join-Path $bin 'peek.exe') }
