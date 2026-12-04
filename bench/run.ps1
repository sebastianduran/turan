# Benchmark de terminales en Windows. Uso:
#   pwsh bench/run.ps1 [-Runs 5] [-Terminals turan,wt,alacritty,wezterm,conhost]
# Requiere Git Bash. Cada terminal ejecuta el mismo bash.exe y el mismo script.
param(
    [int]$Runs = 5,
    [string[]]$Terminals = @('conhost', 'wt', 'alacritty', 'wezterm', 'turan'),
    [string]$Turan = (Join-Path $PSScriptRoot '..\target\release\turan.exe'),
    [string]$Out = (Join-Path $env:TEMP 'turan-bench')
)
$ErrorActionPreference = 'Stop'
$bash = 'C:\Program Files\Git\bin\bash.exe'
$exe = @{
    alacritty = 'C:\Program Files\Alacritty\alacritty.exe'
    wezterm   = 'C:\Program Files\WezTerm\wezterm-gui.exe'
}
New-Item -ItemType Directory -Force $Out | Out-Null
$u = { param($p) ($p -replace '\\', '/') }
$script = & $u (Join-Path $PSScriptRoot 'bench.sh')
$data = & $u (Join-Path $Out 'bench.txt')
$outU = & $u $Out
if (-not (Test-Path (Join-Path $Out 'bench.txt'))) {
    & $bash (& $u (Join-Path $PSScriptRoot 'gen.sh')) $data
}

# turan: config aislada cuyo "shell" es directamente bash con el script (igual que el resto).
$turanHome = Join-Path $Out 'turan-home'
function Set-TuranShell([string[]]$shellArgs) {
    New-Item -ItemType Directory -Force $turanHome | Out-Null
    # turan pasa los argumentos sin shell intermedio: sin comillas.
    $argsToml = ($shellArgs | ForEach-Object { "'" + $_.Trim('"') + "'" }) -join ', '
    @"
shell = '$bash'
shell_args = [$argsToml]
sidebar = true
"@ | Set-Content -Encoding utf8 (Join-Path $turanHome 'config.toml')
}

