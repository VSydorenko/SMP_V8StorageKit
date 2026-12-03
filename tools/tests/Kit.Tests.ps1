#Requires -Version 7
Describe 'kit.ps1 — диспетчер команд процесу' {
    # Диспетчер виконує лише команди процесу (tools/commands/process-commands.txt): усі команди сховища виконує
    # kit.exe (Rust), і до диспетчера вони не доходять.
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        function script:Invoke-Kit {
            param([string[]]$Arguments)
            $out = & pwsh -NoProfile -File $script:Kit @Arguments 2>&1 | Out-String
            [pscustomobject]@{ ExitCode = $LASTEXITCODE; Output = $out }
        }
        $script:Repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'repo')
    }

    # Один контракт кодів (ADR-0014, tools/lib/KitCli.psm1): 0 — виконано; 1 — зупинка; 2 — помилка виклику
    # (невідома команда, розбір аргументів); 3 — не перевірено; 4 — виконано, є наступний крок.
    # Помилка — `<команда>: ERROR …` у stderr.
    It 'без команди — помилка виклику з переліком доступних, код 2' {
        $r = Invoke-Kit @()
        $r.ExitCode | Should -Be 2
        $r.Output | Should -BeLike '*команду не вказано; доступні: codex-audit*'
    }

    It 'невідома команда — помилка виклику з переліком доступних, код 2' {
        $r = Invoke-Kit @('frobnicate', '-RepoRoot', $script:Repo)
        $r.ExitCode | Should -Be 2
        $r.Output | Should -BeLike "*'frobnicate'*доступні: codex-audit*"
    }

    It 'команда сховища (sync) диспетчеру не належить — помилка виклику, код 2; її виконує kit.exe' {
        $r = Invoke-Kit @('sync', '-RepoRoot', $script:Repo)
        $r.ExitCode | Should -Be 2
        $r.Output | Should -BeLike "*невідома команда 'sync'*"
    }

    It 'KIT_ARGV, що не є JSON-масивом рядків, — помилка виклику, код 2' {
        $env:KIT_ARGV = '{"не":"масив"}'
        try { $r = Invoke-Kit @() } finally { Remove-Item Env:KIT_ARGV -ErrorAction SilentlyContinue }
        $r.ExitCode | Should -Be 2
        $r.Output | Should -BeLike '*KIT_ARGV не розібрано*'
    }

    It 'sync: -ForVersion і -SkipVersion — числові параметри kit.exe, а не прапорці: без значення код 2' {
        # sync виконує kit.exe (2.0.38): тип параметра доводить поведінка справжньої команди, а не оголошення
        # в Invoke-KitSync. Прапорець не вимагав би значення, а значення-не-число пройшло б тихо.
        $exe = Get-KitExe -Kit $script:Kit
        $out = & $exe sync -RepoRoot $script:Repo -ForVersion 2>&1 | Out-String
        $LASTEXITCODE | Should -Be 2
        $out | Should -BeLike '*-ForVersion потребує значення*'
    }

    It 'sync -SkipVersion abc — помилка перетворення в ціле число, код 2, не тиха конверсія' {
        $exe = Get-KitExe -Kit $script:Kit
        $out = & $exe sync -RepoRoot $script:Repo -SkipVersion abc 2>&1 | Out-String
        $LASTEXITCODE | Should -Be 2
        $out | Should -BeLike '*sync: ERROR -SkipVersion*не є цілим числом*'
    }

    It 'жодна команда не оголошує параметра, якого не вживає' {
        # Клас дефектів, знайдений на живому прогоні (SimplyConnect, 2026-09-15): provision
        # оголошував -Source і мовчки його ігнорував, тож звуження не відбувалось, а помилки
        # не було — створювались бази агента для ВСІХ воркспейсів. Те саме мав install-hooks
        # (-Workspace і -Source). Причина структурна: kit.ps1 клав Source/Workspace у splat
        # для кожної команди, тож команда мусила оголосити параметр, навіть якщо не вживає.
        # Текстовий grep тут не годиться (згадка в коментарі рахувалась би за використання) —
        # тому AST: шукаємо використання змінної в тілі функції ПОЗА param-блоком.
        $commandsDir = Join-Path (Split-Path $script:Kit -Parent) 'commands'
        $bad = [System.Collections.Generic.List[string]]::new()
        foreach ($file in Get-ChildItem -LiteralPath $commandsDir -Filter '*.psm1') {
            $ast = [System.Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref]$null, [ref]$null)
            $funcs = $ast.FindAll({
                param($n)
                $n -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -like 'Invoke-Kit*'
            }, $true)
            foreach ($fn in $funcs) {
                $paramBlock = $fn.Body.ParamBlock
                if (-not $paramBlock) { continue }
                $paramEnd = $paramBlock.Extent.EndOffset
                foreach ($p in $paramBlock.Parameters) {
                    $name = $p.Name.VariablePath.UserPath
                    $uses = $fn.Body.FindAll({
                        param($n)
                        $n -is [System.Management.Automation.Language.VariableExpressionAst] -and
                        $n.VariablePath.UserPath -eq $name -and
                        $n.Extent.StartOffset -gt $paramEnd
                    }, $true)
                    if (@($uses).Count -eq 0) {
                        $bad.Add("$($file.Name): $($fn.Name) оголошує -$name і жодного разу не читає")
                    }
                }
            }
        }
        ($bad -join "`n") | Should -BeNullOrEmpty
    }
}

