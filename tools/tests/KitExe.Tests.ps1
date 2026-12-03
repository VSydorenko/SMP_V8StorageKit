#Requires -Version 7
# Вхід bin/kit.exe (ADR-0014): передача неперенесених команд
# PowerShell-диспетчеру через KIT_ARGV, інваріанти «-Apply» і «KIT_ARGV» через kit.exe, дефект `-Ім'я:false`
# через обгортку bin/ і запобіжник «закомічений бінарник = джерело».
# Тести ходять у закомічений bin/kit.exe (через копію плагіна Copy-KitTools або напряму), не збирають його.

BeforeAll {
    Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
    $script:KitRepo = (Resolve-Path "$PSScriptRoot/../..").Path
    $script:KitExe = Join-Path $script:KitRepo 'bin/kit.exe'

    # Процес із точними аргументами (ArgumentList — лапкування за правилами MSVC, які читає kit.exe),
    # stdin байтами й окремими stdout/stderr у UTF-8.
    function script:Invoke-KitExe {
        param(
            [Parameter(Mandatory)][string]$Exe,
            [string[]]$Arguments = @(),
            [byte[]]$Stdin = @(),
            [string]$WorkDir = $TestDrive
        )
        $psi = [System.Diagnostics.ProcessStartInfo]::new($Exe)
        foreach ($a in $Arguments) { $psi.ArgumentList.Add($a) }
        $psi.WorkingDirectory = $WorkDir
        $psi.UseShellExecute = $false
        $psi.RedirectStandardInput = $true
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        $psi.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false)
        $psi.StandardErrorEncoding = [System.Text.UTF8Encoding]::new($false)
        $p = [System.Diagnostics.Process]::Start($psi)
        $out = $p.StandardOutput.ReadToEndAsync()
        $err = $p.StandardError.ReadToEndAsync()
        if ($Stdin.Count) { $p.StandardInput.BaseStream.Write($Stdin, 0, $Stdin.Count) }
        $p.StandardInput.Close()
        $p.WaitForExit()
        [pscustomobject]@{
            ExitCode = $p.ExitCode
            Out      = @($out.Result -split "`r?`n" | Where-Object { $_ -ne '' })
            Err      = @($err.Result -split "`r?`n" | Where-Object { $_ -ne '' })
        }
    }
}

