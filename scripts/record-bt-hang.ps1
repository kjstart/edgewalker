# Record what Windows and the Bluetooth adapter say to each other, until the
# adapter hangs, save the last part as text, and record on.
#   .\record-bt-hang.ps1                  record (asks for administrator rights)
#   .\record-bt-hang.ps1 -FromEtl x.etl   only convert an existing recording
# While it records: S = save now (for a hang Windows does not report), Q = quit
# without saving. Quit with Q: closing the window leaves the recording running
# until the next start of this script or of the PC.
#
# The raw recording holds everything sent over Bluetooth, typed keys included.
# It is a ring of limited size and is deleted after the conversion. The text
# has commands and events only: of data packets just the number, of commands
# and events with keys in them just the length. It does hold device addresses
# and names.
param(
    [string]$OutDir = (Join-Path $PSScriptRoot '..\target\bt-trace'),
    [ValidateRange(16, 1024)][int]$SizeMB = 128,
    [string]$FromEtl,
    [switch]$KeepRaw
)
$ErrorActionPreference = 'Stop'
$Session = 'EdgewalkerBtHang'
$Provider = '{8A1F9517-3A8C-4A9E-A018-4F17A200F277}'   # Microsoft-Windows-BTH-BTHPORT
# Channel bits of the provider. Which one carries the HCI packets differs between
# the registered and the listed manifest, so all three are recorded.
$HciKeyword = '0xE000000000000000'
$HciEventId = 402

$CommandNames = @{
    0x0401 = 'Inquiry'; 0x0402 = 'Inquiry_Cancel'; 0x0405 = 'Create_Connection'; 0x0406 = 'Disconnect'; 0x0408 = 'Create_Connection_Cancel'
    0x0409 = 'Accept_Connection'; 0x040A = 'Reject_Connection'; 0x040B = 'Link_Key_Reply'; 0x040C = 'Link_Key_Negative_Reply'
    0x0411 = 'Authentication_Requested'; 0x0413 = 'Set_Connection_Encryption'; 0x0419 = 'Remote_Name_Request'; 0x041B = 'Read_Remote_Features'
    0x041C = 'Read_Remote_Extended_Features'; 0x041D = 'Read_Remote_Version'; 0x0428 = 'Setup_Synchronous_Connection'
    0x0803 = 'Sniff_Mode'; 0x0804 = 'Exit_Sniff_Mode'; 0x080B = 'Switch_Role'; 0x080D = 'Write_Link_Policy'; 0x0C03 = 'Reset'; 0x0C1A = 'Write_Scan_Enable'
    0x2005 = 'LE_Set_Random_Address'; 0x2006 = 'LE_Set_Adv_Params'; 0x2008 = 'LE_Set_Adv_Data'; 0x2009 = 'LE_Set_Scan_Response'; 0x200A = 'LE_Set_Adv_Enable'
    0x200B = 'LE_Set_Scan_Params'; 0x200C = 'LE_Set_Scan_Enable'; 0x200D = 'LE_Create_Connection'; 0x200E = 'LE_Create_Connection_Cancel'
    0x2011 = 'LE_Add_To_Accept_List'; 0x2012 = 'LE_Remove_From_Accept_List'; 0x2013 = 'LE_Connection_Update'; 0x2016 = 'LE_Read_Remote_Features'
    0x2019 = 'LE_Enable_Encryption'; 0x201A = 'LE_Long_Term_Key_Reply'; 0x201B = 'LE_Long_Term_Key_Negative_Reply'; 0x2020 = 'LE_Param_Request_Reply'
    0x2022 = 'LE_Set_Data_Length'; 0x2032 = 'LE_Set_PHY'; 0x2036 = 'LE_Set_Ext_Adv_Params'; 0x2037 = 'LE_Set_Ext_Adv_Data'; 0x2038 = 'LE_Set_Ext_Scan_Response'
    0x2039 = 'LE_Set_Ext_Adv_Enable'; 0x203C = 'LE_Remove_Adv_Set'; 0x2041 = 'LE_Set_Ext_Scan_Params'; 0x2042 = 'LE_Set_Ext_Scan_Enable'; 0x2043 = 'LE_Ext_Create_Connection'
}
$EventNames = @{
    0x01 = 'Inquiry_Complete'; 0x03 = 'Connection_Complete'; 0x04 = 'Connection_Request'; 0x05 = 'Disconnection_Complete'; 0x06 = 'Authentication_Complete'
    0x07 = 'Remote_Name'; 0x08 = 'Encryption_Change'; 0x0B = 'Remote_Features'; 0x0E = 'Command_Complete'; 0x0F = 'Command_Status'; 0x10 = 'Hardware_Error'
    0x12 = 'Role_Change'; 0x14 = 'Mode_Change'; 0x17 = 'Link_Key_Request'; 0x18 = 'Link_Key_Notification'; 0x1A = 'Data_Buffer_Overflow'
    0x2C = 'Synchronous_Connection_Complete'; 0x30 = 'Encryption_Key_Refresh'; 0x38 = 'Link_Supervision_Timeout_Changed'; 0x3E = 'LE_Meta'; 0xFF = 'Vendor'
}
# Commands and events that carry keys, codes or pairing secrets.
$SecretCommands = 0x040B, 0x040D, 0x042E, 0x0430, 0x0445, 0x0C11, 0x0C57, 0x0C7D, 0x2017, 0x2018, 0x2019, 0x201A, 0x2025, 0x2026, 0x2027, 0x205E
$SecretEvents = 0x15, 0x18, 0x3B
$SecretLeEvents = 0x08, 0x09