function Start-Term([string]$t, [string[]]$bashArgs) {
    switch ($t) {
        'conhost'   { Start-Process conhost.exe -ArgumentList (@("`"$bash`"") + $bashArgs) -PassThru }
        'wt'        { Start-Process wt.exe -ArgumentList (@('-w', 'new', "`"$bash`"") + $bashArgs) -PassThru }
        'alacritty' { Start-Process $exe.alacritty -ArgumentList (@('-e', "`"$bash`"") + $bashArgs) -PassThru }
        'wezterm'   { Start-Process $exe.wezterm -ArgumentList (@('start', '--always-new-process', '--', "`"$bash`"") + $bashArgs) -PassThru }
        'turan' {
            Set-TuranShell $bashArgs
            $env:TURAN_HOME = $turanHome
            # turan es una TUI: se aloja en Windows Terminal.
            Start-Process wt.exe -ArgumentList @('-w', 'new', "`"$((Resolve-Path $Turan).Path)`"") -PassThru
        }
    }
}

# Procesos que ya existían: nunca se tocan (p. ej. un turan o una terminal del usuario).
$termNames = 'WindowsTerminal', 'OpenConsole', 'alacritty', 'wezterm-gui', 'turan', 'conhost'
$baseline = @(Get-Process $termNames -ErrorAction SilentlyContinue | ForEach-Object Id)
function Get-Ours([string[]]$names) {
    Get-Process $names -ErrorAction SilentlyContinue | Where-Object { $baseline -notcontains $_.Id }
}

function Stop-Terms {
    Get-Ours ($termNames | Where-Object { $_ -ne 'conhost' }) | Stop-Process -Force -ErrorAction SilentlyContinue
    # conhost: solo los que alojan un bash del benchmark
    Get-CimInstance Win32_Process -Filter "Name='bash.exe'" |
        Where-Object { $_.CommandLine -match 'bench[/\\]+(bench|idle)\.sh' } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 800
}

function Wait-File([string]$path, [int]$timeoutMs = 120000) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while (-not (Test-Path $path) -or (Get-Item $path).Length -eq 0) {
        if ($sw.ElapsedMilliseconds -gt $timeoutMs) { return $false }
        Start-Sleep -Milliseconds 20
    }
    return $true
}

$results = @()
foreach ($t in $Terminals) {
    for ($i = 1; $i -le $Runs; $i++) {
        Stop-Terms
        $name = "$t-$i"
        Remove-Item "$Out\$name.*" -ErrorAction SilentlyContinue
        $t0 = [DateTimeOffset]::Now.ToUnixTimeMilliseconds()
        Start-Term $t @("`"$script`"", $name, "`"$outU`"", "`"$data`"") | Out-Null
        $ok = (Wait-File "$Out\$name.ready") -and (Wait-File "$Out\$name.ms")
        if ($ok) {
            $ready = [int64](Get-Content "$Out\$name.ready") - $t0
            $ms = [int](Get-Content "$Out\$name.ms")
            $results += [pscustomobject]@{ terminal = $t; run = $i; startup_ms = $ready; cat_10mb_ms = $ms }
            Write-Host ("{0,-10} #{1}  arranque {2,5} ms   volcado 10MB {3,6} ms" -f $t, $i, $ready, $ms)
        } else {
            Write-Host "$t #$i  sin resultado (timeout)"
        }
    }
}
Stop-Terms

# Memoria en reposo: un shell interactivo, 5 s de espera.
$memory = @()
$watch = @{
    conhost   = @('conhost')
    wt        = @('WindowsTerminal', 'OpenConsole')
    alacritty = @('alacritty')
    wezterm   = @('wezterm-gui')
    turan     = @('turan')
}
foreach ($t in $Terminals) {
    Stop-Terms
    $before = @(Get-Process conhost -ErrorAction SilentlyContinue | ForEach-Object Id)
    Start-Term $t @("`"$(& $u (Join-Path $PSScriptRoot 'idle.sh'))`"") | Out-Null
    Start-Sleep -Seconds 5
    $procs = Get-Ours $watch[$t] | Where-Object { $t -ne 'conhost' -or $before -notcontains $_.Id }
    $ws = ($procs | Measure-Object WorkingSet64 -Sum).Sum / 1MB
    $priv = ($procs | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB
    $memory += [pscustomobject]@{ terminal = $t; working_set_mb = [math]::Round($ws, 1); private_mb = [math]::Round($priv, 1) }
    if ($t -eq 'turan') {
        $host_ = Get-Ours 'WindowsTerminal', 'OpenConsole'
        $memory += [pscustomobject]@{ terminal = 'turan+wt'; working_set_mb = [math]::Round($ws + ($host_ | Measure-Object WorkingSet64 -Sum).Sum / 1MB, 1); private_mb = [math]::Round($priv + ($host_ | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB, 1) }
    }
}
Stop-Terms

$summary = $results | Group-Object terminal | ForEach-Object {
    $s = @($_.Group.startup_ms | Sort-Object); $c = @($_.Group.cat_10mb_ms | Sort-Object)
    [pscustomobject]@{
        terminal       = $_.Name
        startup_ms_med = $s[[int][math]::Floor($s.Count / 2)]
        cat_ms_med     = $c[[int][math]::Floor($c.Count / 2)]
        mb_per_s       = [math]::Round(10 / ($c[[int][math]::Floor($c.Count / 2)] / 1000), 1)
    }
}
$summary | Format-Table -AutoSize
$memory | Format-Table -AutoSize
@{ runs = $results; summary = $summary; memory = $memory } | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $Out 'results.json')
Write-Host "resultados: $(Join-Path $Out 'results.json')"
