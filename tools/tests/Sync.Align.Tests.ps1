#Requires -Version 7
Describe 'kit sync — крок вирівнювання пам''яті раннера' {
    # У процесі; платформа і раннер — фальшиві процеси, не Mock (див. Sync.Order.Tests.ps1): версія сховища і файли
    # її вивантаження — у сценарії фальшивої платформи, раннер — -RunnerPath. Вивантаження пише Configuration.xml, як
    # фікстура. Крок після sync — завжди push force (критерію рівності дерев немає), тож вміст дампу на крок не
    # впливає. Внутрішні Mock (Invoke-KitMainMerge, Get-KitAlignStep, Write-KitStorageVersion, Get-KitSupplyState) —
    # не межа платформи й лишаються до переносу sync.
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $libDir = (Resolve-Path "$PSScriptRoot/../lib").Path
        $order = Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8 |
            ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') }
        foreach ($name in $order) { Import-Module (Join-Path $libDir "$name.psm1") -Force }
        Import-Module (Resolve-Path "$PSScriptRoot/../commands/sync.psm1").Path -Force
        $script:Runner = Get-KitFakeRunnerPath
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
    }
    BeforeEach {
        $script:MockContent = New-KitFakeConfigurationXml -Name 'Alpha_SMB'
    }


    It 'Два зрушені набори (CONFIGURATION без поставки + EXTENSION) — рівно два рядки push, по одному на набір, з force:true, без extension і без pull' {
        $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'; Sets = @(
            @{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }
            @{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }) } }
        $repo = New-AlignRepo -Name 'two-push' -Workspaces $ws -StorageKeys @('base', 'Alpha_SMB')
        $h = @{}
        $text = & { $h.R = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner } 6>&1 | Out-String
        $lines = @($text -split "`r?`n" | Where-Object { $_ -like '*unica.run {"op":"push"*' -and $_ -notlike 'next: *' })
        $lines | Should -HaveCount 2
        $lines[0] | Should -BeLike '*"sourceSet":"base"*'
        $lines[1] | Should -BeLike '*"sourceSet":"Alpha_SMB"*'
        foreach ($l in $lines) {
            $l | Should -BeLike '*"force":true*'
            $l | Should -Not -BeLike '*"extension"*' -Because 'push Уніки приймає лише sourceSet/full/force/noApply'
        }
        $text | Should -Not -BeLike '*"op":"pull"*'
        @($h.R.AlignSteps) | Should -HaveCount 2
        $h.R.AlignSteps.Op | Should -Not -Contain 'blocked'
    }
    It 'виняток після успішного оновлення бази (запис версії впав) — крок push усе одно надруковано, виняток летить далі' {
        $repo = New-AlignRepo -Name 'throw-after-shift'
        Mock -ModuleName sync Write-KitStorageVersion { throw 'збій запису версії' }
        $h = @{}
        $text = & {
            try { Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner | Out-Null }
            catch { $h.Err = $_.Exception.Message }
        } 6>&1 | Out-String
        $h.Err | Should -BeLike '*збій запису версії*' -Because 'оригінальний виняток не проковтнуто'
        $lines = @($text -split "`r?`n" | Where-Object { $_ -like '*unica.run {"op":"push"*' })
        $lines | Should -HaveCount 1
        $lines[0] | Should -BeLike '*"sourceSet":"Alpha_SMB"*"force":true*'
        $text | Should -Not -BeLike '*Готово.*'
    }
    It 'злиття відмовило — код виходу 4, підсумок не каже «Готово»' {
        $repo = New-AlignRepo -Name 'merge-fail'
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cfe/src/Новая.xml') -Value 'x' -Encoding UTF8
        $h = @{}
        $text = & { $h.R = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner } 6>&1 | Out-String
        $h.R.ExitCode | Should -Be 4
        $text | Should -Not -BeLike '*Готово.*'
        $text | Should -BeLike '*злиття в основну гілку не вдалось*'
    }
    It 'успішний sync закінчується «Готово.», без попереджень про збій злиття' {
        $repo = New-AlignRepo -Name 'done-ok'
        $h = @{}
        $text = & { $h.R = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner } 6>&1 | Out-String
        $h.R.ExitCode | Should -Be 0
        $text | Should -BeLike '*Готово.*'
        $text | Should -Not -BeLike '*не вдалось*'
    }
    It 'нових версій немає, злиття впало — підсумок не каже «Дзеркала оновлено», код виходу 4, кроку немає' {
        $repo = New-AlignRepo -Name 'none-merge-fail'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
            -FileName 'Configuration.xml' -Content $script:MockContent -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 7')
        Mock -ModuleName sync Invoke-KitMainMerge { $false }
        $h = @{}
        $text = & { $h.R = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner -MergeMain } 6>&1 | Out-String
        $h.R.ExitCode | Should -Be 4
        @($h.R.AlignSteps) | Should -HaveCount 0
        $text | Should -BeLike '*Нових версій не було, але злиття в основну гілку не вдалось*'
        $text | Should -Not -BeLike '*Дзеркала оновлено*'
        $text | Should -Not -BeLike '*Готово.*'
    }
    It 'blocked і збій злиття разом — підсумок називає обидва' {
        Mock -ModuleName sync Get-KitAlignStep { [pscustomobject]@{ SourceSet = 'Alpha_SMB'; Workspace = 'Alpha_SMB'; RepoPath = 'Alpha_SMB/cfe/src'
            Op = 'blocked'; Supply = 'missing'; Steps = @(); Recipe = 'рецепт' } }
        Mock -ModuleName sync Invoke-KitMainMerge { $false }
        $repo = New-AlignRepo -Name 'blocked-merge-fail'
        $h = @{}
        $text = & { $h.R = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner } 6>&1 | Out-String
        $h.R.ExitCode | Should -Be 4
        $text | Should -BeLike '*вирівнювання не завершено*Злиття в основну гілку теж не вдалось*'
        $text | Should -Not -BeLike '*Готово.*'
    }
    It 'next: — крок push надруковано, але є ЗУПИНКА: рядка next: немає, ЗУПИНКА остання' {
        # Два набори: base — зупинка, Alpha_SMB — крок push. Без ЗУПИНКА крок дав би next: (правило «є крок»).
        $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'; Sets = @(
            @{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }
            @{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }) } }
        $repo = New-AlignRepo -Name 'next-stop' -Workspaces $ws -StorageKeys @('base', 'Alpha_SMB')
        Mock -ModuleName sync Get-KitAlignStep {
            if ($Source.Key -eq 'base') {
                [pscustomobject]@{ SourceSet = 'base'; Workspace = 'Alpha_SMB'; RepoPath = 'Alpha_SMB/cf/src'; Op = 'blocked'; Supply = 'missing'; Steps = @(); Recipe = 'рецепт' }
            } else {
                [pscustomobject]@{ SourceSet = 'Alpha_SMB'; Workspace = 'Alpha_SMB'; RepoPath = 'Alpha_SMB/cfe/src'; Op = 'push'; Supply = 'none'
                    Steps = @('unica.run {"op":"push","args":{"sourceSet":"Alpha_SMB","force":true},"dryRun":true}'); Recipe = $null }
            }
        }
        $h = @{}
        $text = & { $h.R = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner } 6>&1 | Out-String
        $lines = @($text -split "`r?`n" | Where-Object { $_.Trim() })
        $text | Should -BeLike '*unica.run {"op":"push","args":{"sourceSet":"Alpha_SMB"*' -Because 'крок надруковано — інакше тест не про ЗУПИНКА'
        @($lines | Where-Object { $_ -like 'next:*' }) | Should -HaveCount 0
        $lines[-1] | Should -BeLike 'ЗУПИНКА: *'
    }
    It 'нових версій немає — кроку немає (база не зрушена)' {
        $repo = New-AlignRepo -Name 'none'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
            -FileName 'Configuration.xml' -Content $script:MockContent -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 7')
        $r = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner
        @($r.AlignSteps) | Should -HaveCount 0
        $r.Synced[0].AlignStep | Should -BeNullOrEmpty
    }
    It 'вивід: крок і контракт стану бази, без слова operation=' {
        $repo = New-AlignRepo -Name 'text'
        $text = & { $null = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner } 6>&1 | Out-String
        $text | Should -BeLike "*вирівняти пам'ять раннера для 'Alpha_SMB'*"
        $text | Should -BeLike '*це контракт sync, не збій*'
        $text | Should -Not -BeLike '*operation=*'
    }
    It 'blocked: ЗУПИНКА — останній рядок виводу, підсумок не каже «Готово»' {
        Mock -ModuleName sync Get-KitAlignStep { [pscustomobject]@{ SourceSet = 'Alpha_SMB'; Workspace = 'Alpha_SMB'; RepoPath = 'Alpha_SMB/cfe/src'
            Op = 'blocked'; Supply = 'missing'; Steps = @(); Recipe = 'рецепт' } }
        $repo = New-AlignRepo -Name 'blocked'
        $text = & { $null = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner } 6>&1 | Out-String
        $lines = @($text -split "`r?`n" | Where-Object { $_.Trim() })
        $lines[-1] | Should -BeLike 'ЗУПИНКА:*'
        $text | Should -Not -BeLike '*Готово.*'
    }

    Context 'зупинка поставки: рецепт залежить від гілки' {
        BeforeAll {
            function script:New-SupplyMissingRepo { param([string]$Name)
                $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'
                    Sets = @(@{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }) } }
                $repo = New-AlignRepo -Name $Name -Workspaces $ws -StorageKeys @('base') -WithSupply
                # Поставка «missing»: .bin на місці, .cf зник.
                Remove-Item -LiteralPath (Join-Path $repo 'Alpha_SMB/cf/src/Ext/ParentConfigurations') -Recurse -Force
                $repo }
        }
        It 'на головній гілці: blocked, рецепт — повний pull і supply-marker, без push; ЗУПИНКА останньою' {
            $script:MockContent = New-KitFakeConfigurationXml -Name 'base'
            $repo = New-SupplyMissingRepo -Name 'sup-main'
            (Get-KitSupplyState -TreeRoot (Join-Path $repo 'Alpha_SMB/cf/src')) | Should -Be 'missing'
            $h = @{}
            $text = & { $h.R = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner } 6>&1 | Out-String
            $h.R.AlignSteps[0].Op | Should -Be 'blocked'
            $h.R.AlignSteps[0].Recipe | Should -BeLike '*"op":"pull"*supply-marker -Workspace Alpha_SMB -Source base -Apply*'
            $h.R.AlignSteps[0].Recipe | Should -Not -BeLike '*"op":"push"*'
            $text | Should -Not -BeLike '*unica.run {"op":"push"*'
            @($text -split "`r?`n" | Where-Object { $_.Trim() })[-1] | Should -BeLike 'ЗУПИНКА:*'
            $text | Should -Not -BeLike '*Готово.*'
        }
        It 'виняток після успішного оновлення бази + поставка missing — ЗУПИНКА надрукована останньою, виняток летить далі' {
            $script:MockContent = New-KitFakeConfigurationXml -Name 'base'
            $repo = New-SupplyMissingRepo -Name 'sup-throw'
            Mock -ModuleName sync Write-KitStorageVersion { throw 'збій запису версії' }
            $h = @{}
            $text = & {
                try { Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner | Out-Null }
                catch { $h.Err = $_.Exception.Message }
            } 6>&1 | Out-String
            $h.Err | Should -BeLike '*збій запису версії*'
            $text | Should -Not -BeLike '*unica.run {"op":"push"*'
            @($text -split "`r?`n" | Where-Object { $_.Trim() })[-1] | Should -BeLike 'ЗУПИНКА:*supply-marker*'
        }
        It 'на гілці задачі: blocked, рецепт «спершу поставка на головній гілці», без pull' {
            $script:MockContent = New-KitFakeConfigurationXml -Name 'base'
            $repo = New-SupplyMissingRepo -Name 'sup-task'
            git -C $repo checkout -q -b feature/x
            $h = @{}
            $text = & { $h.R = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner } 6>&1 | Out-String
            $h.R.AlignSteps[0].Op | Should -Be 'blocked'
            $h.R.AlignSteps[0].Recipe | Should -BeLike '*спершу поставка на головній гілці*'
            $h.R.AlignSteps[0].Recipe | Should -Not -BeLike '*"op":"pull"*'
            $text | Should -Not -BeLike '*"op":"pull"*'
        }
    }

    Context 'стан поставки не обчислено і виняток у пізнішому джерелі' {
        It 'виняток Get-KitSupplyState після злиття — blocked і рядок «стан поставки не обчислено», не push' {
            $script:MockContent = New-KitFakeConfigurationXml -Name 'base'
            $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'
                Sets = @(@{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }) } }
            $repo = New-AlignRepo -Name 'sup-exc' -Workspaces $ws -StorageKeys @('base')
            Mock -ModuleName UnicaStep Get-KitSupplyState { throw 'збій читання поставки' }
            $h = @{}
            $text = & { $h.R = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner } 6>&1 | Out-String
            $text | Should -BeLike '*стан поставки не обчислено: збій читання поставки*'
            $h.R.AlignSteps[0].Op | Should -Be 'blocked'
            $h.R.ExitCode | Should -Be 0
            $text | Should -Not -BeLike '*"op":"push"*'
            @($text -split "`r?`n" | Where-Object { $_.Trim() })[-1] | Should -BeLike 'ЗУПИНКА:*'
        }
        It 'виняток у другому джерелі не губить ЗУПИНКА першого — друк у finally, виняток летить далі' {
            $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'; Sets = @(
                @{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }
                @{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }) } }
            $repo = New-AlignRepo -Name 'two' -Workspaces $ws -StorageKeys @('base', 'Alpha_SMB') -Failure @{ op = 'Report'; extension = 'Alpha_SMB'; exit = 1; out = 'збій звіту другого джерела' }
            Mock -ModuleName sync Get-KitAlignStep { [pscustomobject]@{ SourceSet = 'base'; Workspace = 'Alpha_SMB'; RepoPath = 'Alpha_SMB/cf/src'
                Op = 'blocked'; Supply = 'missing'; Steps = @(); Recipe = 'рецепт першого' } }
            $h = @{}
            $text = & {
                try { Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner | Out-Null }
                catch { $h.Err = $_.Exception.Message }
            } 6>&1 | Out-String
            $h.Err | Should -BeLike '*збій звіту другого джерела*'
            $text | Should -BeLike '*ЗУПИНКА: рецепт першого*'
            $text | Should -Not -BeLike '*Готово.*'
        }
    }
}
