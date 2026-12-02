#Requires -Version 7
Describe 'kit sync — глибина першого реплею: -FromVersion / -FromLatest' {
    # Той самий прийом мокання, що в Describe вище — Invoke-KitSync
    # кличеться напряму в цьому процесі, платформа НЕ запускається.
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $libDir = (Resolve-Path "$PSScriptRoot/../lib").Path
        $order = Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8 |
            ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') }
        foreach ($name in $order) { Import-Module (Join-Path $libDir "$name.psm1") -Force }
        Import-Module (Resolve-Path "$PSScriptRoot/../commands/sync.psm1").Path -Force
        # Раннер і платформа — фальшиві процеси (див. Sync.Order.Tests.ps1).
        $script:Runner = Get-KitFakeRunnerPath

        function script:New-KitTestContext {
            param([Parameter(Mandatory)][string]$Repo)
            Invoke-KitPreflight -RepoRoot $Repo
        }
        # Версія сховища для сценарію фальшивої платформи; вивантаження версії порожнє (files = {}).
        function script:New-StorageVersion {
            param([int]$Version, [string]$Comment = 'версія')
            @{ version = $Version; user = 'gitbot'; comment = $Comment; files = @{} }
        }
        # Репозиторій із сховищем Alpha_SMB і фальшивою платформою, в сценарії якої сховище має задані версії.
        # Повертає репозиторій; платформу — у $script:Platform (журнал викликів).
        function script:New-KitEmptyBranchRepo {
            param([Parameter(Mandatory)][string]$Root, [object[]]$Versions = @())
            # -WithAgentBase: sync резолвить базу агента з диска (Get-KitSourceInfobase)
            # ще до звернення до платформи, для КОЖНОГО джерела в циклі; без цього переключача
            # кожен тест цього Describe, що кличе Invoke-KitSync, отримав би зупинку з рецептом
            # "kit provision" замість роботи мокованої платформи.
            $repo = New-KitFakeRepo -Root $Root -WithHooks -WithAgentBase
            $storageDir = "$Root-storage"
            New-Item -ItemType Directory -Path $storageDir -Force | Out-Null
            Set-Content -LiteralPath (Join-Path $repo 'v8storagekit.local.yaml') -Encoding UTF8 -Value (
                @('storages:', "  Alpha_SMB: '$storageDir'") -join "`n")
            $script:Platform = New-KitFakePlatform -Root "$Root-platform" -Scenario @{ storages = @(@{ path = $storageDir; versions = $Versions }) }
            Set-KitFakeRunnerPlatform -WorkspaceDir (Join-Path $repo 'Alpha_SMB') -V8Path $script:Platform.Path
            $repo
        }
        function script:Get-PlatformOps { @(Get-KitFakePlatformCalls -Platform $script:Platform | ForEach-Object op) }
        function script:Get-PlatformCalls { param([string]$Op) @(Get-KitFakePlatformCalls -Platform $script:Platform | Where-Object op -eq $Op) }
    }

    Context 'порожня гілка — куди веде -FromVersion/-FromLatest' {
        BeforeEach {
            Mock -ModuleName sync Invoke-KitMainMerge { $true }
            # 60/64/65: розрив (61-63 оптимізовано) — той самий силует, що живий прогін
            # компаньйона (сховище конфігурації, максимум 65).
            $script:Gap = @((New-StorageVersion -Version 60 -Comment 'стара'), (New-StorageVersion -Version 64 -Comment 'середня'), (New-StorageVersion -Version 65 -Comment 'поточна'))
        }

        It 'без параметрів — з найменшої версії звіту (наявна поведінка не змінилась)' {
            $repo = New-KitEmptyBranchRepo -Root (Join-Path $TestDrive 'from-none') -Versions $script:Gap
            $result = Invoke-KitSync -Context (New-KitTestContext -Repo $repo) -Apply $true -RunnerPath $script:Runner
            $result.ExitCode | Should -Be 0
            (@(Get-KitBranchCommits -RepoRoot $repo -Ref 'storage/Alpha_SMB').Trailers.'Storage-Version') | Should -Be @('60', '64', '65')
        }

        It '-FromVersion 64 — реплеяться версії від 64 включно (64 і 65), трейлер вершини — максимум звіту' {
            $repo = New-KitEmptyBranchRepo -Root (Join-Path $TestDrive 'from-64') -Versions $script:Gap
            $result = Invoke-KitSync -Context (New-KitTestContext -Repo $repo) -Apply $true -FromVersion 64 -RunnerPath $script:Runner
            $result.ExitCode | Should -Be 0
            $commits = @(Get-KitBranchCommits -RepoRoot $repo -Ref 'storage/Alpha_SMB')
            $commits.Count | Should -Be 2
            $commits.Trailers.'Storage-Version' | Should -Be @('64', '65')
        }

        # Головний тест задачі (task-2-brief.md): -FromLatest на порожній гілці МАЄ дати рівно
        # один коміт із МАКСИМАЛЬНОЮ версією — саме це відрізняє його від наявної
        # -MaxVersions 1, яка (закріплено вище) бере НАЙРАНІШУ версію.
        It '-FromLatest на порожній гілці — рівно ОДИН коміт, трейлер — МАКСИМАЛЬНА версія звіту' {
            $repo = New-KitEmptyBranchRepo -Root (Join-Path $TestDrive 'from-latest') -Versions $script:Gap
            $result = Invoke-KitSync -Context (New-KitTestContext -Repo $repo) -Apply $true -FromLatest -RunnerPath $script:Runner
            $result.ExitCode | Should -Be 0
            $commits = @(Get-KitBranchCommits -RepoRoot $repo -Ref 'storage/Alpha_SMB')
            $commits.Count | Should -Be 1
            $commits[0].Trailers['Storage-Version'] | Should -Be '65'
            # Одна версія: UpdateCfg + DumpConfigToFiles — і саме версії 65 (раніше — Should -Invoke Invoke-V8Designer -Times 2).
            $update = @(Get-PlatformCalls 'UpdateCfg')
            $update.Count | Should -Be 1
            $update[0].argv[([array]::IndexOf([string[]]$update[0].argv, '-v') + 1)] | Should -Be '65'
            (Get-PlatformCalls 'DumpConfigToFiles').Count | Should -Be 1
        }

        It '-MaxVersions 1 БЕЗ -From* — найРАНІША версія (закріплення наявної поведінки, не "лише поточна")' {
            $repo = New-KitEmptyBranchRepo -Root (Join-Path $TestDrive 'maxversions-lock') -Versions $script:Gap
            $result = Invoke-KitSync -Context (New-KitTestContext -Repo $repo) -Apply $true -MaxVersions 1 -RunnerPath $script:Runner
            $commits = @(Get-KitBranchCommits -RepoRoot $repo -Ref 'storage/Alpha_SMB')
            $commits.Count | Should -Be 1
            $commits[0].Trailers['Storage-Version'] | Should -Be '60'
        }

        It '-FromVersion більший за максимум зі звіту — зупинка з переліком доступних версій, коміту немає' {
            $repo = New-KitEmptyBranchRepo -Root (Join-Path $TestDrive 'from-too-high') -Versions $script:Gap
            { Invoke-KitSync -Context (New-KitTestContext -Repo $repo) -Apply $true -FromVersion 999 -RunnerPath $script:Runner } |
                Should -Throw '*999*60, 64, 65*'
            Test-KitBranchExists -RepoRoot $repo -Branch 'storage/Alpha_SMB' | Should -BeFalse
        }

        # Сховище БЕЗ ЖОДНОЇ версії (не плутати з "порожня гілка" вище —
        # тут порожній сам ЗВІТ) + -From* — до фіксу sync казав "Нових версій немає — дзеркало
        # синхронне зі сховищем", хоча версії, яку просили, у сховищі взагалі не існує.
        It '-FromVersion/-FromLatest на СХОВИЩІ БЕЗ ЖОДНОЇ ВЕРСІЇ — окрема зупинка, не "дзеркало синхронне"' {
            $repo = New-KitEmptyBranchRepo -Root (Join-Path $TestDrive 'empty-storage-report') -Versions @()
            { Invoke-KitSync -Context (New-KitTestContext -Repo $repo) -Apply $true -FromVersion 5 -RunnerPath $script:Runner } | Should -Throw '*порожній*'
            { Invoke-KitSync -Context (New-KitTestContext -Repo $repo) -Apply $true -FromLatest -RunnerPath $script:Runner } | Should -Throw '*порожній*'
            (Get-PlatformCalls 'Report').Count | Should -Be 2 -Because 'контроль: зупинка — після звіту сховища, який справді був порожній'
        }
    }

    Context 'параметри — валідація до звернення до платформи' {
        # Сховище тут має версію (5), щоб регресія будь-якого з трьох гардів не зупинилась сама собою на
        # порожньому звіті: тоді дійшла б до звіту й реплею, і журнал платформи був би непорожній.
        BeforeEach {
            $script:One = @(New-StorageVersion -Version 5 -Comment 'версія')
        }

        It '-FromVersion разом із -FromLatest — зупинка (взаємовиключні), платформа не викликається' {
            $repo = New-KitEmptyBranchRepo -Root (Join-Path $TestDrive 'mutex') -Versions $script:One
            { Invoke-KitSync -Context (New-KitTestContext -Repo $repo) -Apply $true -FromVersion 5 -FromLatest -RunnerPath $script:Runner } |
                Should -Throw '*взаємовиключ*'
            # Живий доказ: платформа взагалі не викликана (ні звіту сховища, ні UpdateCfg).
            Get-PlatformOps | Should -BeNullOrEmpty
        }

        It '-FromVersion 0 — зупинка, платформа не викликається' {
            $repo = New-KitEmptyBranchRepo -Root (Join-Path $TestDrive 'zero') -Versions $script:One
            { Invoke-KitSync -Context (New-KitTestContext -Repo $repo) -Apply $true -FromVersion 0 -RunnerPath $script:Runner } | Should -Throw '*додатн*'
            Get-PlatformOps | Should -BeNullOrEmpty
        }

        It '-FromVersion від''ємний — зупинка, платформа не викликається' {
            $repo = New-KitEmptyBranchRepo -Root (Join-Path $TestDrive 'negative') -Versions $script:One
            { Invoke-KitSync -Context (New-KitTestContext -Repo $repo) -Apply $true -FromVersion -3 -RunnerPath $script:Runner } | Should -Throw '*додатн*'
            Get-PlatformOps | Should -BeNullOrEmpty
        }
    }

    Context 'непорожня гілка — -FromVersion/-FromLatest призначені лише для першого реплею' {
        BeforeEach {
            $script:Repo = New-KitEmptyBranchRepo -Root (Join-Path $TestDrive "nonempty-$([guid]::NewGuid().ToString('N'))") -Versions @(New-StorageVersion -Version 6 -Comment 'нова')
            Add-KitFakeStorageCommit -Repo $script:Repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
                -FileName 'Configuration.xml' -Content (New-KitFakeConfigurationXml -Name 'Alpha_SMB') `
                -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 5')
        }

        It '-FromVersion на непорожній гілці — зупинка, що називає трейлер вершини; жодного коміту не додано' {
            $before = git -C $script:Repo rev-parse 'storage/Alpha_SMB'
            { Invoke-KitSync -Context (New-KitTestContext -Repo $script:Repo) -Apply $true -FromVersion 5 -RunnerPath $script:Runner } |
                Should -Throw '*Storage-Version*5*'
            (git -C $script:Repo rev-parse 'storage/Alpha_SMB') | Should -Be $before
        }

        It '-FromLatest на непорожній гілці — та сама зупинка; жодного коміту не додано' {
            $before = git -C $script:Repo rev-parse 'storage/Alpha_SMB'
            { Invoke-KitSync -Context (New-KitTestContext -Repo $script:Repo) -Apply $true -FromLatest -RunnerPath $script:Runner } |
                Should -Throw '*Storage-Version*5*'
            (git -C $script:Repo rev-parse 'storage/Alpha_SMB') | Should -Be $before
        }
    }
}
