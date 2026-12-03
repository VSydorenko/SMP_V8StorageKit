#Requires -Version 7
Describe 'kit sync — крок вирівнювання пам''яті раннера' {
    # kit sync виконує kit.exe підпроцесом (Invoke-KitSyncCli); платформа і раннер — фальшиві процеси (див. Sync.Order.Tests.ps1):
    # версія сховища і файли її вивантаження — у сценарії фальшивої платформи, раннер — -RunnerPath. Вивантаження пише
    # Configuration.xml, як фікстура. Крок після sync — завжди push force (критерію рівності дерев немає), тож вміст дампу на
    # крок не впливає. Внутрішніх Mock немає: збій запису версії — справжній хук pre-commit, що відхиляє коміт; збій злиття —
    # справжня брудна робоча копія; «blocked» — справжня поставка вендора, якої бракує на диску; «стан поставки не
    # обчислено» — справжній файл .bin, який тримає інший процес.
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $libDir = (Resolve-Path "$PSScriptRoot/../lib").Path
        $order = Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8 |
            ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') }
        foreach ($name in $order) { Import-Module (Join-Path $libDir "$name.psm1") -Force }
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        # Репозиторій із сховищами (за ключами) і фальшивою платформою: кожне сховище має версію 7, вивантаження якої —
        # Configuration.xml з $script:MockContent. -WithGitignore обов'язковий: без нього невідстежувані
        # v8storagekit.local.yaml і build/ роблять копію брудною, злиття в main відмовляє, і тест «pull» червоніє за
        # будь-якої реалізації. Платформа — в $script:Platform; $Failure — запис failures сценарію (збій операції).
        function script:New-AlignRepo {
            param([string]$Name, [System.Collections.IDictionary]$Workspaces, [string[]]$StorageKeys = @('Alpha_SMB'),
                [switch]$WithSupply, [System.Collections.IDictionary]$Failure)
            $repoArgs = @{ Root = (Join-Path $TestDrive $Name); WithHooks = $true; WithAgentBase = $true; WithGitignore = $true }
            if ($Workspaces) { $repoArgs.Workspaces = $Workspaces }
            if ($WithSupply) { $repoArgs.WithSupply = $true }
            $repo = New-KitFakeRepo @repoArgs
            $storages = @(); $lines = @('storages:')
            foreach ($k in $StorageKeys) {
                $d = Join-Path $TestDrive "$Name-storage-$k"; New-Item -ItemType Directory -Path $d -Force | Out-Null
                $lines += "  ${k}: '$d'"
                $storages += @{ path = $d; versions = @(@{ version = 7; user = 'gitbot'; comment = 'версія'; files = @{ 'Configuration.xml' = $script:MockContent } }) }
            }
            Set-Content -LiteralPath (Join-Path $repo 'v8storagekit.local.yaml') -Encoding UTF8 -Value ($lines -join "`n")
            $scenario = @{ storages = $storages }
            if ($Failure) { $scenario.failures = @($Failure) }
            $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-platform") -Scenario $scenario
            # Файл відповіді раннера лежить у воркспейсі всередині репозиторію: без виключення копія брудна, і справжнє злиття в main відмовляє.
            Add-Content -LiteralPath (Join-Path $repo '.git/info/exclude') -Value 'fake-platforms.json' -Encoding UTF8
            foreach ($ws in @((Invoke-KitPreflight -RepoRoot $repo).Workspaces)) { Set-KitFakeRunnerPlatform -WorkspaceDir $ws.FullPath -V8Path $script:Platform.Path }
            $repo }
        # Справжня відмова злиття в main: невідстежуваний файл у робочій копії (злиття в брудну копію не виконується).
        function script:Add-DirtyFile { param([string]$Repo, [string]$RepoPath = 'Alpha_SMB/cfe/src')
            Set-Content -LiteralPath (Join-Path $Repo "$RepoPath/Новая.xml") -Value 'x' -Encoding UTF8 }
        # Справжній збій запису версії: хук pre-commit, що відхиляє коміт sync у worktree дзеркала (абсолютний core.hooksPath
        # діє й у worktree, на відміну від відносного .githooks споживача).
        function script:Set-CommitHookFailing { param([string]$Repo)
            $dir = Join-Path (Split-Path -Parent $Repo) ((Split-Path -Leaf $Repo) + '-failing-hooks')
            New-Item -ItemType Directory -Path $dir -Force | Out-Null
            [System.IO.File]::WriteAllText((Join-Path $dir 'pre-commit'), "#!/bin/sh`necho 'ХУК-ВІДХИЛИВ: збій запису версії' >&2`nexit 1`n")
            git -C $Repo config core.hooksPath ($dir.Replace('\', '/')) }
        # Основна конфігурація під сховищем з поставкою вендора, якої бракує (.bin на місці, .cf зник) — стан «missing».
        function script:New-SupplyMissingRepo { param([string]$Name, [switch]$WithExtension)
            $sets = @(@{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' })
            if ($WithExtension) { $sets += @{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' } }
            $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'; Sets = $sets } }
            $keys = if ($WithExtension) { @('base', 'Alpha_SMB') } else { @('base') }
            $repo = New-AlignRepo -Name $Name -Workspaces $ws -StorageKeys $keys -WithSupply
            Remove-Item -LiteralPath (Join-Path $repo 'Alpha_SMB/cf/src/Ext/ParentConfigurations') -Recurse -Force
            $repo }
        function script:Get-OutLines { param([string]$Text) @($Text -split "`r?`n" | Where-Object { $_.Trim() }) }
        function script:Get-PushLines { param([string]$Text) @((Get-OutLines $Text) | Where-Object { $_ -like '*unica.run {"op":"push"*' -and $_ -notlike 'next: *' }) }
    }
    BeforeEach {
        $script:MockContent = New-KitFakeConfigurationXml -Name 'Alpha_SMB'
    }


    It 'Два зрушені набори (CONFIGURATION без поставки + EXTENSION) — рівно два рядки push, по одному на набір, з force:true, без extension і без pull' {
        $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'; Sets = @(
            @{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }
            @{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }) } }
        $repo = New-AlignRepo -Name 'two-push' -Workspaces $ws -StorageKeys @('base', 'Alpha_SMB')
        $text = (Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }).Output
        $lines = @(Get-PushLines $text)
        $lines | Should -HaveCount 2
        $lines[0] | Should -BeLike '*"sourceSet":"base"*'
        $lines[1] | Should -BeLike '*"sourceSet":"Alpha_SMB"*'
        foreach ($l in $lines) {
            $l | Should -BeLike '*"force":true*'
            $l | Should -Not -BeLike '*"extension"*' -Because 'push Уніки приймає лише sourceSet/full/force/noApply'
        }
        $text | Should -Not -BeLike '*"op":"pull"*'
        $text | Should -Not -BeLikeExactly '*ЗУПИНКА:*' -Because 'жоден набір не заблоковано'
    }
    It 'виняток після успішного оновлення бази (запис версії впав) — крок push усе одно надруковано, виняток летить далі' {
        $repo = New-AlignRepo -Name 'throw-after-shift'
        Set-CommitHookFailing -Repo $repo
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true } -Separate
        $r.ExitCode | Should -Be 1
        $r.Err | Should -BeLike '*sync: ERROR*ХУК-ВІДХИЛИВ*' -Because 'оригінальна причина не проковтнута'
        $lines = @(Get-PushLines $r.Out)
        $lines | Should -HaveCount 1
        $lines[0] | Should -BeLike '*"sourceSet":"Alpha_SMB"*"force":true*'
        $r.Out | Should -Not -BeLike '*Готово.*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform | Where-Object op -eq 'UpdateCfg').Count | Should -Be 1 -Because 'контроль: база агента справді зрушена до збою'
    }
    It 'злиття відмовило — код виходу 4, підсумок не каже «Готово»' {
        $repo = New-AlignRepo -Name 'merge-fail'
        Add-DirtyFile -Repo $repo
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        $r.ExitCode | Should -Be 4
        $r.Output | Should -Not -BeLike '*Готово.*'
        $r.Output | Should -BeLike '*злиття в основну гілку не вдалось*'
    }
    It 'успішний sync закінчується «Готово.», без попереджень про збій злиття' {
        $repo = New-AlignRepo -Name 'done-ok'
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        $r.ExitCode | Should -Be 0
        $r.Output | Should -BeLike '*Готово.*'
        $r.Output | Should -Not -BeLike '*не вдалось*'
    }
    It 'нових версій немає, злиття впало — підсумок не каже «Дзеркала оновлено», код виходу 4, кроку немає' {
        $repo = New-AlignRepo -Name 'none-merge-fail'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
            -FileName 'Configuration.xml' -Content $script:MockContent -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 7')
        Add-DirtyFile -Repo $repo
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true; MergeMain = $true }
        $r.ExitCode | Should -Be 4
        Get-PushLines $r.Output | Should -HaveCount 0
        $r.Output | Should -BeLike '*Нових версій не було, але злиття в основну гілку не вдалось*'
        $r.Output | Should -Not -BeLike '*Дзеркала оновлено*'
        $r.Output | Should -Not -BeLike '*Готово.*'
    }
    It 'blocked і збій злиття разом — підсумок називає обидва' {
        $repo = New-SupplyMissingRepo -Name 'blocked-merge-fail'
        Add-DirtyFile -Repo $repo -RepoPath 'Alpha_SMB/cf/src'
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        $r.ExitCode | Should -Be 4
        $r.Output | Should -BeLike '*вирівнювання не завершено*Злиття в основну гілку теж не вдалось*'
        $r.Output | Should -Not -BeLike '*Готово.*'
    }
    It 'next: — крок push надруковано, але є ЗУПИНКА: рядка next: немає, ЗУПИНКА остання' {
        # Два набори: base — зупинка (поставки бракує), Alpha_SMB — крок push. Без ЗУПИНКА крок дав би next: (правило «є крок»).
        $script:MockContent = New-KitFakeConfigurationXml -Name 'base'
        $repo = New-SupplyMissingRepo -Name 'next-stop' -WithExtension
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        $lines = Get-OutLines $r.Output
        $r.Output | Should -BeLike '*unica.run {"op":"push","args":{"sourceSet":"Alpha_SMB"*' -Because 'крок надруковано — інакше тест не про ЗУПИНКА'
        @($lines | Where-Object { $_ -like 'next:*' }) | Should -HaveCount 0
        $lines[-1] | Should -BeLike 'ЗУПИНКА: *'
    }
    It 'нових версій немає — кроку немає (база не зрушена)' {
        $repo = New-AlignRepo -Name 'none'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
            -FileName 'Configuration.xml' -Content $script:MockContent -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 7')
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        $r.ExitCode | Should -Be 0
        Get-PushLines $r.Output | Should -HaveCount 0
        $r.Output | Should -Not -BeLikeExactly '*ЗУПИНКА:*'
        $r.Output | Should -BeLike '*Нових версій немає*' -Because 'контроль: це гілка без реплею'
        @(Get-KitFakePlatformCalls -Platform $script:Platform | Where-Object op -eq 'UpdateCfg') | Should -HaveCount 0
    }
    It 'вивід: крок і контракт стану бази, без слова operation=' {
        $repo = New-AlignRepo -Name 'text'
        $text = (Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }).Output
        $text | Should -BeLike "*вирівняти пам'ять раннера для 'Alpha_SMB'*"
        $text | Should -BeLike '*це контракт sync, не збій*'
        $text | Should -Not -BeLike '*operation=*'
    }
    It 'blocked: ЗУПИНКА — останній рядок виводу, підсумок не каже «Готово»' {
        $script:MockContent = New-KitFakeConfigurationXml -Name 'base'
        $repo = New-SupplyMissingRepo -Name 'blocked'
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        (Get-OutLines $r.Output)[-1] | Should -BeLike 'ЗУПИНКА:*'
        $r.Output | Should -Not -BeLike '*Готово.*'
    }

    Context 'зупинка поставки: рецепт залежить від гілки' {
        It 'на головній гілці: blocked, рецепт — повний pull і supply-marker, без push; ЗУПИНКА останньою' {
            $script:MockContent = New-KitFakeConfigurationXml -Name 'base'
            $repo = New-SupplyMissingRepo -Name 'sup-main'
            (Get-KitSupplyState -TreeRoot (Join-Path $repo 'Alpha_SMB/cf/src')) | Should -Be 'missing'
            $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
            $last = (Get-OutLines $r.Output)[-1]
            $last | Should -BeLike 'ЗУПИНКА:*"op":"pull"*supply-marker -Workspace Alpha_SMB -Source base -Apply*'
            $last | Should -Not -BeLike '*"op":"push"*'
            $r.Output | Should -Not -BeLike '*unica.run {"op":"push"*'
            $r.Output | Should -Not -BeLike '*Готово.*'
        }
        It 'виняток після успішного оновлення бази + поставка missing — ЗУПИНКА надрукована останньою, виняток летить далі' {
            $script:MockContent = New-KitFakeConfigurationXml -Name 'base'
            $repo = New-SupplyMissingRepo -Name 'sup-throw'
            Set-CommitHookFailing -Repo $repo
            $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true } -Separate
            $r.ExitCode | Should -Be 1
            $r.Err | Should -BeLike '*sync: ERROR*ХУК-ВІДХИЛИВ*'
            $r.Out | Should -Not -BeLike '*unica.run {"op":"push"*'
            (Get-OutLines $r.Out)[-1] | Should -BeLike 'ЗУПИНКА:*supply-marker*'
        }
        It 'на гілці задачі: blocked, рецепт «спершу поставка на головній гілці», без pull' {
            $script:MockContent = New-KitFakeConfigurationXml -Name 'base'
            $repo = New-SupplyMissingRepo -Name 'sup-task'
            git -C $repo checkout -q -b feature/x
            $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
            $r.Output | Should -BeLike '*ЗУПИНКА:*спершу поставка на головній гілці*'
            $r.Output | Should -Not -BeLike '*"op":"pull"*'
        }
    }

    Context 'стан поставки не обчислено і виняток у пізнішому джерелі' {
        It 'стан поставки не прочитано (файл .bin тримає інший процес) — blocked і рядок «стан поставки не обчислено», не push' {
            $script:MockContent = New-KitFakeConfigurationXml -Name 'base'
            $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'
                Sets = @(@{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }) } }
            $repo = New-AlignRepo -Name 'sup-exc' -Workspaces $ws -StorageKeys @('base') -WithSupply
            # Стан «current» для читання .bin: .cf і позначка на місці. Ексклюзивне відкриття .bin — справжній збій читання.
            $bin = Join-Path $repo 'Alpha_SMB/cf/src/Ext/ParentConfigurations.bin'
            $lock = [System.IO.File]::Open($bin, 'Open', 'Read', 'None')
            try { $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true } }
            finally { $lock.Dispose() }
            $r.Output | Should -BeLike '*стан поставки не обчислено:*'
            $r.Output | Should -Not -BeLike '*"op":"push"*'
            (Get-OutLines $r.Output)[-1] | Should -BeLike 'ЗУПИНКА:*'
            $r.ExitCode | Should -BeIn @(0, 4) -Because 'злиття в main тут справжнє (у PowerShell-версії підмінене) і з ексклюзивно відкритим .bin то проходить (0), то ні (4) — виміряно обидва; предмет тесту — крок вирівнювання, а код 4 на збої злиття тримають тести Sync.Merge'
        }
        It 'виняток у другому джерелі не губить ЗУПИНКА першого — друк у finally, виняток летить далі' {
            $script:MockContent = New-KitFakeConfigurationXml -Name 'base'
            $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'; Sets = @(
                @{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }
                @{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }) } }
            $repo = New-AlignRepo -Name 'two' -Workspaces $ws -StorageKeys @('base', 'Alpha_SMB') -WithSupply -Failure @{ op = 'Report'; extension = 'Alpha_SMB'; exit = 1; out = 'збій звіту другого джерела' }
            Remove-Item -LiteralPath (Join-Path $repo 'Alpha_SMB/cf/src/Ext/ParentConfigurations') -Recurse -Force
            $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true } -Separate
            $r.ExitCode | Should -Be 1
            $r.Err | Should -BeLike '*sync: ERROR*збій звіту другого джерела*'
            $r.Out | Should -BeLike '*ЗУПИНКА:*supply-marker*'
            $r.Out | Should -Not -BeLike '*Готово.*'
        }
    }
}