function Get-Hex([byte[]]$b, [int]$from) {
    if ($b.Length -le $from) { return '' }
    [BitConverter]::ToString($b, $from).Replace('-', ' ')
}

# Types as recorded (measured): 1 command, 2 event, 3 data received, 4 data sent.
# One HCI packet -> Kind (Command, Event, Bulk, Unknown) and its text. Anything
# whose own length field does not fit is not printed: it may be something else.
function Read-HciPacket([int]$type, [byte[]]$b) {
    if ($type -eq 1 -and $b.Length -ge 3 -and $b[2] -eq $b.Length - 3) {
        $op = [int]$b[0] -bor ([int]$b[1] -shl 8)
        $name = $CommandNames[$op]
        $body = if ($SecretCommands -contains $op) { "($($b[2]) bytes hidden)" } else { Get-Hex $b 3 }
        return [pscustomobject]@{ Kind = 'Command'; Op = $op; Code = 0; Handle = $(if ($op -eq 0x0406 -and $b.Length -ge 5) { ([int]$b[3] -bor ([int]$b[4] -shl 8)) -band 0xFFF } else { -1 }); Text = ('CMD 0x{0:X4} {1} {2}' -f $op, $name, $body) }
    }
    if ($type -eq 2 -and $b.Length -ge 2 -and $b[1] -eq $b.Length - 2) {
        $code = [int]$b[0]
        $sub = if ($code -eq 0x3E -and $b.Length -ge 3) { [int]$b[2] } else { -1 }
        # Very frequent and only useful as a number.
        if ($code -eq 0x13) { return [pscustomobject]@{ Kind = 'Bulk'; Text = 'packets-completed events' } }
        if ($sub -eq 0x02 -or $sub -eq 0x0D) { return [pscustomobject]@{ Kind = 'Bulk'; Text = 'advertising reports' } }
        $op = -1
        if ($code -eq 0x0E -and $b.Length -ge 5) { $op = [int]$b[3] -bor ([int]$b[4] -shl 8) }
        if ($code -eq 0x0F -and $b.Length -ge 6) { $op = [int]$b[4] -bor ([int]$b[5] -shl 8) }
        $h = if ($code -eq 0x05 -and $b.Length -ge 5) { ([int]$b[3] -bor ([int]$b[4] -shl 8)) -band 0xFFF } else { -1 }
        $secret = $SecretEvents -contains $code -or $SecretLeEvents -contains $sub -or ($code -eq 0x0E -and $SecretCommands -contains $op)
        $body = if ($secret) { "($($b[1]) bytes hidden)" } else { Get-Hex $b 2 }
        $to = if ($op -ge 0) { ' for 0x{0:X4} {1}' -f $op, $CommandNames[$op] } else { '' }
        return [pscustomobject]@{ Kind = 'Event'; Op = $op; Code = $code; Handle = $h; Text = ('EVT 0x{0:X2} {1}{2} {3}' -f $code, $EventNames[$code], $to, $body) }
    }
    if ($type -in 3, 4 -and $b.Length -ge 4) {
        return [pscustomobject]@{ Kind = 'Bulk'; Text = ('data packets {0} on handle 0x{1:X3}' -f $(if ($type -eq 4) { 'sent' } else { 'received' }), (([int]$b[0] -bor ([int]$b[1] -shl 8)) -band 0xFFF)) }
    }
    [pscustomobject]@{ Kind = 'Unknown'; Text = "packets of type $type not understood" }
}

