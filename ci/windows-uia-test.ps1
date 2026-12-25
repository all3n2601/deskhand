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

    # A leak is a thread left behind by each watch, so it grows with the number of watches. What the daemon showed instead
    # was a few extra threads that appear on first use and then stay, up to 14 in all: the count after the first watch
    # was 12 or 13 and after seven it was 12 to 14 (14 again after nineteen, in a diagnostic run that listed every thread:
    # all idle waits, with start addresses that all resolve to ntdll's thread-start stub, so none could be attributed). Runs 50140677679, 50187136283, 51005036628, 51008051675, 51149407600,
    # 51034628399 and 51218523855 failed the old "at most one more than after the first watch" check on exactly 12 -> 14,
    # and the count stayed at 14 through the whole 10 s wait, so waiting longer could not have helped. So: let those threads
    # appear first, take the baseline, then watch twelve more times. A leak adds twelve; the daemon adds nothing more.
    function Get-ThreadLines([int]$procId) {
        $p = Get-Process -Id $procId
        $mods = @($p.Modules | ForEach-Object { [pscustomobject]@{ Name = $_.ModuleName; Base = [int64]$_.BaseAddress; Size = [int64]$_.ModuleMemorySize } })
        foreach ($t in ($p.Threads | Sort-Object Id)) {
            $a = [int64]$t.StartAddress
            $m = $mods | Where-Object { $a -ge $_.Base -and $a -lt ($_.Base + $_.Size) } | Select-Object -First 1
            $where = if ($m) { "{0}+0x{1:x}" -f $m.Name, ($a - $m.Base) } else { "0x{0:x}" -f $a }
            $wait = if ($t.ThreadState -eq "Wait") { [string]$t.WaitReason } else { "" }
            "    {0,6}  {1,-8} {2,-14} {3}" -f $t.Id, $t.ThreadState, $wait, $where
        }
    }
    function Watch-Cycles([int]$n) {
        foreach ($i in 1..$n) { & $dh watch $app --socket $sock --for 1 | Out-Null }
        # Connection threads end a moment after the client goes: wait for the count to stop moving (up to 10 s)
        $last = -1; $count = 0
        foreach ($try in 1..10) {
            Start-Sleep -Seconds 1
            $count = (Get-Process -Id $daemon.Id).Threads.Count
            if ($count -eq $last) { break }
            $last = $count
        }
        return $count
    }

    & $dh watch $app --socket $sock --for 1 | Out-Null
    Start-Sleep -Seconds 2
    $tFirst = (Get-Process -Id $daemon.Id).Threads.Count
    $t0 = Watch-Cycles 6
    $linesBefore = @(Get-ThreadLines $daemon.Id)
    $t1 = Watch-Cycles 12
    Write-Host "=== daemon threads: $tFirst after one watch, $t0 after seven (the pool is full), $t1 after twelve more"
    $leaked = $t1 -gt ($t0 + 3)
    if ($leaked) {
        Write-Host "=== threads after seven watches"; $linesBefore | ForEach-Object { Write-Host $_ }
        Write-Host "=== threads after nineteen watches"; Get-ThreadLines $daemon.Id | ForEach-Object { Write-Host $_ }
    }
    Check "stopped watches do not leak threads" (-not $leaked)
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

    # R2.6: Windows.Media.Ocr. First on a picture the test draws (known text, no window), then on the fixture's own window
    # through PrintWindow, the way `ocr` reads it. Both need an OCR language; if the runner has none, try to add English once.
    Write-Host "=== ocr"
    function Run-Ocr {
        $env:DH_OCR_APP = $app
        $env:DESKHAND_OCR_TRACE = "1"
        $o = cargo test -p deskhand-platform-windows --locked --lib --test ocr_live -- --ignored --nocapture windows_ocr_reads a_real_window_is_pictured 2>&1 | Out-String
        return @{ Out = $o; Rc = $LASTEXITCODE }
    }
    $r = Run-Ocr
    if ($r.Rc -ne 0 -and $r.Out -match "no OCR language") {
        Write-Host "=== no OCR language on this runner: adding English"
        try { Add-WindowsCapability -Online -Name "Language.OCR~~~en-US~~~~0.0.1.0" | Out-String | Write-Host } catch { Write-Host "Add-WindowsCapability failed: $_" }
        $r = Run-Ocr
    }
    Write-Host $r.Out
    Check "Windows.Media.Ocr reads a drawn picture and the fixture's real window" ($r.Rc -eq 0)

    # R5.3 & R2.11: WinForms large-list fixture for visible-rows + header folding, real-bus call counts, and cached vs uncached timing.
    Write-Host "=== large-list fixture (R5.3, R2.11)"
    $listFixture = Join-Path $env:TEMP "deskhand-list-fixture.exe"
    $listApp = "deskhand-list-fixture"
    & $csc /nologo /target:winexe /out:$listFixture /r:System.Windows.Forms.dll /r:System.Drawing.dll "ci\windows\list_fixture.cs"
    if ($LASTEXITCODE -ne 0) {
        Check "list fixture compiles" $false
    } else {
        $lf = Start-Process -FilePath $listFixture -ArgumentList @("--rows", "300") -PassThru
        try {
            $lup = $false
            for ($i = 0; $i -lt 20; $i++) {
                $d = & $dh doctor 2>&1 | Out-String
                if ($d -match [regex]::Escape($listApp)) { $lup = $true; break }
                Start-Sleep -Seconds 1
            }
            Check "list fixture appears on UIA" $lup
            if ($lup) {
                Start-Sleep -Seconds 1
                Write-Host "=== raw UIA dump of list fixture (first 5 and last 2 children)"
                try {
                    Add-Type -AssemblyName UIAutomationClient
                    Add-Type -AssemblyName UIAutomationTypes
                    $root = [System.Windows.Automation.AutomationElement]::RootElement
                    $cond = New-Object System.Windows.Automation.PropertyCondition(
                        [System.Windows.Automation.AutomationElement]::NameProperty, "deskhand-list-fixture")
                    $win = $root.FindFirst([System.Windows.Automation.TreeScope]::Children, $cond)
                    if ($null -ne $win) {
                        $all = $win.FindAll([System.Windows.Automation.TreeScope]::Subtree, [System.Windows.Automation.Condition]::TrueCondition)
                        Write-Host ("uia-list: total subtree elements={0}" -f $all.Count)
                        $walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
                        $lv = $walker.GetFirstChild($win)
                        while ($null -ne $lv) {
                            Write-Host ("uia-list: child ct={0} name={1} offscreen={2}" -f $lv.Current.ControlType.ProgrammaticName, $lv.Current.Name, $lv.Current.IsOffscreen)
                            $kids = $lv.FindAll([System.Windows.Automation.TreeScope]::Children, [System.Windows.Automation.Condition]::TrueCondition)
                            Write-Host ("uia-list:   child count={0}" -f $kids.Count)
                            for ($j = 0; $j -lt [Math]::Min(5, $kids.Count); $j++) {
                                $k = $kids.Item($j)
                                Write-Host ("uia-list:   [{0}] ct={1} name={2} offscreen={3} rect={4}" -f $j, $k.Current.ControlType.ProgrammaticName, $k.Current.Name, $k.Current.IsOffscreen, $k.Current.BoundingRectangle)
                            }
                            if ($kids.Count -gt 6) {
                                for ($j = $kids.Count - 2; $j -lt $kids.Count; $j++) {
                                    $k = $kids.Item($j)
                                    Write-Host ("uia-list:   [{0}] ct={1} name={2} offscreen={3} rect={4}" -f $j, $k.Current.ControlType.ProgrammaticName, $k.Current.Name, $k.Current.IsOffscreen, $k.Current.BoundingRectangle)
                                }
                            }
                            $lv = $walker.GetNextSibling($lv)
                        }
                    }
                } catch {
                    Write-Host "uia-list dump skipped: $_"
                }
                $ltStdout = Join-Path $env:TEMP "dh-list-out.txt"
                $ltStderr = Join-Path $env:TEMP "dh-list-err.txt"
                Remove-Item $ltStdout, $ltStderr -ErrorAction SilentlyContinue
                $env:DESKHAND_CACHE_TRACE = "1"
                $lp = Start-Process -FilePath $dh -ArgumentList @("tree", $listApp, "--metrics") -RedirectStandardOutput $ltStdout -RedirectStandardError $ltStderr -Wait -PassThru -NoNewWindow
                Remove-Item Env:DESKHAND_CACHE_TRACE -ErrorAction SilentlyContinue
                $ltreeOut = if (Test-Path $ltStdout) { [string](Get-Content $ltStdout -Raw) } else { "" }
                $ltreeErr = if (Test-Path $ltStderr) { [string](Get-Content $ltStderr -Raw) } else { "" }
                Write-Host "=== list fixture compact tree (first 60 lines)"
                Write-Host (($ltreeOut -split "`n" | Select-Object -First 60) -join "`n")
                Write-Host "=== list fixture stderr"
                Write-Host $ltreeErr
                $mMatch = [regex]::Match($ltreeErr, 'metrics: (\{[^\r\n]+\})')
                $calls = if ($mMatch.Success) { (ConvertFrom-Json $mMatch.Groups[1].Value).platform_calls } else { -1 }
                Write-Host "=== list fixture (300 rows) platform_calls=$calls"
                Check "list fixture reads Row 0" ($ltreeOut -match 'Row 0')
                Check "list fixture folds off-screen rows (Row 299 absent)" ($ltreeOut -notmatch 'Row 299')
                Check "list fixture reports (+N hidden)" ($ltreeOut -match '\(\+\d+ hidden\)')
                Check "list fixture reports visible-rows note" ($ltreeOut -match 'only visible rows were read')
                # one call per window plus one per on-screen element that can have children: what is on screen, not the 300 rows
                Check "list fixture cached platform_calls <= 40" ($calls -ge 1 -and $calls -le 40)
            }
        } finally {
            if ($lf -and -not $lf.HasExited) { Stop-Process -Id $lf.Id -Force -ErrorAction SilentlyContinue }
        }

        $lfEnd = Start-Process -FilePath $listFixture -ArgumentList @("--rows", "300", "--scroll-end") -PassThru
        try {
            $lup = $false
            for ($i = 0; $i -lt 20; $i++) {
                $d = & $dh doctor 2>&1 | Out-String
                if ($d -match [regex]::Escape($listApp)) { $lup = $true; break }
                Start-Sleep -Seconds 1
            }
            if ($lup) {
                Start-Sleep -Seconds 1
                $etree = & $dh tree $listApp 2>&1 | Out-String
                Check "scrolled list reads Row 299" ($etree -match 'Row 299')
                Check "scrolled list hides Row 0" ($etree -notmatch 'Row 0')
            }
        } finally {
            if ($lfEnd -and -not $lfEnd.HasExited) { Stop-Process -Id $lfEnd.Id -Force -ErrorAction SilentlyContinue }
        }

        # Diagnostic, not a check: what each part of a CacheRequest costs on this provider (R5.3).
        Write-Host "=== CacheRequest variants on the 1,000-row list fixture (diagnostic)"
        $lfv = Start-Process -FilePath $listFixture -ArgumentList @("--rows", "1000") -PassThru
        try {
            for ($i = 0; $i -lt 20; $i++) {
                $d = & $dh doctor 2>&1 | Out-String
                if ($d -match [regex]::Escape($listApp)) { break }
                Start-Sleep -Seconds 1
            }
            Start-Sleep -Seconds 1
            $env:DESKHAND_TIMING_APP = $listApp
            cargo test -p deskhand-platform-windows --lib --locked -- --ignored cache_request_variants --nocapture 2>&1 | Out-String | Write-Host
            Remove-Item Env:DESKHAND_TIMING_APP -ErrorAction SilentlyContinue
        } finally {
            if ($lfv -and -not $lfv.HasExited) { Stop-Process -Id $lfv.Id -Force -ErrorAction SilentlyContinue }
        }

        Write-Host "=== cache timing benchmark [winforms] (R5.3, R2.11)"
        New-Item -ItemType Directory -Force -Path "artifacts" | Out-Null
        $sizes = if ($env:CACHE_BENCH_SIZES) { $env:CACHE_BENCH_SIZES } else { "100,300,1000,5000" }
        $passes = if ($env:CACHE_BENCH_PASSES) { $env:CACHE_BENCH_PASSES } else { "5" }
        $spawn = ('"{0}" --rows {{rows}}' -f $listFixture)
        # Measured on CI: cached 2.21x to 2.92x faster from 100 to 5,000 rows across runs (51440360212, 51447281634), 32 platform
        # calls at every size. 1.6x still catches the 0.44x to 0.91x of the subtree request this replaced. On a real Windows 11
        # desktop (#185) the 100-row read was 1.48x to 1.63x in five runs (1.54x to 1.98x at 300 to 5,000), so 1.6x failed four
        # runs in five there: below 300 rows the guard is 1.35x, which still catches that regression.
        python -u bench/cache_bench.py `
            --label winforms `
            --dh $dh `
            --app-regex "^deskhand-list-fixture$" `
            --spawn $spawn `
            --sizes $sizes `
            --passes $passes `
            --settle-s 1 `
            --min-cached-speedup 1.6 `
            --min-speedup-rows 300 `
            --min-cached-speedup-below 1.35 `
            --max-call-growth-ratio 1.2 `
            --max-calls-300 40 `
            --max-calls-1000 40 `
            --max-calls-5000 40 `
            --out "artifacts/cache-bench-winforms.json" `
            --md "artifacts/cache-bench-winforms.md"
        Check "cache timing benchmark exited cleanly" ($LASTEXITCODE -eq 0)
    }
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
}

if ($fail -eq 0) { Write-Host "ALL WINDOWS CHECKS PASSED"; exit 0 }
Write-Host "SOME WINDOWS CHECKS FAILED"
exit 1
