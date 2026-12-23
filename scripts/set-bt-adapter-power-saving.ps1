# Turns the "Allow the computer to turn off this device to save power" setting
# of this PC's USB Bluetooth adapter off (default) or on. Needs an elevated
# PowerShell; started without one it asks for elevation itself.
#
#   scripts\set-bt-adapter-power-saving.ps1            # off
#   scripts\set-bt-adapter-power-saving.ps1 -Enable    # back on
#
# The result is also written to set-bt-adapter-power-saving.log in %TEMP%.
param([switch]$Enable)

$log = Join-Path $env:TEMP 'set-bt-adapter-power-saving.log'
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
    $a = @('-NoProfile', '-File', "`"$PSCommandPath`"")
    if ($Enable) { $a += '-Enable' }
    Start-Process powershell -Verb RunAs -ArgumentList $a
    return
}

$out = @("$(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') want Enable=$([bool]$Enable)")
$radios = Get-PnpDevice -Class Bluetooth -PresentOnly | Where-Object InstanceId -like 'USB\*'
if (-not $radios) { $out += 'no USB Bluetooth adapter present' }
foreach ($r in $radios) {
    $inst = Get-CimInstance -Namespace root\wmi -ClassName MSPower_DeviceEnable |
        Where-Object { $_.InstanceName -like "$($r.InstanceId)*" }
    if (-not $inst) { $out += "$($r.FriendlyName): no power-saving setting"; continue }
    foreach ($i in $inst) {
        $before = $i.Enable
        try {
            Set-CimInstance -InputObject $i -Property @{ Enable = [bool]$Enable } -ErrorAction Stop
            $after = (Get-CimInstance -Namespace root\wmi -ClassName MSPower_DeviceEnable |
                Where-Object InstanceName -eq $i.InstanceName).Enable
            $out += "$($r.FriendlyName) [$($i.InstanceName)]: $before -> $after"
        } catch {
            $out += "$($r.FriendlyName) [$($i.InstanceName)]: failed: $_"
        }
    }
}
$out | Tee-Object -FilePath $log -Append
