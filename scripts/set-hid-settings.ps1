# Sets standard-HID-mode fields in %APPDATA%\Edgewalker\settings.json,
# keeping every other field. Prints the non-secret fields before and after.
param(
    [int]$MacWidth = 1920,
    [int]$MacHeight = 1080,
    [string]$PointerMode = 'absolute_only',
    [double]$PointerScale = 0.35
)
$ErrorActionPreference = 'Stop'
$path = Join-Path $env:APPDATA 'Edgewalker\settings.json'
$s = Get-Content -Raw -LiteralPath $path | ConvertFrom-Json
$show = { param($o) $o | Select-Object remote_edge, pointer_scale, mac_width, mac_height, pointer_mode, @{n='hid_host_set'; e={ [bool]$_.hid_host }} | Format-List | Out-String }
Write-Host "before:" (& $show $s)
foreach ($kv in @{ mac_width = $MacWidth; mac_height = $MacHeight; pointer_mode = $PointerMode; pointer_scale = $PointerScale }.GetEnumerator()) {
    if ($s.PSObject.Properties.Name -contains $kv.Key) { $s.($kv.Key) = $kv.Value }
    else { $s | Add-Member -NotePropertyName $kv.Key -NotePropertyValue $kv.Value }
}
$json = $s | ConvertTo-Json -Depth 5
[System.IO.File]::WriteAllText($path, $json, (New-Object System.Text.UTF8Encoding $false))
Write-Host "after:" (& $show (Get-Content -Raw -LiteralPath $path | ConvertFrom-Json))