# Packets ({Time, Type, Data} objects from the pipeline) -> lines, written to $path. Returns the counts.
function Convert-Packets([string]$path, [scriptblock]$packets) {
    $w = [IO.StreamWriter]::new($path, $false, [Text.UTF8Encoding]::new($false))
    $n = @{ Command = 0; Event = 0; Bulk = 0; Unknown = 0 }
    $bulk = [ordered]@{}
    $state = @{ Second = $null }
    $waiting = [Collections.Generic.List[object]]::new()   # commands with no answer yet
    $leaving = @{}                                        # handle -> time of its Disconnect
    $flush = {
        foreach ($k in $bulk.Keys) { $w.WriteLine("$($state.Second)       $($bulk[$k]) $k") }
        $bulk.Clear()
    }
    try {
        & $packets | ForEach-Object {
            $p = Read-HciPacket $_.Type $_.Data
            $n[$p.Kind]++
            $second = $_.Time.ToString('MM-dd HH:mm:ss')
            if ($second -ne $state.Second) { & $flush; $state.Second = $second }
            if ($p.Kind -in 'Bulk', 'Unknown') { $bulk[$p.Text] = 1 + $bulk[$p.Text]; return }
            $time = $_.Time.ToString('MM-dd HH:mm:ss.ffffff')
            $w.WriteLine("$time $($p.Text)")
            if ($p.Kind -eq 'Command') {
                $waiting.Add([pscustomobject]@{ Op = $p.Op; Line = "$time $($p.Text)" })
                if ($p.Handle -ge 0) { $leaving[$p.Handle] = "$time $($p.Text)" }
            } else {
                if ($p.Op -gt 0) {
                    $i = $waiting.FindIndex([Predicate[object]] { param($x) $x.Op -eq $p.Op })
                    if ($i -ge 0) { $waiting.RemoveAt($i) }
                }
                if ($p.Code -eq 0x05) { $leaving.Remove($p.Handle) }
            }
        }
        & $flush
        $w.WriteLine(''); $w.WriteLine('== commands the adapter never answered')
        foreach ($x in $waiting) { $w.WriteLine($x.Line) }
        $w.WriteLine('== disconnects that never completed')
        foreach ($x in $leaving.Values) { $w.WriteLine($x) }
        $w.WriteLine("== $($n.Command) commands, $($n.Event) events, $($n.Bulk) counted only, $($n.Unknown) not understood")
    } finally { $w.Dispose() }
    $n
}

function Convert-Etl([string]$etl, [string]$path) {
    $other = @{}   # events that are not HCI packets: numbers only
    $n = Convert-Packets $path {
        $q = [Diagnostics.Eventing.Reader.EventLogQuery]::new($etl, [Diagnostics.Eventing.Reader.PathType]::FilePath)
        $r = [Diagnostics.Eventing.Reader.EventLogReader]::new($q)
        try {
            while ($e = $r.ReadEvent()) {
                try {
                    # Fields: CommandPacketsAllowed, AclWriteCredits, BIP_Type, BIP_DataLen, BIP_Data
                    if ($e.Id -eq $HciEventId -and $e.Properties.Count -ge 5) {
                        [pscustomobject]@{ Time = $e.TimeCreated; Type = [int]$e.Properties[2].Value; Data = [byte[]]$e.Properties[4].Value }
                    } else { $other[$e.Id] = 1 + $other[$e.Id] }
                } finally { $e.Dispose() }
            }
        } finally { $r.Dispose() }
    }
    $list = ($other.Keys | Sort-Object | ForEach-Object { "$_ x$($other[$_])" }) -join ', '
    Add-Content -LiteralPath $path -Value "== other trace events (id x count): $list" -Encoding utf8
    $n
}

