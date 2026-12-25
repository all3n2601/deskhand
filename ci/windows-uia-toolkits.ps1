# Drives one real Windows toolkit's fixture (ci/windows-uia-toolkits/) through the real `deskhand` CLI over UI Automation
# and runs ci/linux/toolkit_check.py on it: the same checks for every toolkit (R2.10, docs/conformance.md).
# Usage:  powershell -File ci/windows-uia-toolkits.ps1 winforms|wpf|winui
param([Parameter(Mandatory = $true)][ValidateSet("winforms", "wpf", "winui")][string]$Toolkit)
$ErrorActionPreference = "Continue"
# A refused action writes to stderr. That is a result, not a failed script.
if (Test-Path variable:PSNativeCommandUseErrorActionPreference) { $PSNativeCommandUseErrorActionPreference = $false }
$root = Get-Location
$dh = if ($env:DH) { $env:DH } else { Join-Path $root "target\debug\deskhand.exe" }
$app = "deskhand-fixture"
$out = Join-Path $root "toolkit-dumps\$Toolkit"
New-Item -ItemType Directory -Force -Path $out | Out-Null
$src = Join-Path $root "ci\windows-uia-toolkits\$Toolkit"
$bin = Join-Path $env:TEMP "dh-fixture-$Toolkit"
Remove-Item -Recurse -Force $bin -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $bin | Out-Null

Write-Host "=== build $Toolkit"
switch ($Toolkit) {
    "winforms" {
        $csc = Join-Path $env:WINDIR "Microsoft.NET\Framework64\v4.0.30319\csc.exe"
        & $csc /nologo /target:winexe /out:"$bin\$app.exe" /r:System.Windows.Forms.dll /r:System.Drawing.dll "$src\fixture.cs"
        Copy-Item "$src\deskhand-fixture.exe.config" "$bin\$app.exe.config"
    }
    "wpf" {
        dotnet build "$src\deskhand-fixture.csproj" -c Release -o $bin --nologo -v minimal
    }
    "winui" {
        dotnet build "$src\deskhand-fixture.csproj" -c Release -p:Platform=x64 -o $bin --nologo -v minimal
    }
}
if ($LASTEXITCODE -ne 0 -or -not (Test-Path "$bin\$app.exe")) { Write-Host "FAIL [$Toolkit] the fixture did not build"; exit 1 }
Write-Host "built: $(Get-ChildItem $bin | Measure-Object | ForEach-Object Count) files in $bin"

Write-Host "=== start $Toolkit"
$proc = Start-Process -FilePath "$bin\$app.exe" -WorkingDirectory $bin -PassThru
try {
    $up = $false
    for ($i = 0; $i -lt 40; $i++) {
        if ($proc.HasExited) { Write-Host "FAIL [$Toolkit] the fixture exited with $($proc.ExitCode)"; break }
        $doc = & $dh doctor 2>&1 | Out-String
        if ($doc -match [regex]::Escape($app)) { $up = $true; break }
        Start-Sleep -Seconds 1
    }
    Write-Host "=== doctor"
    Write-Host (& $dh doctor 2>&1 | Out-String)
    if (-not $up) { Write-Host "FAIL [$Toolkit] the fixture never appeared"; exit 1 }
    Start-Sleep -Seconds 3  # let the window lay out before the first read

    $env:DH = $dh
    $env:FIXTURE_APP = $app
    $env:PYTHONUTF8 = "1"
    $env:TOOLKIT_DUMP_DIR = $out
    # the toolkit's own view, printed by the driver before any action and after the scroll
    $env:RAW_DUMP_CMD = "powershell -NoProfile -ExecutionPolicy Bypass -File ci\windows-uia-toolkits\uia-dump.ps1 $app"
    python -u ci\linux\toolkit_check.py $Toolkit 2>&1 | Tee-Object -FilePath (Join-Path $out "check.log")
    $rc = $LASTEXITCODE

    # R5.3: cached (CacheRequest) against uncached reads of the virtualizing toolkits at 100 to 5,000 rows. WinForms is timed
    # by the windows-uia job (its list fixture). WPF and WinUI build only the rows near the view, so a read costs the same at
    # every size. Measured on CI (run 51732776239, list only): WPF 23 calls (uncached 206) and 1.37x to 1.64x faster, WinUI
    # 21 calls (uncached 180) and 1.66x to 1.67x, flat from 100 to 5,000 rows. Gates: at most 40 calls, calls growing at
    # most 1.2x from 300 to 5,000 rows, and cached at least 1.15x faster (below the lowest measured 1.37x, for runner noise).
    $brc = 0
    if ($Toolkit -ne "winforms") {
        if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
        Get-Process -Name $app -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Seconds 1
        Write-Host "=== cache timing benchmark [$Toolkit] (R5.3)"
        New-Item -ItemType Directory -Force -Path "artifacts" | Out-Null
        $sizes = if ($env:CACHE_BENCH_SIZES) { $env:CACHE_BENCH_SIZES } else { "100,300,1000,5000" }
        $passes = if ($env:CACHE_BENCH_PASSES) { $env:CACHE_BENCH_PASSES } else { "5" }
        $env:DESKHAND_CACHE_TRACE = "1"
        python -u bench/cache_bench.py `
            --label $Toolkit `
            --dh $dh `
            --app-regex "^deskhand-fixture$" `
            --spawn ('"{0}"' -f "$bin\$app.exe") `
            --sizes $sizes `
            --passes $passes `
            --table-rows 0 `
            --settle-s 3 `
            --min-cached-speedup 1.15 `
            --max-call-growth-ratio 1.2 `
            --max-calls-300 40 `
            --max-calls-1000 40 `
            --max-calls-5000 40 `
            --out "artifacts/cache-bench-$Toolkit.json" `
            --md "artifacts/cache-bench-$Toolkit.md"
        $brc = $LASTEXITCODE
        Remove-Item Env:DESKHAND_CACHE_TRACE -ErrorAction SilentlyContinue
    }
    if ($rc -ne 0) { exit $rc }
    exit $brc
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Get-Process -Name $app -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
}
