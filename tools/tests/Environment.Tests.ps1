#Requires -Version 7
BeforeAll {
    $script:CheckScript = Join-Path $PSScriptRoot '../check-environment.ps1' | Convert-Path
    # Перевірки середовища виконує kit.exe env (Rust, #254); check-environment.ps1 — тонка обгортка над ним.
    $script:KitExe = Join-Path $PSScriptRoot '../../bin/kit.exe' | Convert-Path

    function script:New-Registry {
        param(
            [Parameter(Mandatory)][string]$Path,
            [Parameter(Mandatory)][hashtable]$Plugins
        )
        [pscustomobject]@{ version = 2; plugins = $Plugins } |
            ConvertTo-Json -Depth 8 |
            Set-Content -LiteralPath $Path -Encoding UTF8
    }
}

Describe 'check-environment.ps1: Уніка й раннер — обов''язкова частина конвеєра' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:FakeRunner = (Resolve-Path "$PSScriptRoot/fixtures/runner/v8-runner.cmd").Path
        function script:Invoke-EnvCheck {
            param([string]$Registry, [string]$Runner)
            $a = @('env', '-InstalledPluginsPath', $Registry)
            if ($Runner) { $a += @('-RunnerPath', $Runner) }
            # Кодування виводу дочірнього процесу — властивість консолі воркера, а не тесту (його виставляють сусідні файли
            # в тому ж воркері): без явного UTF-8 кирилиця могла прийти OEM-кодуванням, і -BeLike на ній мовчки не збігався.
            $prevEnc = [Console]::OutputEncoding
            try {
                [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
                $out = & $script:KitExe @a 2>&1 | Out-String
                $code = $LASTEXITCODE
            } finally { [Console]::OutputEncoding = $prevEnc }
            [pscustomobject]@{ ExitCode = $code; Output = $out }
        }
    }

    It 'Уніки немає — блокер: код 1, у категорії «Конвеєр», рецепт встановлення, kit dump згадано винятком' {
        $reg = Join-Path $TestDrive 'none.json'
        script:New-Registry -Path $reg -Plugins @{}
        $r = Invoke-EnvCheck -Registry $reg -Runner $script:FakeRunner
        $r.ExitCode | Should -Be 1 -Because $r.Output
        $r.Output | Should -BeLike '*[[]-] Плагін unica 0.16*'
        $r.Output | Should -BeLike '*claude plugin install unica@unica*'
        $r.Output | Should -BeLike '*kit dump працює й без Уніки*'
        $r.Output | Should -Not -BeLike '*Попередження (коду виходу не змінюють)*Плагін unica*'
    }

    It 'Уніка 0.15.2 стоїть — блокер, радить оновити, а не встановлювати' {
        $reg = New-KitFakeUnicaRegistry -Version '0.15.2'
        $r = Invoke-EnvCheck -Registry $reg -Runner $script:FakeRunner
        $r.ExitCode | Should -Be 1 -Because $r.Output
        $r.Output | Should -BeLike '*claude plugin update unica@unica*'
        $r.Output | Should -Not -BeLike '*claude plugin install unica@unica*'
    }

    It 'Уніка 0.16.0 і фальшивий раннер 0.18.1 — обидва рядки [+]; Уніка 0.17.0 лишається не блокером (warn)' {
        $r = Invoke-EnvCheck -Registry (New-KitFakeUnicaRegistry -Version '0.16.0') -Runner $script:FakeRunner
        $r.Output | Should -BeLike '*[[]+] Плагін unica 0.16*'
        $r.Output | Should -BeLike '*[[]+] Раннер v8-runner 0.18 — Раннер v8-runner 0.18.1.*'
        $r2 = Invoke-EnvCheck -Registry (New-KitFakeUnicaRegistry -Version '0.17.0') -Runner $script:FakeRunner
        $r2.Output | Should -BeLike '*[[]+] Плагін unica 0.16*0.17.0*новіший*'
    }

    It 'раннера немає (-RunnerPath на неіснуючий файл) — блокер [-] Раннер' {
        $r = Invoke-EnvCheck -Registry (New-KitFakeUnicaRegistry -Version '0.16.0') -Runner (Join-Path $TestDrive 'немає-раннера.exe')
        $r.ExitCode | Should -Be 1 -Because $r.Output
        $r.Output | Should -BeLike '*[[]-] Раннер v8-runner 0.18*Раннер не знайдено*'
    }
}

