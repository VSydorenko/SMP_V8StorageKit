# Спільна підготовка для Integration-тестів, що самі створюють файлову базу платформою 1С (живий прогін, потрібна
# ліцензія й 1cv8.exe гілки 8.3.27.x). Підключається DOT-SOURCE із BeforeAll, не Import-Module: функції мусять бути
# видимі в області тесту. Єдине місце в тестах, що знає шлях до платформи; production-код платформу шукає в Rust
# (`rust/src/platform.rs`), PowerShell-копій цього немає.
function script:Get-LiveV8Path {
    $root = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) '1cv8'
    $exe = @(Get-ChildItem -Path (Join-Path $root '8.3.27.*') -Directory -ErrorAction SilentlyContinue |
            Sort-Object { [version]$_.Name } -Descending |
            ForEach-Object { Join-Path $_.FullName 'bin/1cv8.exe' } |
            Where-Object { Test-Path -LiteralPath $_ -PathType Leaf }) | Select-Object -First 1
    if (-not $exe) { throw "Платформу 1С 8.3.27.x не знайдено в $root" }
    $exe
}
function script:Invoke-LiveV8 {
    param([string]$V8Path, [string]$ArgLine, [string]$Log)
    $proc = Start-Process -FilePath $V8Path -ArgumentList $ArgLine -Wait -NoNewWindow -PassThru
    $msg = ''
    if (Test-Path -LiteralPath $Log) {
        $raw = Get-Content -LiteralPath $Log -Raw -Encoding UTF8
        if ($raw) { $msg = $raw.Trim() }
        Remove-Item -LiteralPath $Log -Force -ErrorAction SilentlyContinue
    }
    if ($msg -match 'лиценз|ліценз|license|HASP') { throw "Проблема з ліцензією 1С — зупинка: $msg" }
    [pscustomobject]@{ ExitCode = $proc.ExitCode; Output = $msg }
}
# Порожня файлова ІБ за шляхом (тека має бути вільна). Повертає шлях.
function script:New-LiveFileInfobase {
    param([Parameter(Mandatory)][string]$Path, [string]$V8Path = (Get-LiveV8Path))
    New-Item -ItemType Directory -Path $Path -Force | Out-Null
    $log = Join-Path $Path 'create.log'
    $r = Invoke-LiveV8 -V8Path $V8Path -Log $log -ArgLine ('CREATEINFOBASE File="{0}"; /DisableStartupDialogs /Out "{1}"' -f $Path, $log)
    if ($r.ExitCode -ne 0) { throw "Не вдалося створити файлову ІБ у ${Path}: $($r.Output)" }
    $Path
}
# DESIGNER у файловій базі з довільними аргументами.
function script:Invoke-LiveDesigner {
    param([Parameter(Mandatory)][string]$IbSwitch, [Parameter(Mandatory)][string[]]$Arguments, [string]$V8Path = (Get-LiveV8Path))
    $log = [System.IO.Path]::Combine([System.IO.Path]::GetTempPath(), "v8-$([guid]::NewGuid().ToString('N')).log")
    $argLine = (@('DESIGNER', $IbSwitch, '/DisableStartupDialogs') + $Arguments + ('/Out "{0}"' -f $log)) -join ' '
    Invoke-LiveV8 -V8Path $V8Path -Log $log -ArgLine $argLine
}
# Тимчасова ІБ з розширенням зі стабу tools/assets/empty-extension — лише фікстура живого тесту (sync такої бази не створює, #279).
function script:New-LiveExtensionInfobase {
    param([Parameter(Mandatory)][string]$Path, [Parameter(Mandatory)][string]$ExtensionName, [Parameter(Mandatory)][string]$StubPath, [string]$V8Path = (Get-LiveV8Path))
    New-LiveFileInfobase -Path $Path -V8Path $V8Path | Out-Null
    $r = Invoke-LiveDesigner -IbSwitch ('/F "{0}"' -f $Path) -V8Path $V8Path -Arguments @(
        '/LoadConfigFromFiles "{0}" -Extension {1}' -f (Resolve-Path -LiteralPath $StubPath), $ExtensionName)
    if ($r.ExitCode -ne 0) { throw "Не вдалося створити розширення $ExtensionName у тимчасовій ІБ: $($r.Output)" }
}
