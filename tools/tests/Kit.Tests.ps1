#Requires -Version 7
Describe 'kit.exe — вибір команди за іменем' {
    # Усі команди виконує kit.exe (Rust); PowerShell-диспетчера немає (#268).
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        $script:Repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'repo')
    }

    # Один контракт кодів (ADR-0014): 0 — виконано; 1 — зупинка; 2 — помилка виклику
    # (невідома команда, розбір аргументів); 3 — не перевірено; 4 — виконано, є наступний крок.
    # Помилка — `<команда>: ERROR …` у stderr.
    It 'без команди — помилка виклику, код 2' {
        $r = Invoke-KitCommand -Kit $script:Kit
        $r.ExitCode | Should -Be 2
        $r.Output | Should -BeLike '*kit: ERROR команду не вказано*'
    }

    It 'невідома команда — помилка виклику з переліком доступних, код 2' {
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'frobnicate' -Repo $script:Repo
        $r.ExitCode | Should -Be 2
        $r.Output | Should -BeLike "*kit: ERROR невідома команда 'frobnicate'; доступні: *"
        foreach ($name in 'check', 'codex-audit', 'sync', 'sdd') { $r.Output | Should -BeLike "*$name*" }
    }

    It 'sync: -SkipVersion — числовий параметр, а не прапорець: без значення код 2' {
        # Тип параметра доводить поведінка справжньої команди, а не оголошення. Прапорець не вимагав би
        # значення, а значення-не-число пройшло б тихо. (-ForVersion прибрано разом із -DumpPlatform, #284.)
        $exe = Get-KitExe -Kit $script:Kit
        $out = & $exe sync -RepoRoot $script:Repo -SkipVersion 2>&1 | Out-String
        $LASTEXITCODE | Should -Be 2
        $out | Should -BeLike '*-SkipVersion потребує значення*'
    }

    It 'sync -SkipVersion abc — помилка перетворення в ціле число, код 2, не тиха конверсія' {
        $exe = Get-KitExe -Kit $script:Kit
        $out = & $exe sync -RepoRoot $script:Repo -SkipVersion abc 2>&1 | Out-String
        $LASTEXITCODE | Should -Be 2
        $out | Should -BeLike '*sync: ERROR -SkipVersion*не є цілим числом*'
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
    # Код береться з $LASTEXITCODE підпроцесу справжнього bin/kit.exe, у множину йде СПОСТЕРЕЖЕНИЙ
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
                $out = & (Get-KitExe -Kit $script:Kit) @Arguments 2>$errFile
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