Describe 'kit.exe — канал KIT_ARGV до диспетчера' {
    # Фальшивий плагін: справжній kit.exe у bin/ і заглушка tools/kit.ps1, що друкує токени з KIT_ARGV,
    # байти stdin і пише в stderr. Заглушка читає САМЕ KIT_ARGV: без змінної — код 9.
    BeforeAll {
        $script:Fake = Join-Path $TestDrive 'fake-plugin'
        New-Item -ItemType Directory -Path (Join-Path $script:Fake 'bin'), (Join-Path $script:Fake 'tools') -Force | Out-Null
        Copy-Item -LiteralPath $script:KitExe -Destination (Join-Path $script:Fake 'bin/kit.exe')
        Set-Content -LiteralPath (Join-Path $script:Fake 'tools/kit.ps1') -Encoding UTF8 -Value @'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$j = [Environment]::GetEnvironmentVariable('KIT_ARGV')
if ($null -eq $j) { [Console]::Out.WriteLine('NO-KIT_ARGV'); exit 9 }
$t = [System.Text.Json.JsonSerializer]::Deserialize[string[]]($j)
if ($t[0] -eq 'code') { exit [int]$t[1] }
foreach ($x in $t) { [Console]::Out.WriteLine("[$x]") }
$ms = [System.IO.MemoryStream]::new()
[Console]::OpenStandardInput().CopyTo($ms)
[Console]::Out.WriteLine('STDIN ' + [Convert]::ToHexString($ms.ToArray()))
[Console]::Error.WriteLine('STUB-STDERR')
exit 4
'@
        $script:FakeExe = Join-Path $script:Fake 'bin/kit.exe'
    }

    It 'токени -Ім''я:false і -Apply:false доходять дослівно, stdin — байтами, stderr і код 4 — як є' {
        $tokens = @('probe', "-Ім'я:знач ення", '-Apply:false', '', 'з "лапками"', 'хвіст\', '$env:X', '--', 'a&b|c', '%PATH%', 'кирилиця')
        [byte[]]$bytes = 0..255
        $r = Invoke-KitExe -Exe $script:FakeExe -Arguments $tokens -Stdin $bytes
        $r.ExitCode | Should -Be 4 -Because ($r.Out + $r.Err -join "`n")
        $r.Out | Select-Object -SkipLast 1 | Should -Be @($tokens | ForEach-Object { "[$_]" })
        $r.Out[-1] | Should -Be ('STDIN ' + [Convert]::ToHexString($bytes))
        $r.Err | Should -Be @('STUB-STDERR')
    }

    It 'код диспетчера — код kit.exe: спостережені коди = {0,1,2,3,4}' {
        $seen = foreach ($c in 0..4) { (Invoke-KitExe -Exe $script:FakeExe -Arguments @('code', "$c")).ExitCode }
        $seen | Should -Be @(0, 1, 2, 3, 4)
    }
}

Describe 'Інваріанти через kit.exe — «-Apply» і «KIT_ARGV»' {
    # Копія плагіна зі справжнім tools/kit.ps1 і bin/kit.exe. Заглушки лише в копії: apply-probe друкує Apply,
    # probe-argv друкує свої токени й запускає дочірній процес, що дивиться на KIT_ARGV.
    BeforeAll {
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        $script:KitRoot = Split-Path (Split-Path $script:Kit -Parent) -Parent
        $script:CopyExe = Join-Path $script:KitRoot 'bin/kit.exe'
        Set-Content -LiteralPath (Join-Path $script:KitRoot 'tools/commands/apply-probe.psm1') -Encoding UTF8 -Value @'
function Invoke-KitApplyProbe {
    [CmdletBinding()]
    param([Parameter(Mandatory)]$Context, [string]$Workspace, [string]$Source, [bool]$Apply)
    [Console]::Out.WriteLine("APPLY-PROBE apply=$Apply")
}
Export-ModuleMember -Function Invoke-KitApplyProbe
'@
        Set-Content -LiteralPath (Join-Path $script:KitRoot 'tools/commands/probe-argv.psm1') -Encoding UTF8 -Value @'
function Invoke-KitProbeArgv {
    param([string[]]$Arguments, [string]$RepoRoot)
    foreach ($a in $Arguments) { Write-KitLine "TOKEN [$a]" }
    # -EncodedCommand: текст дочірньої команди без лапкування аргументів нативного процесу.
    $childCode = 'if ($null -eq $env:KIT_ARGV) { "CHILD KIT_ARGV absent" } else { "CHILD KIT_ARGV=$env:KIT_ARGV" }'
    $child = & pwsh -NoProfile -EncodedCommand ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($childCode)))
    Write-KitLine "$child"
    return 0
}
Export-ModuleMember -Function Invoke-KitProbeArgv
'@
        Add-Content -LiteralPath (Join-Path $script:KitRoot 'tools/commands/process-commands.txt') -Value 'probe-argv' -Encoding UTF8
        $script:Repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'repo')
    }

    It 'kit apply-probe -Apply:false — заглушка отримала Apply = False (не позиційний False, не застосування)' {
        $r = Invoke-KitExe -Exe $script:CopyExe -Arguments @('apply-probe', '-RepoRoot', $script:Repo, '-Apply:false')
        $r.ExitCode | Should -Be 0 -Because ($r.Err -join "`n")
        $r.Out | Should -Contain 'APPLY-PROBE apply=False'
    }

    It 'позитивний двійник: kit apply-probe -Apply — Apply = True' {
        $r = Invoke-KitExe -Exe $script:CopyExe -Arguments @('apply-probe', '-RepoRoot', $script:Repo, '-Apply')
        $r.ExitCode | Should -Be 0 -Because ($r.Err -join "`n")
        $r.Out | Should -Contain 'APPLY-PROBE apply=True'
    }

    It 'токени прийшли з KIT_ARGV, а дочірній процес команди KIT_ARGV не бачить' {
        $r = Invoke-KitExe -Exe $script:CopyExe -Arguments @('probe-argv', '-X:знач ення') -WorkDir $script:Repo
        $r.ExitCode | Should -Be 0 -Because ($r.Err -join "`n")
        # `pwsh -File` розщепив би цей токен на два — цілий доводить канал KIT_ARGV.
        $r.Out | Should -Contain 'TOKEN [-X:знач ення]'
        $r.Out | Should -Contain 'CHILD KIT_ARGV absent'
    }
}