Describe 'check-environment.ps1: Уніка зі scope project цього репозиторію' {
    BeforeAll {
        $script:RunInDir = {
            param([string]$Dir, [string]$Registry)
            $psi = [System.Diagnostics.ProcessStartInfo]::new($script:KitExe)
            foreach ($t in @('env', '-InstalledPluginsPath', $Registry)) { $psi.ArgumentList.Add($t) }
            $psi.WorkingDirectory = $Dir
            $psi.UseShellExecute = $false
            $psi.RedirectStandardOutput = $true
            $psi.RedirectStandardError = $true
            $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
            $p = [System.Diagnostics.Process]::Start($psi)
            $err = $p.StandardError.ReadToEndAsync()
            $out = $p.StandardOutput.ReadToEnd()
            $p.WaitForExit()
            $out
        }
        $script:Repo = Join-Path $TestDrive 'repo-env'
        $script:Outside = Join-Path $TestDrive 'outside-env'
        New-Item -ItemType Directory -Path $script:Repo, $script:Outside | Out-Null
        & git -C $script:Repo init -q
        $install = Join-Path $TestDrive 'unica-project-install'
        New-Item -ItemType Directory -Path $install | Out-Null
        $script:Reg = Join-Path $TestDrive 'project-scope.json'
        $topLevel = (& git -C $script:Repo rev-parse --show-toplevel).Trim()
        script:New-Registry -Path $script:Reg -Plugins @{
            'unica@unica' = @(@{ scope = 'project'; projectPath = $topLevel; version = '0.16.0'; installPath = $install })
        }
    }

    It 'робоча тека в репозиторії — запис project знайдено: [+]' {
        $out = & $script:RunInDir $script:Repo $script:Reg
        $out | Should -BeLike '*[[]+] Плагін unica 0.16*' -Because $out
    }

    It 'контроль: робоча тека поза репозиторієм — той самий реєстр дає [-]' {
        $out = & $script:RunInDir $script:Outside $script:Reg
        $out | Should -BeLike '*[[]-] Плагін unica 0.16*' -Because $out
    }
}

Describe 'kit env: платформа, git, Pester, інструменти процесу, обгортка' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:FakeRunner2 = (Resolve-Path "$PSScriptRoot/fixtures/runner/v8-runner.cmd").Path
        function script:Invoke-Env {
            param([string[]]$More = @())
            $a = @('env', '-InstalledPluginsPath', (New-KitFakeUnicaRegistry -Version '0.16.0'), '-RunnerPath', $script:FakeRunner2) + $More
            $prevEnc = [Console]::OutputEncoding
            try {
                [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
                $out = & $script:KitExe @a 2>&1 | Out-String
                $code = $LASTEXITCODE
            } finally { [Console]::OutputEncoding = $prevEnc }
            [pscustomobject]@{ ExitCode = $code; Output = $out }
        }
    }

    It 'платформа: корінь із 8.3.27.x — [+] зі шляхом' {
        $root = Join-Path $TestDrive 'plat-ok'
        $exe = Join-Path $root '8.3.27.1644/bin/1cv8.exe'
        New-Item -ItemType Directory -Path (Split-Path $exe) -Force | Out-Null
        Set-Content -LiteralPath $exe -Value 'x'
        $r = Invoke-Env -More @('-PlatformRoot', $root)
        $r.Output | Should -BeLike '*[[]+] Платформа 1С 8.3.27.x — *1cv8.exe*' -Because $r.Output
    }

    It 'платформи немає — блокер [-] у категорії «Конвеєр», код 1, жодного рядка про powershell-yaml' {
        $r = Invoke-Env -More @('-PlatformRoot', (Join-Path $TestDrive 'plat-none'))
        $r.ExitCode | Should -Be 1 -Because $r.Output
        $r.Output | Should -BeLike '*[[]-] Платформа 1С 8.3.27.x — Платформу 1С гілки 8.3.27.x не знайдено*'
        $r.Output | Should -BeLike '*Конвеєр запустити не вийде: не виконано*'
        $r.Output | Should -Not -BeLike '*powershell-yaml*'
    }

    It 'три категорії у звіті; git ≥ 2.38 і Pester 5+ на цій машині — [+]; gh і Node — у «Процес»' {
        $r = Invoke-Env -More @('-PlatformRoot', (Join-Path $TestDrive 'plat-none'))
        $r.Output | Should -BeLike '*Середовище v8storagekit*Конвеєр:*Процес:*Розробка kit:*' -Because $r.Output
        $r.Output | Should -BeLike '*[[]+] PowerShell 7+ — *' -Because $r.Output
        $r.Output | Should -BeLike '*[[]+] git ≥ 2.38 — git version*' -Because $r.Output
        $r.Output | Should -BeLike '*[[]+] Pester 5+ — версія *' -Because $r.Output
        $r.Output | Should -BeLike '*Процес:*gh (GitHub CLI) — *Node 22+ — *Розробка kit:*' -Because $r.Output
    }

    It 'обгортка check-environment.ps1 віддає вивід kit.exe env' {
        $r = & pwsh -NoProfile -File $script:CheckScript -InstalledPluginsPath (New-KitFakeUnicaRegistry -Version '0.16.0') -RunnerPath $script:FakeRunner2 2>&1 | Out-String
        $LASTEXITCODE | Should -BeIn @(0, 1) -Because $r
        $r | Should -BeLike '*Середовище v8storagekit*Конвеєр:*' -Because $r
        $r | Should -BeLike '*[[]+] Плагін unica 0.16*' -Because $r
    }
}
