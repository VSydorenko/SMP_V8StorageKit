#Requires -Version 7
<#
.SYNOPSIS
    Єдиний PowerShell-диспетчер kit: pwsh -NoProfile -File tools/kit.ps1 <команда> [аргументи].
.DESCRIPTION
    Навмисно БЕЗ param-блоку: усі токени доходять сирими, і диспетчер розбирає їх сам. Параметри
    скрипта перехоплювали б однойменні токени команд ще на прив'язці PowerShell (`sdd fix 3 -Source
    controller` віддав би -Source диспетчеру).

    Токени: змінна оточення KIT_ARGV (JSON-масив рядків; її пише kit.exe) — диспетчер читає її й
    прибирає зі свого оточення до будь-якої іншої дії, щоб її не успадкували git, раннер чи 1cv8;
    змінної немає — $args (прямий виклик).

    Команди процесу (tools/commands/process-commands.txt): імпорт лише розділу «процес» з
    tools/lib/module-order.txt, сирі аргументи команді, корінь — поточна тека (ADR-0003). Решту команд
    виконує сам kit.exe (Rust), диспетчер їх не отримує.

    Контракт кодів виходу — один для всіх команд (tools/lib/KitCli.psm1): 0 — так; 1 — зупинка;
    2 — помилка виклику; 3 — не перевірено; 4 — виконано, є наступний крок. Помилка — перший рядок
    stderr `<команда>: ERROR …`.
.EXAMPLE
    pwsh -NoProfile -File tools/kit.ps1 codex-audit <аргументи>
#>
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Кирилиця в повідомленнях доходить до людини й до тестів лише при UTF-8 (див. Run-Tests.ps1).
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8

function Stop-KitDispatch([string]$Message, [int]$Code) {
    [Console]::Error.WriteLine("kit: ERROR $Message")
    exit $Code
}

# ---------- токени: KIT_ARGV або $args ----------
$tokens = $null
$kitArgv = [Environment]::GetEnvironmentVariable('KIT_ARGV')
if ($null -ne $kitArgv) {
    # [NullString]::Value, не $null: PowerShell передає $null у рядковий параметр методу як "", і змінна
    # лишилась би в оточенні порожньою — її успадкували б дочірні процеси.
    [Environment]::SetEnvironmentVariable('KIT_ARGV', [NullString]::Value)
    # System.Text.Json, не ConvertFrom-Json: той перетворює рядки, схожі на дату, на DateTime.
    try {
        $doc = [System.Text.Json.JsonDocument]::Parse($kitArgv)
        if ($doc.RootElement.ValueKind -ne [System.Text.Json.JsonValueKind]::Array) { throw 'очікувався JSON-масив рядків' }
        $tokens = [string[]]@(foreach ($el in $doc.RootElement.EnumerateArray()) {
                if ($el.ValueKind -ne [System.Text.Json.JsonValueKind]::String) { throw "елемент масиву — $($el.ValueKind), очікувався рядок" }
                $el.GetString()
            })
    } catch {
        Stop-KitDispatch "KIT_ARGV не розібрано: $($_.Exception.Message)" 2
    }
} else {
    $tokens = [string[]]@(foreach ($a in $args) { [string]$a })
}

$command = if ($tokens.Count) { $tokens[0] } else { '' }
$rest = [string[]]@($tokens | Select-Object -Skip 1)

$libDir = Join-Path $PSScriptRoot 'lib'
$commandsDir = Join-Path $PSScriptRoot 'commands'
$processCommands = @(Get-Content -LiteralPath (Join-Path $commandsDir 'process-commands.txt') -Encoding UTF8 |
    ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') })

if (-not $command -or $processCommands -notcontains $command) {
    $what = if ($command) { "невідома команда '$command'" } else { 'команду не вказано' }
    Stop-KitDispatch "$what; доступні: $(($processCommands | Sort-Object -Unique) -join ', ')" 2
}

# ---------- команда процесу: лише розділ «процес» module-order.txt ----------
$inSection = $false
foreach ($line in Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8) {
    $t = $line.Trim()
    if ($t -match '^#\s*==\s*процес\s*==') { $inSection = $true; continue }
    if (-not $inSection -or -not $t -or $t.StartsWith('#')) { continue }
    Import-Module (Join-Path $libDir "$t.psm1") -Force
}
if (-not (Get-Command -Name Invoke-KitProcessEntry -ErrorAction SilentlyContinue)) {
    Stop-KitDispatch 'у tools/lib/module-order.txt немає розділу «# == процес ==» з KitCli' 1
}

exit (Invoke-KitProcessEntry -Command $command -Arguments $rest -RepoRoot (Get-Location).Path -ToolsDir $PSScriptRoot)
