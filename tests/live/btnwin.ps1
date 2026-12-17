# A test window with real (accessible) buttons. Each click is logged as "pressed <label>"; the
# window then shows "<label> is open" (title "<label> - Opened"), like an app moving on.
# usage: powershell -File btnwin.ps1 TITLE LOG "Label 1|Label 2|..."
param([string]$Title, [string]$Log, [string]$Labels)
Add-Type -AssemblyName System.Windows.Forms
$f = New-Object System.Windows.Forms.Form
$f.Text = $Title; $f.Width = 520; $f.Height = 320; $f.StartPosition = 'Manual'; $f.Left = 260; $f.Top = 200; $f.TopMost = $true
$flow = New-Object System.Windows.Forms.FlowLayoutPanel
$flow.Dock = 'Fill'; $flow.Padding = 16
foreach ($l in $Labels.Split('|')) {
  $b = New-Object System.Windows.Forms.Button
  $b.Text = $l; $b.Width = 140; $b.Height = 60
  $b.Add_Click({
    param($s, $e)
    Add-Content -Path $Log -Value ("pressed " + $s.Text) -Encoding UTF8
    $name = $s.Text
    $flow.Controls.Clear()
    $lab = New-Object System.Windows.Forms.Label
    $lab.Text = "$name is open"; $lab.AutoSize = $true; $lab.Font = New-Object System.Drawing.Font('Segoe UI', 14)
    $flow.Controls.Add($lab)
    $f.Text = "$name - Opened"
  }.GetNewClosure())
  $flow.Controls.Add($b)
}
$f.Controls.Add($flow)
$t = New-Object System.Windows.Forms.Timer; $t.Interval = 120000; $t.Add_Tick({ $f.Close() }); $t.Start()
$f.Add_Shown({ $f.Activate(); Add-Content -Path $Log -Value ("ready " + $PID) -Encoding UTF8 })
[System.Windows.Forms.Application]::Run($f)
