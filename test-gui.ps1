# Drive the actual Windows Forms controls against a private loopback listener.
param([string]$ServerExe = "$PSScriptRoot/zlinker-private.exe",
      [ValidateRange(1,65535)][int]$Port = 17851,
      [ValidateSet("136","137","138")][string]$Version = "136", [switch]$PublicRooms,
      [string]$ScreenshotDir)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
$checkout = (Resolve-Path -LiteralPath $PSScriptRoot).Path
$consolePath = Join-Path $checkout 'ZLinkerConsole.exe'
if (!(Test-Path -LiteralPath $consolePath)) {
    $source = Join-Path $checkout 'ZLinkerConsole.cs'
    & "$env:WINDIR/Microsoft.NET/Framework64/v4.0.30319/csc.exe" /nologo /target:winexe "/out:$consolePath" $source
    if ($LASTEXITCODE) { throw 'ZLinkerConsole build failed' }
}
[void][Reflection.Assembly]::LoadFrom((Resolve-Path -LiteralPath $consolePath).Path)
$capture = [Action[string]]{ param($value) $script:copied = $value }
$form = New-Object ZLinkerConsole ((Resolve-Path $ServerExe).Path),$capture
function Widget($name) { $form.Controls.Find($name,$true)[0] }
function Save-Screenshot($window, [string]$name) {
    if (!$ScreenshotDir) { return }
    $directory = New-Item -Force -ItemType Directory $ScreenshotDir
    $image = New-Object Drawing.Bitmap $window.Width,$window.Height
    try {
        $window.DrawToBitmap($image, (New-Object Drawing.Rectangle 0,0,$image.Width,$image.Height))
        $image.Save((Join-Path $directory.FullName "$name.png"), [Drawing.Imaging.ImageFormat]::Png)
    } finally { $image.Dispose() }
}
function Wait-Until([scriptblock]$condition, [string]$description) {
    $deadline = (Get-Date).AddSeconds(8)
    while ((Get-Date) -lt $deadline) {
        [Windows.Forms.Application]::DoEvents()
        if (& $condition) { return }
        Start-Sleep -Milliseconds 20
    }
    throw "$description. Server events: $((Widget 'Connections').Items -join ' | ')"
}
$client = $null
try {
    $form.ShowInTaskbar = $false
    $form.Opacity = 0
    $form.Show()
    (Widget 'Port').Value = $Port
    (Widget 'Version').SelectedItem = $Version
    (Widget 'StockSram').Value = 8192
    (Widget 'Pad1').Checked = $false
    (Widget 'Monitor').Checked = $true
    (Widget 'PublicRooms').Checked = $PublicRooms.IsPresent
    (Widget 'Start').PerformClick()
    Wait-Until { (Widget 'Connections').Items.Contains('applied pads 30') } 'Pad selection did not reach server'
    $wrong = New-Object Net.Sockets.TcpClient('127.0.0.1',$Port)
    try {
        $wrong.ReceiveTimeout = 3000
        $socket = $wrong.GetStream()
        [byte[]]$oldVersion = 73,68,222,49,52,50,32,1,78
        $socket.Write($oldVersion,0,$oldVersion.Length)
        $reply=$socket.ReadByte()
        if ($PublicRooms) {
            if ($reply -ne 33) {throw 'Missing public rejection reason'}
            while ($reply -gt 0) { $reply=$socket.ReadByte() }
            $reply=$socket.ReadByte()
        }
        if ($reply -ne -1) { throw 'Version filter admitted a 1.42 client' }
    } finally { $wrong.Dispose() }
    $client = New-Object Net.Sockets.TcpClient('127.0.0.1',$Port)
    $client.ReceiveTimeout = 3000
    $stream = $client.GetStream()
    $release = if ($Version -eq '138') { '138n' } else { "$Version " }
    $capability = if ($Version -eq '138') { 70 } else { 78 }
    [byte[]]$id = @(73,68,222) + [Text.Encoding]::ASCII.GetBytes($release) + @(1,$capability)
    $stream.Write($id,0,$id.Length)
    # Check the same version/sound handshake and local/remote map the emulator sees.
    foreach ($byte in ($id[0..7] + 66)) {
        if ($stream.ReadByte() -ne $byte) { throw 'GUI-hosted handshake failed' }
    }
    if ($PublicRooms -and $Version -eq '138') {
        foreach ($byte in [Text.Encoding]::ASCII.GetBytes("HELLO`0")) {
            if ($stream.ReadByte() -ne $byte) { throw 'Missing public lobby greeting' }
        }
        $nick = [Text.Encoding]::ASCII.GetBytes("TESTER`0")
        $stream.Write($nick,0,$nick.Length)
    }
    if ($stream.ReadByte() -ne 2) { throw 'Missing welcome message' }
    do { $byte=$stream.ReadByte(); if ($byte -lt 0) { throw 'Unexpected EOF' } } while ($byte -ne 0)
    foreach ($byte in 51,2,0,42) {
        if ($stream.ReadByte() -ne $byte) { throw 'Disabled controller was assigned or wrong SRAM role' }
    }
    if ($PublicRooms) {
        (Widget 'Lobby').PerformClick()
        $panel = $form.OwnedForms | Where-Object { $_.Text -eq 'Public lobby console' }
        function LobbyControl($name) { $panel.Controls.Find($name,$true)[0] }
        function Operator($text) {
            (LobbyControl 'LobbyInput').Text = $text
            (LobbyControl 'LobbySend').PerformClick()
        }
        function Player($text) {
            $bytes = [Text.Encoding]::ASCII.GetBytes(([char]2) + 'TESTER>' + $text + ([char]0))
            $stream.Write($bytes,0,$bytes.Length)
        }
        Player 'HELLO OPERATOR'
        Player '/CREATE TEST ROOM'
        Wait-Until { (LobbyControl 'LobbyChat').Items.Contains('TESTER>HELLO OPERATOR') } 'Incoming lobby chat missing'
        Wait-Until { (LobbyControl 'Games').Items.Count -eq 1 -and (LobbyControl 'Users').Items[0] -like '*TESTER*GAME #0*' } 'Missing game or roster'
        Operator '/INFO TESTER'
        Wait-Until { @((LobbyControl 'LobbyChat').Items | Where-Object { $_ -like '*ID 0*127.0.0.1*' }).Count -gt 0 } 'Operator lacks admin access'
        Operator '/J 0'
        Operator '/STATE OFF'
        Operator '/GAMEINFO 1 A'
        Wait-Until { @((LobbyControl 'LobbyChat').Items | Where-Object { $_ -like '*STATES OFF*' }).Count -gt 0 } 'Operator room controls failed'
        Save-Screenshot $panel 'zlinker-public-room-controls'
        Operator '/STOPGAME 0'
        Wait-Until { (LobbyControl 'Games').Items.Count -eq 0 -and (LobbyControl 'Users').Items[0] -like '*LOBBY' } 'Room did not close'
        Operator 'WELCOME BACK'
        $script:consolePackets = ''
        $readbuf = New-Object byte[] 8192
        Wait-Until {
            if ($stream.DataAvailable) {
                $n = $stream.Read($readbuf,0,$readbuf.Length)
                $script:consolePackets += [Text.Encoding]::ASCII.GetString($readbuf,0,$n)
            }
            $script:consolePackets -like '*SERVER CONSOLE>WELCOME BACK*'
        } 'Console lobby chat did not reach the player'
        $panel.Close()
    }
    Wait-Until { (Widget 'Traffic').Items.Count -gt 0 } 'Packet monitor stayed empty'
    (Widget 'Copy').PerformClick()
    if ($script:copied -cne ((Widget 'Traffic').Items -join [Environment]::NewLine)) { throw 'Copy traffic contents differ from the displayed log' }
    (Widget 'Pad2').Checked = $false
    (Widget 'Version').SelectedItem = '142'
    Wait-Until { (Widget 'Pad2').Checked -and (Widget 'Version').Text -eq $Version } 'Occupied pad or version changed'
    $mode = if ($PublicRooms) { 'public' } else { 'private' }
    Save-Screenshot $form "zlinker-$mode-packet-monitor"
    (Widget 'Monitor').Checked = $false
    Wait-Until { (Widget 'Connections').Items.Contains('applied monitor off') } 'Monitor did not stop'
    (Widget 'Start').PerformClick()
    Wait-Until { (Widget 'Start').Text -eq 'Start' } 'Stop did not release listener'
    (Widget 'Start').PerformClick()
    Wait-Until { @((Widget 'Connections').Items | Where-Object { $_ -match 'listening on' }).Count -eq 2 } 'Restart failed'
    Save-Screenshot $form "zlinker-$mode-restarted"
    'Passed: operator start/stop/restart, version filter, available controllers, occupied-slot protection, traffic monitoring and copy button text.'
} finally {
    if ($client) { $client.Close() }
    $form.Close()
    $form.Dispose()
}