function Stop-Recording { & logman stop $Session -ets *> $null }

if ($FromEtl) {
    $etl = (Resolve-Path -LiteralPath $FromEtl).ProviderPath
    $txt = [IO.Path]::ChangeExtension($etl, '.txt')
    $n = Convert-Etl $etl $txt
    "$txt ($($n.Command) commands, $($n.Event) events, $($n.Unknown) not understood)"
    return
}

$OutDir = [IO.Path]::GetFullPath($OutDir)
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
    $a = @('-NoExit', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`"", '-OutDir', "`"$OutDir`"", '-SizeMB', $SizeMB)
    if ($KeepRaw) { $a += '-KeepRaw' }
    Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList $a -Verb RunAs
    'Recording runs in the new administrator window.'
    return
}

New-Item -ItemType Directory -Force $OutDir | Out-Null
# Only this user, administrators and the system may read the raw recording.
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
& icacls $OutDir /inheritance:r /grant:r "*${me}:(OI)(CI)F" '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' | Out-Null
if ($LASTEXITCODE -ne 0) { throw "could not restrict access to $OutDir" }

# Left over from a window that was closed.
Stop-Recording
$etl = Join-Path $OutDir 'raw.etl'
Remove-Item -LiteralPath $etl -Force -ErrorAction SilentlyContinue

try {
    while ($true) {
        $o = & logman create trace $Session -ets -o $etl -f bincirc -max $SizeMB -bs 64 -nb 16 64 -ft 1 -p $Provider $HciKeyword 0x4
        if ($LASTEXITCODE -ne 0) { throw "logman: $($o -join ' ')" }
        $began = Get-Date
        Write-Host "Recording since $($began.ToString('HH:mm:ss')), the last $SizeMB MB are kept. S = save now, Q = quit without saving."
        $why = $null
        while (-not $why) {
            Start-Sleep -Seconds 1
            while ([Console]::KeyAvailable) {
                switch ([Console]::ReadKey($true).Key) { 'S' { $why = 'saved by hand' } 'Q' { Write-Host 'Quit, nothing saved.'; return } }
            }
            if (-not $why) {
                $e = Get-WinEvent -FilterHashtable @{ LogName = 'System'; ProviderName = 'BTHUSB'; Id = 3; StartTime = $began } -MaxEvents 1 -ErrorAction SilentlyContinue
                if ($e) {
                    $why = "adapter did not answer at $($e.TimeCreated.ToString('HH:mm:ss'))"
                    Write-Host "$why; recording 15 s more. Do not unplug the adapter yet."
                    Start-Sleep -Seconds 15
                }
            }
        }
        Stop-Recording
        $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
        $txt = Join-Path $OutDir "bt-$stamp.txt"
        Write-Host 'Converting; this can take a few minutes. The adapter can be unplugged now.'
        $n = Convert-Etl $etl $txt
        Add-Content -LiteralPath $txt -Value "== $why" -Encoding utf8
        Write-Host "Saved: $txt ($($n.Command) commands, $($n.Event) events, $($n.Unknown) not understood)"
        if ($n.Command -eq 0 -or $n.Event -eq 0) { Write-Host 'No usable commands and events were found. Run a short test with -KeepRaw to look into it.' }
        if ($KeepRaw) {
            $raw = Join-Path $OutDir "raw-$stamp.etl"
            Move-Item -LiteralPath $etl -Destination $raw
            Write-Host "Raw recording kept, it can contain typed keys: $raw"
        } else { Remove-Item -LiteralPath $etl -Force }
    }
} finally {
    Stop-Recording
    if (Test-Path -LiteralPath $etl) { Remove-Item -LiteralPath $etl -Force; Write-Host 'Raw recording deleted.' }
}
