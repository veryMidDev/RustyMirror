# Phase 2 encode benchmark workloads, drawn on the virtual display
# (2400x1080 at X,Y; default VDD position 1920,0).
#   static-editor : full screen of coloured code-like text, no updates
#   terminal      : coloured terminal output, ~16 lines/s
#   scroll        : fast scroll, one coloured line per 16 ms (~60 lines/s)
#   fullscreen    : whole screen changes colour every 16 ms
# ASCII only: Windows PowerShell 5.1 reads BOM-less scripts as ANSI.
param(
    [ValidateSet('static-editor', 'terminal', 'scroll', 'fullscreen')]
    [string]$Mode = 'scroll',
    [int]$Seconds = 30,
    [int]$X = 1920,
    [int]$Y = 0,
    [int]$W = 2400,
    [int]$H = 1080
)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing

$form = New-Object System.Windows.Forms.Form
$form.FormBorderStyle = 'None'
$form.StartPosition = 'Manual'
$form.Bounds = New-Object System.Drawing.Rectangle($X, $Y, $W, $H)
$form.BackColor = [System.Drawing.Color]::Black
$form.ShowInTaskbar = $false
$form.TopMost = $true

$palette = @('#FF6B6B', '#FFD166', '#06D6A0', '#4CC9F0', '#C77DFF', '#F8F9FA', '#94A3B8')

if ($Mode -eq 'fullscreen') {
    $form.Add_Paint({
        param($s, $e)
        $e.Graphics.Clear($script:paintColor)
    })
    $script:paintColor = [System.Drawing.Color]::FromArgb(20, 30, 60)
    $script:tick = 0
    $timer = New-Object System.Windows.Forms.Timer
    $timer.Interval = 16
    $timer.Add_Tick({
        $script:tick++
        $r = (($script:tick * 53) % 256)
        $g = (($script:tick * 97) % 256)
        $b = (($script:tick * 151) % 256)
        $script:paintColor = [System.Drawing.Color]::FromArgb($r, $g, $b)
        $form.Invalidate()
        $form.Update()
    })
    $form.Add_Shown({ $timer.Start() })
} else {
    $rtb = New-Object System.Windows.Forms.RichTextBox
    $rtb.Dock = 'Fill'
    $rtb.BackColor = [System.Drawing.Color]::FromArgb(12, 12, 16)
    $rtb.ForeColor = [System.Drawing.Color]::White
    $rtb.Font = New-Object System.Drawing.Font('Consolas', 18)
    $rtb.ReadOnly = $true
    $rtb.BorderStyle = 'None'
    $rtb.WordWrap = $false
    $rtb.ScrollBars = 'Vertical'
    $form.Controls.Add($rtb)

    $tokens = @('fn', 'capture_frame', '&mut self', '->', 'Result<Vec<Rect>>', 'let', 'mut', 'ctx', '=', 'acquire()', '?;', 'loop', '{', 'encode_lossless', '(rect)', '0x887A0005', '}', '// scroll line', '0123456789', 'abcdefghij')
    function Add-CodeLine([int]$n) {
        $rtb.SelectionStart = $rtb.TextLength
        $rtb.SelectionColor = [System.Drawing.ColorTranslator]::FromHtml($palette[($n) % $palette.Count])
        $line = ('{0,5} | ' -f ($n + 1)) + ($tokens[($n) % $tokens.Count]) + ' ' + ($tokens[($n + 3) % $tokens.Count]) + ' ' + ($tokens[($n + 7) % $tokens.Count]) + ' ' + ('x' * (8 + ($n % 24)))
        $rtb.AppendText($line + "`n")
    }

    if ($Mode -eq 'static-editor') {
        $timer = $null
        for ($i = 0; $i -lt 40; $i++) { Add-CodeLine $i }
    } else {
        $script:line = 0
        $interval = if ($Mode -eq 'scroll') { 16 } else { 60 }
        $timer = New-Object System.Windows.Forms.Timer
        $timer.Interval = $interval
        $timer.Add_Tick({
            Add-CodeLine $script:line
            $script:line++
            $rtb.SelectionStart = $rtb.TextLength
            $rtb.ScrollToCaret()
        })
        $form.Add_Shown({ $timer.Start() })
    }
}

$killer = New-Object System.Windows.Forms.Timer
$killer.Interval = $Seconds * 1000
$killer.Add_Tick({ if ($timer) { $timer.Stop() }; $form.Close() })
$form.Add_Shown({ $killer.Start() })
[System.Windows.Forms.Application]::Run($form)