Describe 'Copy-KitTools — повнота пісочниці' {
    # Чому цей Describe існує. Тести запускають kit ПІДПРОЦЕСОМ із копії дерева, яку робить
    # Copy-KitTools, а та копіює фіксований перелік тек. Перелік уже двічі відставав від коду,
    # і обидва рази наслідок був той самий і найгірший з можливих: тест зеленів НЕ З ТІЄЇ
    # ПРИЧИНИ. tools/assets (стаб розширення) і templates/settings.json свого часу ловили
    # живим прогоном.
    # Тут ми не перелічуємо теки вдруге (це була б копія формули, яку follow-ups §4 називає
    # дефектом), а перевіряємо ВЛАСТИВІСТЬ: kit у пісочниці робить те саме, що вдома.
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:SandboxKit = Copy-KitTools -Root (Join-Path $TestDrive 'completeness')
        $script:Repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'repo') -WithHooks -WithGitattributes -WithGitignore
    }

    It 'check у пісочниці не падає на відсутньому файлі плагіна' {
        $out = & (Get-KitExe -Kit $script:SandboxKit) check -RepoRoot $script:Repo -InstalledPluginsPath (New-KitFakeUnicaRegistry) -RunnerPath (Join-Path $PSScriptRoot 'fixtures/runner/v8-runner.cmd') 2>&1 | Out-String
        $code = $LASTEXITCODE
        # Клас «щось не скопіювали» має власний почерк: .NET кидає саме такими фразами,
        # і жодна штатна зупинка kit так не звучить.
        $out | Should -Not -Match 'Cannot find path|не вдалося знайти шлях|ItemNotFoundException|FileNotFoundException'
        $code | Should -Be 0 -Because "у справному репозиторії check має завершитись нулем; вивід:`n$out"
    }
}

Describe 'Контракт кодів — кожен код справжньою командою підпроцесом' {
    # Код береться з $LASTEXITCODE підпроцесу справжнього tools/kit.ps1, у множину йде СПОСТЕРЕЖЕНИЙ
    # код, не очікуваний: випадок, що свідомо віддає інший код, червонить останнє твердження.
    BeforeAll {
        . (Join-Path $PSScriptRoot 'fixtures/SessionCheckSetup.ps1')
        $script:Seen = [System.Collections.Generic.HashSet[int]]::new()
        $script:Plain = Join-Path $TestDrive 'codes-plain'
        New-Item -ItemType Directory -Path $script:Plain -Force | Out-Null
        $script:NoProfile = Join-Path $TestDrive 'codes-no-profile'
        New-Item -ItemType Directory -Path $script:NoProfile -Force | Out-Null
        git -C $script:NoProfile init -q 2>$null
        $script:Good = New-KitFakeRepo -Root (Join-Path $TestDrive 'codes-good') -WithHooks -WithGitattributes -WithGitignore
        $s = New-FakeStorage -Name 'codes-unmerged' -ObjectsWrite $script:Old -DbWrite $script:Old
        $script:Unmerged = New-Repo -Name 'codes-unmerged-repo' -StoragePath $s -MirrorDate $script:New
        $script:Machine = @('-InstalledPluginsPath', (New-KitFakeUnicaRegistry), '-RunnerPath', (Join-Path $PSScriptRoot 'fixtures/runner/v8-runner.cmd'))

        function script:Invoke-CodeContract {
            param([string]$Cwd, [string[]]$Arguments)
            $errFile = Join-Path $TestDrive "codes-err-$([guid]::NewGuid()).txt"
            Push-Location $Cwd
            try {
                # check, session-check, pr-gate і sync виконує kit.exe сам, решту — диспетчер.
                if ($Arguments[0] -in 'check', 'session-check', 'pr-gate', 'sync') { $out = & (Get-KitExe -Kit $script:Kit) @Arguments 2>$errFile }
                else { $out = & pwsh -NoProfile -File $script:Kit @Arguments 2>$errFile }
                $code = $LASTEXITCODE
            }
            finally { Pop-Location }
            [pscustomobject]@{
                ExitCode = $code
                Out      = (@($out | ForEach-Object { [string]$_ }) -join "`n")
                Err      = @(Get-Content -LiteralPath $errFile -Encoding UTF8 -ErrorAction SilentlyContinue)
            }
        }
    }

    It 'код <Code>: <Case>' -ForEach @(
        @{ Code = 0; Case = 'check справного репозиторію'; Cwd = 'Good'; Run = { @('check', '-RepoRoot', $script:Good) + $script:Machine } }
        @{ Code = 1; Case = 'sync поза git-репозиторієм — зупинка префлайту'; Cwd = 'Plain'; ErrLike = 'sync: ERROR *'; Run = { @('sync', '-RepoRoot', $script:Plain) } }
        @{ Code = 2; Case = 'check з невідомим параметром — помилка виклику'; Cwd = 'Good'; ErrLike = 'check: ERROR *-Bogus*'; Run = { @('check', '-RepoRoot', $script:Good, '-Bogus', '1') } }
        @{ Code = 3; Case = 'pr-gate start без workspace.mode у профілі — не перевірено'; Cwd = 'NoProfile'; ErrLike = 'pr-gate: ERROR *workspace.mode*'; Run = { @('pr-gate', 'start', 'x') } }
        @{ Code = 4; Case = 'session-check: дзеркало не злите в main — є наступний крок'; Cwd = 'Unmerged'; Run = { @('session-check', '-RepoRoot', $script:Unmerged) + $script:Machine } }
    ) {
        $r = Invoke-CodeContract -Cwd (Get-Variable -Name $Cwd -Scope Script -ValueOnly) -Arguments (& $Run)
        [void]$script:Seen.Add($r.ExitCode)
        $r.ExitCode | Should -Be $Code -Because "$($r.Out)`n$($r.Err -join "`n")"
        if ($ErrLike) { $r.Err[0] | Should -BeLike $ErrLike }
    }

    It 'множина перевірених кодів = {0,1,2,3,4}' {
        (@($script:Seen) | Sort-Object) -join ',' | Should -Be '0,1,2,3,4'
    }
}