Describe 'Дефект закрито: обгортка bin/ доносить -Ім''я:false цілим' {
    # -CaseSensitive розібрано як прапорець, шаблону немає — помилка виклику find без шаблону. Колишній дефект:
    # шлях `False`, код 0 і рядок «next: … doc find False» (bash) чи «-Code: прапорець без значення» (.ps1).
    BeforeAll {
        $kit = Copy-KitTools -Root (Join-Path $TestDrive 'doc-kit')
        $script:DocRoot = Split-Path (Split-Path $kit -Parent) -Parent
        $script:DocRepo = Join-Path $TestDrive 'doc-repo'
        New-Item -ItemType Directory -Path $script:DocRepo -Force | Out-Null
        git -C $script:DocRepo init -q 2>$null
        function script:Assert-KitCodeFalse($r) {
            $r.ExitCode | Should -Be 2 -Because ($r.Out + $r.Err -join "`n")
            $r.Err[0] | Should -Be 'doc: ERROR doc find <regex>'
            ($r.Out -join "`n") | Should -Not -Match 'False'
        }
    }

    It 'bash bin/doc find -CaseSensitive:false — -CaseSensitive = false, а не пошук шляху False' {
        Assert-KitCodeFalse (Invoke-KitExe -Exe (Get-KitBashPath) -Arguments @((Join-Path $script:DocRoot 'bin/doc'), 'find', '-CaseSensitive:false') -WorkDir $script:DocRepo)
    }

    It 'pwsh -c bin/doc.ps1 find -CaseSensitive:false — PowerShell дає $args `-CaseSensitive:` і `false`, обгортка склеює' {
        $cmd = "& '$((Join-Path $script:DocRoot 'bin/doc.ps1').Replace("'", "''"))' find -CaseSensitive:false; exit `$LASTEXITCODE"
        Assert-KitCodeFalse (Invoke-KitExe -Exe (Get-Command pwsh).Source -Arguments @('-NoProfile', '-Command', $cmd) -WorkDir $script:DocRepo)
    }
}

Describe 'Закомічений бінарник = джерело' {
    BeforeAll {
        # Рядки прихованої підкоманди: `embedded <hex>` і `computed <hex> <файлів>`.
        function script:Get-KitFingerprint([string]$Exe, [string]$Crate) {
            $r = Invoke-KitExe -Exe $Exe -Arguments @('source-fingerprint', $Crate)
            $e = @($r.Out | Where-Object { $_ -like 'embedded *' })
            $c = @($r.Out | Where-Object { $_ -like 'computed *' })
            [pscustomobject]@{
                ExitCode = $r.ExitCode
                Embedded = if ($e.Count) { ($e[0] -split ' ')[1] } else { '' }
                Computed = if ($c.Count) { ($c[0] -split ' ')[1] } else { '' }
                Files    = if ($c.Count) { [int]($c[0] -split ' ')[2] } else { 0 }
                Raw      = ($r.Out + $r.Err) -join "`n"
            }
        }
        function script:Assert-KitFingerprintMatches($f) {
            $f.ExitCode | Should -Be 0 -Because $f.Raw
            $f.Embedded | Should -Match '^[0-9a-f]{16}$' -Because $f.Raw
            $f.Computed | Should -Match '^[0-9a-f]{16}$' -Because $f.Raw
            $f.Files | Should -BeGreaterThan 0 -Because $f.Raw
            $f.Computed | Should -Be $f.Embedded -Because "bin/kit.exe зібрано не з цих джерел rust/ — перезберіть: pwsh -NoProfile -File tools/build-kit-exe.ps1 (машина з MSVC) або візьміть артефакт workflow kit-exe`n$($f.Raw)"
        }
    }

    It 'робоче дерево: вбудований відбиток = обчислений з rust/' {
        Assert-KitFingerprintMatches (Get-KitFingerprint $script:KitExe (Join-Path $script:KitRepo 'rust'))
    }

    It 'індекс: bin/kit.exe і rust/ з індексу git дають той самий відбиток' {
        $prefix = Join-Path $TestDrive 'index'
        $paths = @(git -C $script:KitRepo ls-files -- rust bin/kit.exe)
        $paths | Should -Contain 'bin/kit.exe'
        # Байти з індексу пише сам git (без конвеєра PowerShell); репозиторій не змінюється.
        git -C $script:KitRepo checkout-index "--prefix=$($prefix.Replace('\', '/'))/" -- @paths
        $LASTEXITCODE | Should -Be 0
        Assert-KitFingerprintMatches (Get-KitFingerprint (Join-Path $prefix 'bin/kit.exe') (Join-Path $prefix 'rust'))
    }

    It 'контроль: мутація класу <Class> дає інший відбиток' -ForEach @(
        @{ Class = 'src/*.rs'; Rel = 'src/main.rs' }
        @{ Class = 'Cargo.lock'; Rel = 'Cargo.lock' }
        @{ Class = 'новий файл'; Rel = 'src/новий.rs' }
        @{ Class = '.cargo/'; Rel = '.cargo/config.toml' }
    ) {
        $crate = Join-Path $TestDrive "crate-$([guid]::NewGuid())"
        New-Item -ItemType Directory -Path $crate -Force | Out-Null
        Get-ChildItem -LiteralPath (Join-Path $script:KitRepo 'rust') -Force |
            Where-Object Name -ne 'target' | Copy-Item -Destination $crate -Recurse
        $before = Get-KitFingerprint $script:KitExe $crate
        $before.Computed | Should -Match '^[0-9a-f]{16}$' -Because $before.Raw
        $file = Join-Path $crate $Rel
        New-Item -ItemType Directory -Path (Split-Path $file) -Force | Out-Null
        [System.IO.File]::AppendAllText($file, "`n# мутація`n")
        $after = Get-KitFingerprint $script:KitExe $crate
        $after.Computed | Should -Match '^[0-9a-f]{16}$' -Because $after.Raw
        $after.Computed | Should -Not -Be $before.Computed
    }

    It 'контроль: копія rust/, де всі текстові файли переписано в CRLF, дає той самий відбиток (autocrlf клона не ламає запобіжник)' {
        $crate = Join-Path $TestDrive "crate-crlf-$([guid]::NewGuid())"
        New-Item -ItemType Directory -Path $crate -Force | Out-Null
        Get-ChildItem -LiteralPath (Join-Path $script:KitRepo 'rust') -Force |
            Where-Object Name -ne 'target' | Copy-Item -Destination $crate -Recurse
        $before = Get-KitFingerprint $script:KitExe $crate
        $before.Computed | Should -Match '^[0-9a-f]{16}$' -Because $before.Raw
        $rewritten = 0
        foreach ($f in Get-ChildItem -LiteralPath $crate -Recurse -File -Force | Where-Object Extension -In '.rs', '.toml', '.lock') {
            $text = [System.IO.File]::ReadAllText($f.FullName)
            $crlf = $text -replace "`r?`n", "`r`n"
            if ($crlf -ne $text) { $rewritten++ }
            [System.IO.File]::WriteAllText($f.FullName, $crlf, [System.Text.UTF8Encoding]::new($false))
        }
        # Контроль вміє впасти: якщо нічого не переписано (у дереві вже CRLF чи файлів нема), тест нічого не доводить.
        $rewritten | Should -BeGreaterThan 0 -Because 'жодного файла rust/ не переписано в CRLF — контроль порожній'
        $after = Get-KitFingerprint $script:KitExe $crate
        $after.Computed | Should -Be $before.Computed -Because "CRLF-копія rust/ дала інший відбиток: запобіжник «бінарник = джерело» залежить від autocrlf`n$($after.Raw)"
    }
}

