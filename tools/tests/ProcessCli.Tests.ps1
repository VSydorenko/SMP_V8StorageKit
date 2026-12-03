#Requires -Version 7
# Контракт команд процесу (оригінал — agent-kit 0.9.1 tests/cli.test.mjs): коди 0–4 (ADR-0014), перший рядок
# stderr `<команда>: ERROR …`, обгортки bin/<команда> (bash) і bin/<команда>.ps1 кличуть bin/kit.exe і доносять
# токени цілими.
Describe 'Команди процесу — контракт виходу й аргументів' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        $script:Bash = Get-KitBashPath
        $script:KitRoot = Split-Path (Split-Path $script:Kit -Parent) -Parent

        $script:Repo = Join-Path $TestDrive 'repo'
        New-Item -ItemType Directory -Path $script:Repo -Force | Out-Null
        git -C $script:Repo init -q 2>$null
        Set-Content -LiteralPath (Join-Path $script:Repo 'q.md') -Value 'Q' -Encoding utf8NoBOM
        $script:Xdg = Join-Path $TestDrive 'xdg'   # машинний шар профілю порожній
        New-Item -ItemType Directory -Path $script:Xdg -Force | Out-Null

        # Окремий stderr: контракт стосується саме ПЕРШОГО рядка stderr.
        function script:Invoke-Process {
            param([ValidateSet('bash', 'ps1')][string]$Via, [string]$Command, [string[]]$Arguments = @())
            $errFile = Join-Path $TestDrive "err-$([guid]::NewGuid()).txt"
            $saved = $env:XDG_CONFIG_HOME
            $env:XDG_CONFIG_HOME = $script:Xdg
            Push-Location $script:Repo
            try {
                [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
                $out = if ($Via -eq 'bash') { & $script:Bash (Join-Path $script:KitRoot "bin/$Command") @Arguments 2>$errFile }
                       else { & (Join-Path $script:KitRoot "bin/$Command.ps1") @Arguments 2>$errFile }
                $code = $LASTEXITCODE
            } finally { Pop-Location; $env:XDG_CONFIG_HOME = $saved }
            [pscustomobject]@{
                ExitCode = $code
                Out      = @($out | ForEach-Object { [string]$_ })
                Err      = @(Get-Content -LiteralPath $errFile -Encoding UTF8 -ErrorAction SilentlyContinue)
            }
        }
    }

    It 'обидві обгортки доносять до команди токени цілими: -Help друкує usage команди (<Via>)' -ForEach @(@{ Via = 'bash' }, @{ Via = 'ps1' }) {
        $r = Invoke-Process -Via $Via -Command 'codex-audit' -Arguments @('-Help')
        $r.ExitCode | Should -Be 0 -Because ($r.Err -join "`n")
        $r.Out | Should -Contain 'codex-audit review (-Commit <sha> | -Base <branch> | -Uncommitted) [-Out <file>]'
    }

    It 'невідомий параметр і форма --name — код 2, перший рядок stderr «<Command>: ERROR» (<Command> <Bad>)' -ForEach @(
        @{ Command = 'codex-audit'; Bad = '-Nope' }, @{ Command = 'codex-audit'; Bad = '--prompt' },
        @{ Command = 'sdd'; Bad = '-Nope' }, @{ Command = 'review-pack'; Bad = '-Nope' }
    ) {
        $r = Invoke-Process -Via 'bash' -Command $Command -Arguments @($Bad, 'v')
        $r.ExitCode | Should -Be 2
        $r.Err[0] | Should -BeLike "${Command}: ERROR *"
    }

    It 'відсутнє поле профілю — код 3 (не перевірено) з назвою поля, не зелений' {
        $r = Invoke-Process -Via 'bash' -Command 'codex-audit' -Arguments @('-Prompt', 'q.md')
        $r.ExitCode | Should -Be 3
        $r.Err[0] | Should -BeLike 'codex-audit: ERROR *codex.model*'
    }

    It 'той самий виклик із полями профілю — інша зупинка (контроль, що код 3 вище дає саме відсутність поля)' {
        $dir = Join-Path $script:Repo '.agents'
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        $bin = Join-Path $TestDrive 'нема/codex.exe'
        $profile = @{ codex = @{ model = 'm'; reasoningEffort = 'low'; bin = $bin } } | ConvertTo-Json -Depth 3
        Set-Content -LiteralPath (Join-Path $dir 'kit.profile.json') -Value $profile -Encoding UTF8
        $saved = $env:TEMP, $env:TMP
        $env:TEMP = $env:TMP = Join-Path $TestDrive 'tmp-control'
        New-Item -ItemType Directory -Path $env:TEMP -Force | Out-Null
        try {
            $r = Invoke-Process -Via 'bash' -Command 'codex-audit' -Arguments @('-Prompt', 'q.md')
        } finally {
            $env:TEMP, $env:TMP = $saved
            Remove-Item -LiteralPath (Join-Path $dir 'kit.profile.json')
        }
        $r.ExitCode | Should -Be 3
        $r.Err[0] | Should -BeLike 'codex-audit: ERROR *cannot start*'
        $r.Err[0] | Should -Not -BeLike '*codex.model*'
    }
}
