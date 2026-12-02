Add-Type -AssemblyName System.Windows.Forms
$f = New-Object System.Windows.Forms.Form
$f.BackColor = 'White'
$f.Text = 'WhiteBg'
$f.WindowState = 'Maximized'
$f.Show()
[System.Windows.Forms.Application]::Run($f)
