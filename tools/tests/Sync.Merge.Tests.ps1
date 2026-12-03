#Requires -Version 7
Describe 'kit sync — злиття в головну гілку: гейт -Apply і провал злиття (фальшива платформа)' {
    # Гілка "немає нових версій" і гілка ExitCode=2 (провал злиття) колись не мали жодного тесту — саме тому
    # дефект підказки ("Повторити злиття: kit sync -Source <key> -MergeMain" без -Apply) не спіймався.
    # kit sync виконує kit.exe підпроцесом (Invoke-KitSyncCli); платформа й раннер — фальшиві процеси (див. Sync.Order.Tests.ps1):
    # версії й файли їх вивантаження — у сценарії фальшивої платформи, раннер — -RunnerPath, «платформа не мала
    # викликатись» — відсутність у журналі платформи будь-чого, крім звіту. Злиття в main — справжнє: його наслідок видно в git
    # (предок, вершина гілки), а не в журналі виклику.
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force

        # Бібліотеки сховища — лише для передумов тестів (стан гілок), сама команда — kit.exe.
        $libDir = (Resolve-Path "$PSScriptRoot/../lib").Path
        $order = Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8 |
            ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') }
        foreach ($name in $order) { Import-Module (Join-Path $libDir "$name.psm1") -Force }
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        $script:Runner = Get-KitFakeRunnerPath

        # Версія сховища для сценарію: вивантаження — Configuration.xml.
        function script:New-StorageVersion {
            param([int]$Version, [string]$Comment = 'версія')
            @{ version = $Version; user = 'gitbot'; date = '01.01.2026'; time = '09:00:00'; comment = $Comment
               files = @{ 'Configuration.xml' = (New-KitFakeConfigurationXml -Name 'Alpha_SMB') } }
        }
        # Репозиторій із сховищем Alpha_SMB і фальшивою платформою з версіями $Versions; $Mirror — версія, на якій уже
        # стоїть дзеркало storage/Alpha_SMB. Платформа — в $script:Platform.
        function script:New-MergeRepo {
            param([string]$Name, [object[]]$Versions = @(), [int]$Mirror = 0, [switch]$WithPassword)
            $repo = New-KitFakeRepo -Root (Join-Path $TestDrive $Name) -WithHooks -WithAgentBase -WithGitignore
            if ($WithPassword) { Set-KitFakeAgentBase -Repo $repo -Connection 'File=build/ib' -User 'agent' -Password 'pw' }
            $storageDir = Join-Path $TestDrive "$Name-storage"; New-Item -ItemType Directory -Path $storageDir -Force | Out-Null
            Set-Content -LiteralPath (Join-Path $repo 'v8storagekit.local.yaml') -Encoding UTF8 -Value (@('storages:', "  Alpha_SMB: '$storageDir'") -join "`n")
            if ($Mirror -gt 0) {
                Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
                    -FileName 'Configuration.xml' -Content (New-KitFakeConfigurationXml -Name 'Alpha_SMB') `
                    -Trailers @('Storage-Source: Alpha_SMB', "Storage-Version: $Mirror")
            }
            $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-platform") -Scenario @{ storages = @(@{ path = $storageDir; versions = @($Versions) }) }
            # Файл відповіді раннера лежить у воркспейсі всередині репозиторію: без виключення копія брудна, і справжнє злиття відмовляє.
            Add-Content -LiteralPath (Join-Path $repo '.git/info/exclude') -Value 'fake-platforms.json' -Encoding UTF8
            foreach ($ws in @((Invoke-KitPreflight -RepoRoot $repo).Workspaces)) { Set-KitFakeRunnerPlatform -WorkspaceDir $ws.FullPath -V8Path $script:Platform.Path }
            $repo
        }
        function script:Get-Ops { param([string]$Op) @(Get-KitFakePlatformCalls -Platform $script:Platform | Where-Object op -eq $Op) }
        # Платформа не кликалась ні для чого, крім звіту сховища (оновлення бази, вивантаження).
        function script:Assert-OnlyReports {
            @(Get-KitFakePlatformCalls -Platform $script:Platform | Where-Object op -ne 'Report' | ForEach-Object op) | Should -BeNullOrEmpty
        }
    }

    It 'дзеркало вже синхронне, -MergeMain БЕЗ -Apply — main не зрушив (лише -Apply дозволяє мутацію)' {
        $repo = New-MergeRepo 'no-pending-preview' -Versions @(New-StorageVersion 5 'синхронна версія') -Mirror 5
        $mainBefore = git -C $repo rev-parse main

        $result = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ MergeMain = $true }
        $result.ExitCode | Should -Be 0
        # Злиття без -Apply не відбулось: main не зрушив, дзеркало в нього не злите (до прогону — теж ні, це контроль).
        (git -C $repo rev-parse main) | Should -Be $mainBefore
        git -C $repo merge-base --is-ancestor storage/Alpha_SMB main; $LASTEXITCODE | Should -Be 1
        (Get-Ops 'Report').Count | Should -BeGreaterThan 0 -Because 'контроль: прогін справді дійшов до платформи'
        # Доказ, що платформа на цьому шляху лише читає звіт: дзеркало вже синхронне, оновлення бази й вивантаження не потрібні.
        Assert-OnlyReports
    }

    It 'дзеркало вже синхронне, -MergeMain РАЗОМ з -Apply — дзеркало злито в main' {
        $repo = New-MergeRepo 'no-pending-apply' -Versions @(New-StorageVersion 5 'синхронна версія') -Mirror 5
        $mainBefore = git -C $repo rev-parse main

        $result = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true; MergeMain = $true }
        $result.ExitCode | Should -Be 0
        # Злиття відбулось: дзеркало — предок main, і ця команда його й зробила.
        git -C $repo merge-base --is-ancestor storage/Alpha_SMB main; $LASTEXITCODE | Should -Be 0
        (git -C $repo rev-parse main) | Should -Not -Be $mainBefore
        (Get-Ops 'Report').Count | Should -BeGreaterThan 0 -Because 'контроль: прогін справді дійшов до платформи'
        Assert-OnlyReports
    }

    It '-MergeInto гілка без v8storagekit.yaml (чужа гілка) — злиття не виконується, код 4, гілка не зрушила' {
        $repo = New-MergeRepo 'merge-into-legacy' -Versions @(New-StorageVersion 5) -Mirror 5
        # Гілка без маніфесту — не та гілка, куди зливати (#15).
        git -C $repo checkout -q --orphan legacy 2>&1 | Out-Null
        git -C $repo rm -rqf . 2>&1 | Out-Null
        Set-Content -LiteralPath (Join-Path $repo 'README.md') -Value 'readme' -Encoding UTF8
        git -C $repo add README.md; git -C $repo commit -qm 'стан без маніфесту' 2>&1 | Out-Null
        git -C $repo checkout -q main 2>&1 | Out-Null
        $legacyBefore = git -C $repo rev-parse legacy

        $result = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true; MergeMain = $true; MergeInto = 'legacy' }
        $result.ExitCode | Should -Be 4
        $text = $result.Output
        $text | Should -BeLike '*legacy*v8storagekit.yaml немає*'
        (git -C $repo rev-parse legacy) | Should -Be $legacyBefore
    }

    It '-MergeInto гілка онбордингу з маніфестом — злиття туди, main не зрушив' {
        $repo = New-MergeRepo 'merge-into-onb' -Versions @(New-StorageVersion 5) -Mirror 5
        git -C $repo branch onboarding main
        $mainBefore = git -C $repo rev-parse main

        $result = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true; MergeMain = $true; MergeInto = 'onboarding' }
        $result.ExitCode | Should -Be 0
        git -C $repo merge-base --is-ancestor storage/Alpha_SMB onboarding; $LASTEXITCODE | Should -Be 0
        (git -C $repo rev-parse main) | Should -Be $mainBefore
    }

    It '-MergeInto: реплей (pending не порожній) зливає в задану гілку, а не в main — справжній Invoke-KitMainMerge' {
        $repo = New-MergeRepo 'merge-into-replay' -Versions @(New-StorageVersion 7 'перша версія')
        git -C $repo branch onboarding main
        $mainBefore = git -C $repo rev-parse main

        $result = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true; MergeInto = 'onboarding' }
        $result.ExitCode | Should -Be 0
        Get-KitStorageBranchLastVersion -RepoRoot $repo -Branch 'storage/Alpha_SMB' | Should -Be 7
        git -C $repo merge-base --is-ancestor storage/Alpha_SMB onboarding; $LASTEXITCODE | Should -Be 0
        (git -C $repo rev-parse main) | Should -Be $mainBefore
    }

    It '-MergeInto у неіснуючу гілку — код 4, «Гілки … ще немає» з -MergeInto у рецепті, гілку не створено' {
        $repo = New-MergeRepo 'merge-into-missing' -Versions @(New-StorageVersion 5) -Mirror 5
        $mainBefore = git -C $repo rev-parse main

        $result = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true; MergeMain = $true; MergeInto = 'nope' }
        $result.ExitCode | Should -Be 4
        $text = $result.Output
        $text | Should -BeLike "*Гілки 'nope' ще немає*-Source Alpha_SMB -Apply -MergeMain -MergeInto nope*"
        git -C $repo rev-parse --verify --quiet refs/heads/nope; $LASTEXITCODE | Should -Not -Be 0
        (git -C $repo rev-parse main) | Should -Be $mainBefore
    }

    It 'провал злиття після успішного реплею — код 4, підказка на повтор із -Apply, дзеркало вже оновлене' {
        $repo = New-MergeRepo 'merge-fails' -Versions @(New-StorageVersion 7 'перша версія')
        # Справжня відмова злиття: невідстежуваний файл у робочій копії (Merge-KitBranchInto не зливає в брудну копію).
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cfe/src/Новая.xml') -Value 'x' -Encoding UTF8

        $result = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        $result.ExitCode | Should -Be 4
        $text = $result.Output
        $text | Should -BeLike '*Дзеркало оновлено. Повторити злиття: kit sync -Source Alpha_SMB -Apply -MergeMain*'
        Get-KitStorageBranchLastVersion -RepoRoot $repo -Branch 'storage/Alpha_SMB' | Should -Be 7
        # Доказ, що вивантаження справді пройшло через платформу: UpdateCfg і DumpConfigToFiles на кожну версію (версія одна).
        (Get-Ops 'UpdateCfg').Count | Should -Be 1
        (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1
    }

    # Відбиток сховища (StorageImprint.psm1). Найважливіший тест цієї групи: місце запису — ОДРАЗУ після звіту/$maxVersion,
    # ДО розгалуження "Нових версій немає". Якщо запис стоїть ПІСЛЯ цього розгалуження, фіча не працює рівно в тому випадку,
    # заради якого зроблена — неактивне (запаковане) сховище ніколи не отримає відбитка, і session-check лишається з вічним
    # "не визначається".
    It 'відбиток пишеться в гілці "Нових версій немає" — саме для неактивного сховища' {
        $repo = New-MergeRepo 'imprint-no-pending' -Versions @(New-StorageVersion 5 'синхронна версія') -Mirror 5

        $result = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo
        $result.ExitCode | Should -Be 0
        $result.Output | Should -BeLike "*Нових версій немає*"   # довести, що це саме гілка "нових версій немає"

        $imprintPath = Join-Path $repo 'build/session-check/Alpha_SMB.json'
        $imprintPath | Should -Exist
        $imprint = Get-Content -LiteralPath $imprintPath -Raw | ConvertFrom-Json
        $imprint | Should -Not -BeNullOrEmpty
        $imprint.version | Should -Be 5
        Assert-OnlyReports
    }

    It 'відбиток пишеться БЕЗ -Apply (прев''ю); version у ньому — максимум зі звіту, НЕ кількість версій' {
        # Дві версії з розривом (3, 9) — максимум 9, кількість 2: version у відбитку МАЄ бути 9.
        $repo = New-MergeRepo 'imprint-preview' -Versions @((New-StorageVersion 3 'перша'), (New-StorageVersion 9 'друга'))

        $result = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo
        $result.ExitCode | Should -Be 0
        (git -C $repo branch --list 'storage/*') | Should -BeNullOrEmpty   # прев'ю нічого не комітить — контракт "-Apply лише за проханням" не порушено

        $imprint = Get-Content -LiteralPath (Join-Path $repo 'build/session-check/Alpha_SMB.json') -Raw | ConvertFrom-Json
        $imprint | Should -Not -BeNullOrEmpty
        $imprint.version | Should -Be 9
        Assert-OnlyReports
    }

    It 'відбиток пишеться З -Apply' {
        $repo = New-MergeRepo 'imprint-apply' -Versions @(New-StorageVersion 7 'перша версія')

        $result = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        $result.ExitCode | Should -Be 0
        Get-KitStorageBranchLastVersion -RepoRoot $repo -Branch 'storage/Alpha_SMB' | Should -Be 7

        $imprint = Get-Content -LiteralPath (Join-Path $repo 'build/session-check/Alpha_SMB.json') -Raw | ConvertFrom-Json
        $imprint | Should -Not -BeNullOrEmpty
        $imprint.version | Should -Be 7
        (Get-Ops 'UpdateCfg').Count | Should -Be 1
        (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1
    }

    It '#26: sync передає пароль бази агента у звіт і в оновлення/вивантаження версії' {
        $repo = New-MergeRepo 'pwd-sync' -Versions @(New-StorageVersion 7) -WithPassword
        $null = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        $calls = @(@(Get-Ops 'Report') + @(Get-Ops 'UpdateCfg') + @(Get-Ops 'DumpConfigToFiles'))
        (Get-Ops 'Report').Count | Should -Be 1
        (Get-Ops 'UpdateCfg').Count | Should -Be 1
        (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1
        foreach ($c in $calls) {
            $a = [string[]]$c.argv
            $a[[array]::IndexOf($a, '/N') + 1] | Should -Be 'agent' -Because "користувач у $($c.op)"
            $a[[array]::IndexOf($a, '/P') + 1] | Should -Be 'pw' -Because "пароль у $($c.op)"
        }
    }

    # Контракт CLAUDE.md, правило 5: коміт у storage/* дозволений лише з V8KIT_SYNC=1, який виставляє sync на свій коміт.
    # Хук споживача (.githooks/pre-commit) у worktree дзеркала без явного абсолютного core.hooksPath не діє — тест його вмикає.
    It 'хук pre-commit дзеркала: коміт sync у storage/* проходить (V8KIT_SYNC виставлено), ручний коміт без нього відхилено' {
        $repo = New-MergeRepo 'hook-guard' -Versions @(New-StorageVersion 7 'перша версія')
        # Копія хуків поза робочою копією: checkout orphan-дзеркала знімає .githooks з дерева, і хук зник би разом із ним.
        $hooks = Join-Path $TestDrive "hook-guard-hooks"
        Copy-Item -LiteralPath (Join-Path $repo '.githooks') -Destination $hooks -Recurse
        git -C $repo config core.hooksPath $hooks
        $result = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        $result.ExitCode | Should -Be 0 -Because $result.Output
        Get-KitStorageBranchLastVersion -RepoRoot $repo -Branch 'storage/Alpha_SMB' | Should -Be 7
        # Контроль: хук справді діє — той самий коміт без V8KIT_SYNC відхилено.
        $co = git -C $repo checkout -q storage/Alpha_SMB 2>&1 | Out-String
        $LASTEXITCODE | Should -Be 0 -Because "checkout дзеркала: $co"
        $manual = git -C $repo commit --allow-empty -qm 'ручний коміт' 2>&1 | Out-String
        $LASTEXITCODE | Should -Not -Be 0 -Because $manual
        $manual | Should -BeLike "*дзеркало сховища*"
    }
}
