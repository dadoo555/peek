# Fake sessions to try the indicator without Claude.
#   .\simulate.ps1 working -Id a    session "demo-a" starts working
#   .\simulate.ps1 ready -Id a      ...finishes   -> green "done" animation
#   .\simulate.ps1 waiting -Id b    session "demo-b" asks -> yellow "question" animation
#   .\simulate.ps1 clear            removes all fake sessions
param(
    [Parameter(Mandatory)][ValidateSet('waiting', 'working', 'ready', 'idle', 'clear')]$State,
    [string]$Id = $State
)
$hook = Join-Path $PSScriptRoot 'bin\peek-hook.exe'
if ($State -eq 'clear') {
    Remove-Item (Join-Path $PSScriptRoot 'bin\state\demo-*.json') -ErrorAction SilentlyContinue
    return
}
$event = @{ waiting = 'PermissionRequest'; working = 'UserPromptSubmit'; ready = 'Stop'; idle = 'SessionStart' }[$State]
$json = @{ session_id = "demo-$Id"; hook_event_name = $event; cwd = "C:\demo\$Id"; tool_name = 'Bash' } | ConvertTo-Json -Compress
$json | & $hook
