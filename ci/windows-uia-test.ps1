# Drives a real WinForms window through the real deskhand CLI over UI Automation.
# Requires the .NET Framework C# compiler (present on Windows and on GitHub windows-latest).
$ErrorActionPreference = "Continue"
# A refused action writes to stderr. That is a result, not a failed script.
if (Test-Path variable:PSNativeCommandUseErrorActionPreference) { $PSNativeCommandUseErrorActionPreference = $false }
$dh = if ($env:DH) { $env:DH } else { Join-Path (Get-Location) "target\debug\deskhand.exe" }
$app = "deskhand-fixture"
$fail = 0

$csc = Join-Path $env:WINDIR "Microsoft.NET\Framework64\v4.0.30319\csc.exe"
if (-not (Test-Path $csc)) { Write-Host "FAIL: csc.exe not found at $csc"; exit 1 }
$fixture = Join-Path $env:TEMP "deskhand-fixture.exe"
& $csc /nologo /target:winexe /out:$fixture /r:System.Windows.Forms.dll /r:System.Drawing.dll "ci\windows\fixture.cs"
if ($LASTEXITCODE -ne 0) { Write-Host "FAIL: fixture did not compile"; exit 1 }

$proc = Start-Process -FilePath $fixture -PassThru
try {
    $up = $false
    for ($i = 0; $i -lt 20; $i++) {
        $doc = & $dh doctor 2>&1 | Out-String
        if ($doc -match [regex]::Escape($app)) { $up = $true; break }
        Start-Sleep -Seconds 1
    }
    Write-Host "=== doctor"
    $doc = & $dh doctor 2>&1 | Out-String
    Write-Host $doc
    if (-not $up) { Write-Host "FAIL: the fixture never appeared"; exit 1 }

    function Check([string]$name, $ok) {
        $yes = $false
        if ($ok -is [bool]) { $yes = $ok }
        elseif ($ok -is [array]) { $yes = $ok.Count -gt 0 }
        elseif ($null -ne $ok) { $yes = [bool]$ok }
        if ($yes) { Write-Host "ok   $name" } else { Write-Host "FAIL $name"; $script:fail = 1 }
    }

    Write-Host "=== uia control types"
    try {
        Add-Type -AssemblyName UIAutomationClient
        Add-Type -AssemblyName UIAutomationTypes
        $root = [System.Windows.Automation.AutomationElement]::RootElement
        $cond = New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::NameProperty, "deskhand-fixture")
        $win = $root.FindFirst([System.Windows.Automation.TreeScope]::Children, $cond)
        if ($null -eq $win) { Write-Host "uia: window not found by name" }
        else {
            $walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
            $node = $walker.GetFirstChild($win)
            while ($null -ne $node) {
                $ct = $node.Current.ControlType.ProgrammaticName
                Write-Host ("uia: {0} name={1} offscreen={2} password={3}" -f $ct, $node.Current.Name, $node.Current.IsOffscreen, $node.Current.IsPassword)
                $node = $walker.GetNextSibling($node)
            }
        }
    } catch {
        Write-Host "uia dump skipped: $_"
    }

    $tree = & $dh tree $app 2>&1 | Out-String
    Write-Host "=== tree"
    Write-Host $tree
    Check "a button named Save is found" ($tree -match [regex]::Escape('AXButton "Save"'))
    Check "the name field is a text field" ($tree -match [regex]::Escape('AXTextField "Name"'))
    Check "the notes view is a text area" ($tree -match [regex]::Escape('AXTextArea "Notes"'))
    Check "the label is static text" ($tree -match [regex]::Escape('AXStaticText "idle"'))
    Check "a never-shown widget is not listed" ($tree -notmatch "Ghost")
    Check "the password is never read" ($tree -notmatch "hunter2")

    # let the fixture finish activating itself first, so "focus stolen" can only mean deskhand did it
    for ($i = 0; $i -lt 15; $i++) {
        $d = & $dh doctor 2>&1 | Out-String
        if ($d -match "active window belongs to $app") { break }
        Start-Sleep -Seconds 1
    }
    $out = & $dh append $app --role AXTextField "Ada" 2>&1 | Out-String
    Write-Host "=== append name: $out"
    Check "append to the name field is verified" ($out -match "verified")
    Check "the append did not steal focus" ($out -notmatch "FOCUS STOLEN")
    $out = & $dh append $app --role AXTextArea "line one" 2>&1 | Out-String
    Write-Host "=== append notes: $out"
    Check "append to the notes view is verified" ($out -match "verified")
    $tree = & $dh tree $app 2>&1 | Out-String
    Check "the name field now holds Ada" ($tree -match [regex]::Escape('"Name" = "Ada"'))
    Check "the notes view now holds the text" ($tree -match [regex]::Escape('"Notes" = "line one"'))

    $save = [regex]::Match($tree, '(?m)^\s*\[([0-9.]+)\] AXButton "Save"')
    if ($save.Success) {
        $id = $save.Groups[1].Value
        $out = & $dh press $app $id 2>&1 | Out-String
        Write-Host "=== press Save ($id): $out"
        Check "pressing Save is accepted" ($out -match "not read back")
        Start-Sleep -Seconds 1
        $tree = & $dh tree $app 2>&1 | Out-String
        Check "the click changed the label" ($tree -match [regex]::Escape('AXStaticText "clicked"'))
    } else {
        Check "pressing Save is accepted" $false
        Check "the click changed the label" $false
    }

    $doc = & $dh doctor 2>&1 | Out-String
    Write-Host "=== focus"
    Write-Host ($doc -split "`n" | Where-Object { $_ -match "focus" })
    Check "the active window is the fixture's" ($doc -match "active window belongs to $app")
    Check "doctor says what the focus watch can do" ($doc -match "focus watch")

    $nameId = [regex]::Match($tree, '(?m)^\s*\[([0-9.]+)\] AXTextField "Name"').Groups[1].Value
    Write-Host "=== the Name field is [$nameId]"
    $ev = Join-Path $env:TEMP "dh-uia-events.txt"
    $evErr = Join-Path $env:TEMP "dh-uia-events.err"
    Remove-Item $ev, $evErr -ErrorAction SilentlyContinue
    $watch = Start-Process -FilePath $dh -ArgumentList @("watch", $app, "--json", "--for", "6") -RedirectStandardOutput $ev -RedirectStandardError $evErr -PassThru -WindowStyle Hidden
    Start-Sleep -Seconds 2
    & $dh append $app --role AXTextField "Zed" | Out-Null
    if (-not $watch.WaitForExit(12000)) { Stop-Process -Id $watch.Id -Force }
    $events = if (Test-Path $ev) { [string](Get-Content $ev -Raw) } else { "" }
    Write-Host "=== events"
    Write-Host $events
    if (Test-Path $evErr) { Write-Host "=== watch stderr"; Write-Host ([string](Get-Content $evErr -Raw)) }
    Check "a value_changed event arrived" ($events -match '"kind":"value_changed"')
    Check "it carries the field's new text" ($events -match "Zed")
    Check "and the id the tree uses" ($events -match ('"id":"' + [regex]::Escape($nameId) + '"'))

    $pw = [regex]::Match($tree, '(?m)^\s*\[([0-9.]+)\] AXTextField "Password"')
    if ($pw.Success) {
        $denied = & $dh append $app $pw.Groups[1].Value "x" 2>&1 | ForEach-Object { $_.ToString() } | Out-String
        Check "typing into the password field is refused" ($LASTEXITCODE -ne 0 -and $denied -notmatch "hunter2")
    } else {
        Check "typing into the password field is refused" $false
    }
    $missing = & $dh tree NoSuchApp 2>&1 | ForEach-Object { $_.ToString() } | Out-String
    Check "an unknown app is not_found" ($missing -match "not_found")
    $blocked = & $dh tree $app --deny $app 2>&1 | ForEach-Object { $_.ToString() } | Out-String
    Check "policy blocks a denied app" ($blocked -match "policy_blocked")

    $sock = Join-Path $env:TEMP "dh-uia.sock"
    $audit = Join-Path $env:TEMP "dh-uia-audit.jsonl"
    Remove-Item $sock, $audit -ErrorAction SilentlyContinue
    $daemon = Start-Process -FilePath $dh -ArgumentList @("daemon", "--socket", $sock, "--audit", $audit) -PassThru -WindowStyle Hidden
    Start-Sleep -Seconds 1
    $out = & $dh append $app --role AXTextArea " two" --socket $sock 2>&1 | Out-String
    Write-Host "=== via daemon: $out"
    Check "append through the daemon is verified" ($out -match "verified")

    & $dh watch $app --socket $sock --for 1 | Out-Null
    Start-Sleep -Seconds 2
    $t0 = (Get-Process -Id $daemon.Id).Threads.Count
    foreach ($i in 1..6) { & $dh watch $app --socket $sock --for 1 | Out-Null }
    # Connection threads end a moment after the client goes: wait for the count to settle (up to 10 s)
    # instead of sampling once. A leak (one thread per watch) never settles back, so it still fails.
    $t1 = 0
    foreach ($try in 1..10) {
        Start-Sleep -Seconds 1
        $t1 = (Get-Process -Id $daemon.Id).Threads.Count
        if ($t1 -le ($t0 + 1)) { break }
    }
    Write-Host "=== daemon threads: $t0 after one watch, $t1 after six more"
    Check "stopped watches do not leak threads" ($t1 -le ($t0 + 1))
    Stop-Process -Id $daemon.Id -Force -ErrorAction SilentlyContinue
    $log = if (Test-Path $audit) { Get-Content $audit -Raw } else { "" }
    Check "the daemon wrote an audit log" ($log -match "act.request")
    Check "and it never recorded the text" ($log -notmatch "line one")

    # R5.2: the focus watch on two real apps: the fixture and a second copy of it under another process name (so it is
    # "another app"). The test prints SKIPPED, with why, if Windows's foreground lock does not let a steal be staged, and
    # RESULT: lines saying whether the hand-back was allowed; read the log for which case this run was in.
    Write-Host "=== focus watch"
    $thiefExe = Join-Path $env:TEMP "deskhand-thief.exe"
    & $csc /nologo /target:winexe /out:$thiefExe /r:System.Windows.Forms.dll /r:System.Drawing.dll "ci\windows\fixture.cs"
    $thief = Start-Process -FilePath $thiefExe -PassThru
    try {
        for ($i = 0; $i -lt 20; $i++) {
            $d = & $dh doctor 2>&1 | Out-String
            if ($d -match "deskhand-thief") { break }
            Start-Sleep -Seconds 1
        }
        Start-Sleep -Seconds 2
        $env:DH_TARGET = $app
        $env:DH_OTHER = "deskhand-thief"
        $live = cargo test -p deskhand-platform-windows --locked --test focus_live -- --ignored --nocapture 2>&1 | Out-String
        $liveRc = $LASTEXITCODE
        Write-Host $live
        Check "the focus watch's statements match the real front" ($liveRc -eq 0)
    } finally {
        if ($thief -and -not $thief.HasExited) { Stop-Process -Id $thief.Id -Force -ErrorAction SilentlyContinue }
    }
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
}

if ($fail -eq 0) { Write-Host "ALL WINDOWS CHECKS PASSED"; exit 0 }
Write-Host "SOME WINDOWS CHECKS FAILED"
exit 1
