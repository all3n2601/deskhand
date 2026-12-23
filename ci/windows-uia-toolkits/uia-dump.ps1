# What the toolkit itself says through UI Automation (the managed client), to read next to deskhand's view. Informational.
# Usage: uia-dump.ps1 <process-name> [tag]
# A long list shows its first 3 and last 2 children and up to 10 that are on screen.
param([string]$Process = "deskhand-fixture", [string]$Tag = "")
$ErrorActionPreference = "Continue"
try {
    Add-Type -AssemblyName UIAutomationClient
    Add-Type -AssemblyName UIAutomationTypes
} catch { Write-Host "uia dump skipped: $_"; exit 0 }
$AE = [System.Windows.Automation.AutomationElement]
$walker = [System.Windows.Automation.TreeWalker]::RawViewWalker
$pids = @((Get-Process -Name $Process -ErrorAction SilentlyContinue).Id)
if ($pids.Count -eq 0) { Write-Host "uia dump: no process $Process"; exit 0 }

function Line($e, [int]$depth) {
    try {
        $c = $e.Current
        $r = $c.BoundingRectangle
        $box = if ($r.IsEmpty) { "empty" } else { "@{0},{1} {2}x{3}" -f [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height }
        $pats = ($e.GetSupportedPatterns() | ForEach-Object { $_.ProgrammaticName -replace "Identifiers.Pattern", "" }) -join ","
        $extra = ""
        if ($c.IsPassword) { $extra = " PASSWORD" }
        if ($c.ControlType.ProgrammaticName -eq "ControlType.Edit" -and -not $c.IsPassword) {
            try {
                $v = [string]$e.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value
                $extra += " value=" + $v.Substring(0, [Math]::Min(12, $v.Length))
            } catch {}
        }
        "{0}{1} name='{2}' id='{3}' class={4} offscreen={5} {6} [{7}]{8}" -f ("  " * $depth), ($c.ControlType.ProgrammaticName -replace "ControlType.", ""), $c.Name, $c.AutomationId, $c.ClassName, $c.IsOffscreen, $box, $pats, $extra
    } catch { "{0}<{1}>" -f ("  " * $depth), $_.Exception.Message }
}

function Visit($e, [int]$depth) {
    if ($depth -gt 14) { return }
    Write-Host ("uia: " + (Line $e $depth))
    $kids = New-Object System.Collections.ArrayList
    $k = $walker.GetFirstChild($e)
    $guard = 0
    while ($null -ne $k -and $guard -lt 5000) { [void]$kids.Add($k); $k = $walker.GetNextSibling($k); $guard++ }
    $n = $kids.Count
    if ($n -eq 0) { return }
    if ($n -le 14) { $idx = 0..($n - 1) }
    else {
        $set = New-Object System.Collections.Generic.SortedSet[int]
        foreach ($i in 0, 1, 2, ($n - 2), ($n - 1)) { [void]$set.Add($i) }
        $shown = 0
        for ($i = 0; $i -lt $n -and $shown -lt 10; $i++) { try { if (-not $kids[$i].Current.IsOffscreen) { [void]$set.Add($i); $shown++ } } catch {} }
        $idx = @($set)
    }
    $last = -1
    foreach ($i in $idx) {
        if ($i -ne $last + 1) { Write-Host ("uia: {0}... (children {1} to {2} of {3} left out)" -f ("  " * ($depth + 1)), ($last + 1), ($i - 1), $n) }
        Visit $kids[$i] ($depth + 1)
        $last = $i
    }
}

Write-Host "=== raw UI Automation $Tag"
$cond = [System.Windows.Automation.Condition]::TrueCondition
foreach ($w in $AE::RootElement.FindAll([System.Windows.Automation.TreeScope]::Children, $cond)) {
    try { if ($pids -contains $w.Current.ProcessId) { Visit $w 0 } } catch {}
}
