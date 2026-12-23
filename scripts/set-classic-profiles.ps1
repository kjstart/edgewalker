# Disable or enable the Classic Bluetooth profile devices (audio sink, hands-free,
# AVRCP, serial port) that Windows created for the given Bluetooth addresses.
# The pairing itself and the LE (keyboard + mouse) devices are not touched.
# Needs an elevated PowerShell. Reversible: run again with -State on.
#   .\set-classic-profiles.ps1 -Address AABBCCDDEEFF,112233445566 -State off
param(
    [Parameter(Mandatory = $true)][string[]]$Address,
    [Parameter(Mandatory = $true)][ValidateSet('on', 'off')][string]$State,
    [string]$LogPath
)
$Address = @($Address | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
foreach ($x in $Address) { if ($x -notmatch '^[0-9A-Fa-f]{12}$') { throw "not a Bluetooth address (12 hex digits): $x" } }
$profiles = '110A', '110C', '110E', '111F', '1101'   # A2DP sink, AVRCP target, AVRCP, hands-free HF, serial port
$pattern = '^BTHENUM\\\{0000(' + ($profiles -join '|') + ')-0000-1000-8000-00805F9B34FB\}.*(' + ($Address -join '|') + ')'
$out = @()
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
    $out += 'not elevated: nothing changed'
} else {
    foreach ($d in (Get-PnpDevice | Where-Object { $_.InstanceId -match $pattern } | Sort-Object InstanceId)) {
        try {
            if ($State -eq 'off') { Disable-PnpDevice -InstanceId $d.InstanceId -Confirm:$false -ErrorAction Stop }
            else { Enable-PnpDevice -InstanceId $d.InstanceId -Confirm:$false -ErrorAction Stop }
            $r = 'ok'
        } catch { $r = 'FAILED: ' + $_.Exception.Message }
        $out += '{0} | {1} | {2}' -f $r, $d.FriendlyName, $d.InstanceId
    }
    $out += '--- now'
    $out += Get-PnpDevice | Where-Object { $_.InstanceId -match $pattern } | Sort-Object InstanceId | ForEach-Object { '{0} | {1} | {2}' -f $_.Status, $_.FriendlyName, $_.InstanceId }
}
$out
if ($LogPath) { $out | Set-Content -LiteralPath $LogPath -Encoding UTF8 }