Describe 'Закомічений бінарник — збірка поставки' {
    # Збірка поставки = лінкер MSVC link.exe (заголовок Rich) + ресурс версії з rust/res. Збірку rust-lld/xwin
    # і голий cargo build Defender видаляв (docs/research/2026-11-21-defender-kit-exe.md). Перевірка — та сама
    # функція, якою tools/build-kit-exe.ps1 перевіряє власний результат перед записом у bin/.
    BeforeAll {
        $script:BuildScript = Join-Path $script:KitRepo 'tools/build-kit-exe.ps1'
        # Скрипт пише UTF-8; читаємо його вивід як UTF-8 і поза Run-Tests.ps1 (консоль cp866 не ламає шаблон).
        function script:Invoke-ShipCheck([string]$Path) {
            $saved = [Console]::OutputEncoding
            [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
            try {
                $out = & pwsh -NoProfile -File $script:BuildScript -Verify $Path 2>&1
                $code = $LASTEXITCODE
            } finally { [Console]::OutputEncoding = $saved }
            [pscustomobject]@{ ExitCode = $code; Text = ($out | ForEach-Object { "$_" }) -join "`n" }
        }
    }

    It 'робоче дерево й індекс: bin/kit.exe — збірка поставки' {
        $prefix = Join-Path $TestDrive 'ship-index'
        git -C $script:KitRepo checkout-index "--prefix=$($prefix.Replace('\', '/'))/" -- bin/kit.exe
        $LASTEXITCODE | Should -Be 0
        foreach ($exe in $script:KitExe, (Join-Path $prefix 'bin/kit.exe')) {
            $r = Invoke-ShipCheck $exe
            $r.ExitCode | Should -Be 0 -Because "$exe не збірка поставки — перезберіть: pwsh -NoProfile -File tools/build-kit-exe.ps1 (машина з MSVC) або візьміть артефакт workflow kit-exe`n$($r.Text)"
        }
    }

    It 'контроль: копія bin/kit.exe без заголовка Rich (як збірка rust-lld) — код 1 з причиною' {
        $b = [System.IO.File]::ReadAllBytes($script:KitExe)
        $pe = [BitConverter]::ToInt32($b, 0x3C)
        $at = -1
        for ($i = 0x40; $i -le $pe - 8; $i += 4) { if ([System.Text.Encoding]::ASCII.GetString($b, $i, 4) -eq 'Rich') { $at = $i; break } }
        $at | Should -BeGreaterThan 0 -Because 'у bin/kit.exe немає «Rich» — контроль порожній'
        $b[$at] = 0
        $copy = Join-Path $TestDrive 'no-rich.exe'
        [System.IO.File]::WriteAllBytes($copy, $b)
        $r = Invoke-ShipCheck $copy
        $r.ExitCode | Should -Be 1 -Because $r.Text
        $r.Text | Should -Match '^build-kit-exe: ERROR .*заголовка Rich'
    }

    It 'контроль: PE від MSVC без ресурсу версії kit (whoami.exe) — код 1 з причиною' {
        $r = Invoke-ShipCheck (Join-Path $env:SystemRoot 'System32/whoami.exe')
        $r.ExitCode | Should -Be 1 -Because $r.Text
        $r.Text | Should -Match '^build-kit-exe: ERROR .*ресурсу версії'
    }
}
