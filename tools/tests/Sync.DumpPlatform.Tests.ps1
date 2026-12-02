#Requires -Version 7
Describe 'kit sync — версія, яку основна платформа не вивантажує: зупинка, -DumpPlatform/-ForVersion, -SkipVersion (фальшива платформа)' {
    # Invoke-KitSync викликається в цьому процесі; платформи й раннер — фальшиві процеси, не Mock (див. Sync.Order.Tests.ps1):
    # основна платформа воркспейсу (її віддає фальшивий раннер) і друга платформа (-DumpPlatform) — окремі копії фальшивої
    # платформи зі своїми сценарієм і журналом; сховище base має версії 34, 35 (і 36) у сценарії обох. «Установлені
    # платформи» (Get-KitInstalledPlatforms/Get-V8Path шукають їх у коренях x64/x86) — це корені цих копій: тест підміняє
    # лише корені пошуку в модулі V8 (DefaultPlatformRoots), код пошуку справжній. Збій вивантаження — `failures` сценарію.
    # Лишились Mock: шпигуни над справжніми функціями Get-V8Path (кидає без -Version — основну платформу має давати
    # раннер) і Get-KitInstalledPlatforms в одному тесті — бо «функцію не кликали» у фальшивої платформи не видно; і єдиний
    # Mock Get-KitInstalledPlatforms { throw } для «перелік платформ недоступний» (збій пошуку не відтворити коренями).
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $libDir = (Resolve-Path "$PSScriptRoot/../lib").Path
        $order = Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8 |
            ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') }
        foreach ($name in $order) { Import-Module (Join-Path $libDir "$name.psm1") -Force }
        Import-Module (Resolve-Path "$PSScriptRoot/../commands/sync.psm1").Path -Force
        $script:Runner = Get-KitFakeRunnerPath
        $script:OrigRoots = & (Get-Module V8) { $script:DefaultPlatformRoots }

        function script:New-KitTestContext {
            param([Parameter(Mandatory)][string]$Repo)
            Invoke-KitPreflight -RepoRoot $Repo
        }
        function script:Set-PlatformRoots {
            param($Roots)
            & (Get-Module V8) { param($r) $script:DefaultPlatformRoots = $r } $Roots
        }
        # Версія сховища для сценарію (число або вже готова таблиця — для іншого автора).
        function script:New-StorageVersion {
            param($Spec)
            $v = if ($Spec -is [hashtable]) { $Spec } else { @{ version = [int]$Spec } }
            $v.user = if ($v.user) { $v.user } else { 'gitbot' }
            $v.date = '01.01.2026'; $v.time = '09:00:00'; $v.comment = 'версія'
            $v.files = @{ 'Configuration.xml' = "<v$($v.version)/>" }
            $v
        }
        # Основна конфігурація під сховищем, дзеркало вже на v33. Платформи: основна 8.3.27.1644 (x64, її дає раннер),
        # 8.3.25.1445 x64 (друга, для -DumpPlatform) і 8.3.25.1445 x86; -OnlyMain — лише основна. $Failure — запис
        # failures основної платформи. Платформи — в $script:Main, $script:Alt, $script:X86.
        function script:New-DumpRepo {
            param([string]$Name, [object[]]$Versions = @(34, 35), [System.Collections.IDictionary]$Failure, [switch]$OnlyMain)
            $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'; Sets = @(@{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }) } }
            $repo = New-KitFakeRepo -Root (Join-Path $TestDrive $Name) -Workspaces $ws -WithHooks -WithGitignore -WithAgentBase
            $sd = Join-Path $TestDrive "$Name-storage"; New-Item -ItemType Directory -Path $sd -Force | Out-Null
            Set-Content -LiteralPath (Join-Path $repo 'v8storagekit.local.yaml') -Encoding UTF8 -Value (@('storages:', "  base: '$sd'") -join "`n")
            Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/base' -RepoPath 'Alpha_SMB/cf/src' -FileName 'Configuration.xml' -Content '<x/>' -Trailers @('Storage-Source: base', 'Storage-Version: 33')
            $storages = @(@{ path = $sd; versions = @($Versions | ForEach-Object { New-StorageVersion $_ }) })
            $mainScenario = @{ storages = $storages }
            if ($Failure) { $mainScenario.failures = @($Failure) }
            $script:Main = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-pf64") -Version '8.3.27.1644' -Scenario $mainScenario
            $roots = [ordered]@{ x64 = $script:Main.PlatformRoot; x86 = (Join-Path $TestDrive "$Name-pf86\1cv8") }
            if (-not $OnlyMain) {
                $script:Alt = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-pf64") -Version '8.3.25.1445' -Scenario @{ storages = $storages }
                $script:X86 = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-pf86") -Version '8.3.25.1445' -Scenario @{ storages = $storages }
            }
            Set-PlatformRoots $roots
            # Файл відповіді раннера лежить у воркспейсі всередині репозиторію: без виключення копія брудна.
            Add-Content -LiteralPath (Join-Path $repo '.git/info/exclude') -Value 'fake-platforms.json', 'fake-runner-journal.txt' -Encoding UTF8
            foreach ($w in @((Invoke-KitPreflight -RepoRoot $repo).Workspaces)) { Set-KitFakeRunnerPlatform -WorkspaceDir $w.FullPath -V8Path $script:Main.Path -Journal $script:Main }
            $repo
        }
        # Звичайний запуск: виняток — у $script:SyncError, Write-Host — у поверненому тексті.
        function script:Invoke-DumpSync {
            param([string]$Repo, [hashtable]$Params = @{})
            $script:SyncError = $null
            $script:SyncResult = $null
            & { try { $script:SyncResult = Invoke-KitSync -Context (New-KitTestContext -Repo $Repo) -RunnerPath $script:Runner @Params } catch { $script:SyncError = $_.Exception.Message } } 6>&1 | Out-String
        }
        function script:Get-Trailer {
            param([string]$Repo, [string]$Sha, [string]$Key)
            (git -C $Repo log -1 --format="%(trailers:key=$Key,valueonly)" $Sha | Where-Object { $_ }) -join ''
        }
        # Журнал платформи без викликів раннера (рядки runner:*): лише те, що робила сама платформа.
        function script:Get-PlatformOps {
            param($Platform)
            @(Get-KitFakePlatformCalls -Platform $Platform | Where-Object { $_.op -notlike 'runner:*' })
        }
        # Версії, які платформа оновила з репозиторію (UpdateCfg -v N), у порядку викликів.
        function script:Get-UpdatedVersions {
            param($Platform)
            @(Get-PlatformOps $Platform | Where-Object op -eq 'UpdateCfg' | ForEach-Object { if (($_.argv -join ' ') -match '-v (\d+)') { [int]$Matches[1] } })
        }
        # Платформа не робила нічого, крім звіту сховища (оновлення, вивантаження, прив'язка).
        function script:Assert-OnlyReports {
            param($Platform)
            @(Get-PlatformOps $Platform | Where-Object op -ne 'Report' | ForEach-Object op) | Should -BeNullOrEmpty
        }
    }

    AfterAll {
        Set-PlatformRoots $script:OrigRoots
    }

    BeforeEach {
        # Основну платформу воркспейсу дає раннер, а не Get-V8Path; Get-V8Path лишився лише для шляху ІНШОЇ платформи
        # (-Version). Шпигун без -Version кидає: виклик «основної» через нього — регресія. З -Version — справжня функція.
        Mock -ModuleName sync Get-V8Path {
            param($Version)
            if (-not $Version) { throw 'Get-V8Path без -Version: основну платформу має давати раннер' }
            & (Get-Command Get-V8Path -Module V8) -Version $Version
        }
        # Внутрішній Mock (не межа платформи): злиття в main не потрібне цим тестам.
        Mock -ModuleName sync Invoke-KitMainMerge { $true }
    }

    It 'зупинка: основна платформа не вивантажила v34 — текст із платформою, переліком і двома виходами, дзеркало на v33, worktree прибрано' {
        $repo = New-DumpRepo 'stop41' -Failure @{ op = 'DumpConfigToFiles'; version = 34; out = 'ПЛАТФОРМА-ВІДПОВІДЬ' }
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true }
        $script:SyncError | Should -BeLike '*34*не вивантажує*'
        $script:SyncError | Should -BeLike '*основна платформа 8.3.27.1644 не вивантажує*'
        $script:SyncError | Should -BeLike '*ПЛАТФОРМА-ВІДПОВІДЬ*'
        $script:SyncError | Should -BeLike '*x64: 8.3.27.1644 (основна), 8.3.25.1445*'
        $script:SyncError | Should -BeLike '*x86*8.3.25.1445*'
        $script:SyncError | Should -BeLike '*-DumpPlatform 8.3.25.1445 -ForVersion 34*'
        $script:SyncError | Should -BeLike '*-SkipVersion 34*'
        @($script:SyncError -split "`r?`n" | Where-Object { $_ -like '*-DumpPlatform 8.3.25.1445 -ForVersion 34*' }).Count | Should -Be 1
        @($script:SyncError -split "`r?`n" | Where-Object { $_ -like '*-DumpPlatform 8.3.27.1644*' }).Count | Should -Be 0
        $script:SyncError | Should -BeLike '*лишається на версії 33*'
        @(git -C $repo log --format=%H storage/base).Count | Should -Be 1
        Get-Trailer -Repo $repo -Sha 'storage/base' -Key 'Storage-Version' | Should -Be '33'
        Join-Path $repo 'build/sync/base/wt' | Should -Not -Exist
        Get-UpdatedVersions $script:Main | Should -Be @(34) -Because 'v35 не оновлювалась: зупинка на v34'
    }

    It 'зупинка без інших платформ — замість команд -DumpPlatform пояснення; -SkipVersion лишається' {
        $repo = New-DumpRepo 'stop41-alone' -OnlyMain -Failure @{ op = 'DumpConfigToFiles'; version = 34; out = 'ПЛАТФОРМА-ВІДПОВІДЬ' }
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true }
        $script:SyncError | Should -BeLike '*Інших платформ в оточенні немає*'
        $script:SyncError | Should -Not -BeLike '*-DumpPlatform*'
        $script:SyncError | Should -BeLike '*-SkipVersion 34*'
    }

    It 'Пропуск v34 активний, коміту ще не було, v35 падає — «не підтримується», дзеркало на v33, стандартних команд для v35 немає' {
        $repo = New-DumpRepo 'skip-then-fail' -Failure @{ op = 'DumpConfigToFiles'; version = 35; out = 'ПЛАТФОРМА-ВІДПОВІДЬ' }
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; SkipVersion = 34 }
        $script:SyncError | Should -BeLike '*не вивантажує*'
        $script:SyncError | Should -BeLike '*ПЛАТФОРМА-ВІДПОВІДЬ*'
        $script:SyncError | Should -BeLike '*x86*8.3.25.1445*'
        $script:SyncError | Should -BeLike '*у 1.3.1 не підтримується*'
        $script:SyncError | Should -BeLike '*лишилось на версії 33*'
        $script:SyncError | Should -Not -BeLike '*-ForVersion 35*'
        $script:SyncError | Should -Not -BeLike '*-SkipVersion 35*'
        @(git -C $repo log --format=%H storage/base).Count | Should -Be 1
        Get-Trailer -Repo $repo -Sha 'storage/base' -Key 'Storage-Version' | Should -Be '33'
    }

    It 'Суміжний випадок: -DumpPlatform … -ForVersion 34 закомітила v34, v35 падає — стандартні команди для v35' {
        $repo = New-DumpRepo 'dump-then-fail' -Failure @{ op = 'DumpConfigToFiles'; version = 35; out = 'ПЛАТФОРМА-ВІДПОВІДЬ' }
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; DumpPlatform = '8.3.25.1445'; ForVersion = 34 }
        @(git -C $repo log --format=%H storage/base).Count | Should -Be 2
        Get-Trailer -Repo $repo -Sha 'storage/base' -Key 'Storage-Version' | Should -Be '34'
        $script:SyncError | Should -BeLike '*-DumpPlatform 8.3.25.1445 -ForVersion 35*'
        $script:SyncError | Should -BeLike '*-SkipVersion 35*'
        $script:SyncError | Should -Not -BeLike '*не підтримується*'
    }

    It 'Пропуск v34 уже ліг у коміт v35, v36 падає — стандартні команди для v36 (гілка лише «ще не закомічено»)' {
        $repo = New-DumpRepo 'skip-commit-then-fail' -Versions @(34, 35, 36) -Failure @{ op = 'DumpConfigToFiles'; version = 36; out = 'ПЛАТФОРМА-ВІДПОВІДЬ' }
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; SkipVersion = 34 }
        $script:SyncError | Should -BeLike '*-ForVersion 36*'
        $script:SyncError | Should -Not -BeLike '*не підтримується*'
        Get-Trailer -Repo $repo -Sha 'storage/base' -Key 'Storage-Skipped' | Should -Be '34'
    }

    It 'зупинка, коли перелік платформ недоступний — відповідь платформи й вихід -SkipVersion все одно в тексті' {
        $repo = New-DumpRepo 'stop41-nolist' -Failure @{ op = 'DumpConfigToFiles'; version = 34; out = 'ПЛАТФОРМА-ВІДПОВІДЬ' }
        # Збій переліку не відтворити зміною коренів пошуку (Get-KitInstalledPlatforms ковтає помилки кореня) — Mock лишено лише тут.
        Mock -ModuleName sync Get-KitInstalledPlatforms { throw 'ПЕРЕЛІК-ЗЛАМАНО' }
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true }
        $script:SyncError | Should -BeLike '*не вивантажує*'
        $script:SyncError | Should -BeLike '*ПЛАТФОРМА-ВІДПОВІДЬ*'
        $script:SyncError | Should -BeLike '*(перелік платформ недоступний: ПЕРЕЛІК-ЗЛАМАНО)*'
        $script:SyncError | Should -BeLike '*-SkipVersion 34*'
        $script:SyncError | Should -Not -BeLike '*Інших платформ в оточенні немає*'
    }

    It '-SkipVersion 34: пропущена версія не потребує автора — невідомий автор v34 не зупиняє, коміт v35 є' {
        $repo = New-DumpRepo 'skip-unattributed' -Versions @(@{ version = 34; user = 'stranger' }, 35)
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; SkipVersion = 34 }
        $script:SyncError | Should -BeNullOrEmpty
        $shas = @(git -C $repo log --reverse --format=%H storage/base)
        $shas.Count | Should -Be 2
        Get-Trailer -Repo $repo -Sha $shas[1] -Key 'Storage-Version' | Should -Be '35'
    }

    It '-DumpPlatform 8.3.25.1445 -ForVersion 34 -Apply: v34 — через обрану платформу (x64), v35 — основною; трейлер лише в v34' {
        $repo = New-DumpRepo 'dump-for'
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; DumpPlatform = '8.3.25.1445'; ForVersion = 34 }
        $script:SyncError | Should -BeNullOrEmpty
        # Основна: звіт, v34 (UpdateCfg + .cf), v35 (UpdateCfg + вивантаження). Обрана (x64, не x86): лише LoadCfg .cf у свою ІБ і вивантаження v34.
        @(Get-PlatformOps $script:Main | ForEach-Object op) | Should -Be @('Report', 'UpdateCfg', 'DumpCfg', 'UpdateCfg', 'DumpConfigToFiles')
        Get-UpdatedVersions $script:Main | Should -Be @(34, 35)
        @(Get-PlatformOps $script:Alt | ForEach-Object op) | Should -Be @('CreateInfobase', 'LoadCfg', 'DumpConfigToFiles')
        Get-PlatformOps $script:X86 | Should -BeNullOrEmpty
        @(Get-PlatformOps $script:Alt | Where-Object { ($_.argv -join ' ') -like '*ConfigurationRepository*' }) | Should -BeNullOrEmpty -Because 'обрана платформа сховища не бачить'
        $shas = @(git -C $repo log --reverse --format=%H storage/base)
        $shas.Count | Should -Be 3
        Get-Trailer -Repo $repo -Sha $shas[1] -Key 'Storage-Dump-Platform' | Should -Be '8.3.25.1445'
        Get-Trailer -Repo $repo -Sha $shas[2] -Key 'Storage-Dump-Platform' | Should -BeNullOrEmpty
        (git -C $repo log -1 --format=%B $shas[1]) -join "`n" | Should -BeLike '*вивантажено платформою 8.3.25.1445 за рішенням людини; основна платформа — 8.3.27.1644*'
        $script:SyncResult.Synced[0].DumpedVia | Should -Be '8.3.25.1445'
    }

    It '-SkipVersion 34 -Apply: коміту v34 немає, v35 несе Storage-Skipped: 34, платформа для v34 не кликалась' {
        $repo = New-DumpRepo 'skip'
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; SkipVersion = 34 }
        $script:SyncError | Should -BeNullOrEmpty
        Get-UpdatedVersions $script:Main | Should -Be @(35) -Because 'v34 основна платформа не оновлювала'
        $shas = @(git -C $repo log --reverse --format=%H storage/base)
        $shas.Count | Should -Be 2
        Get-Trailer -Repo $repo -Sha $shas[1] -Key 'Storage-Version' | Should -Be '35'
        Get-Trailer -Repo $repo -Sha $shas[1] -Key 'Storage-Skipped' | Should -Be '34'
        @(git -C $repo log --format=%B storage/base | Where-Object { $_ -match '^Storage-Version: 34$' }).Count | Should -Be 0
        @($script:SyncResult.Synced[0].Skipped) | Should -Be @(34)
        $script:SyncResult.Synced[0].DumpedVia | Should -BeNullOrEmpty
    }

    It '-SkipVersion 35 (не перша неперенесена) — зупинка до будь-якої платформної дії' {
        $repo = New-DumpRepo 'skip-not-first'
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; SkipVersion = 35 }
        $script:SyncError | Should -BeLike '*-SkipVersion 35*не перша неперенесена версія*34*'
        Assert-OnlyReports $script:Main
        Get-PlatformOps $script:Alt | Should -BeNullOrEmpty
    }

    It '-SkipVersion 34, у звіті лише v34 — зупинка «дочекайтесь», платформа для оновлення не кликалась' {
        $repo = New-DumpRepo 'skip-last' -Versions @(34)
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; SkipVersion = 34 }
        $script:SyncError | Should -BeLike '*версія після 34*дочекайтесь*'
        (Get-PlatformOps $script:Main | Where-Object op -eq 'Report').Count | Should -BeGreaterThan 0 -Because 'контроль: звіт будувався'
        Assert-OnlyReports $script:Main
    }

    It '-ForVersion 35 -DumpPlatform … (не перша неперенесена) — зупинка до UpdateCfg' {
        $repo = New-DumpRepo 'for-not-first'
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; DumpPlatform = '8.3.25.1445'; ForVersion = 35 }
        $script:SyncError | Should -BeLike '*-ForVersion 35*не перша неперенесена версія*34*'
        Assert-OnlyReports $script:Main
        Get-PlatformOps $script:Alt | Should -BeNullOrEmpty
    }

    It '-DumpPlatform, якої немає в оточенні — зупинка з переліком, звіт не будувався' {
        $repo = New-DumpRepo 'no-such-platform'
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; DumpPlatform = '8.3.20.1'; ForVersion = 34 }
        $script:SyncError | Should -BeLike '*8.3.20.1 в оточенні немає*'
        $script:SyncError | Should -BeLike '*x64: 8.3.27.1644 (основна), 8.3.25.1445*'
        $script:SyncError | Should -BeLike '*x86: 8.3.25.1445*'
        Get-PlatformOps $script:Main | Should -BeNullOrEmpty
    }

    It '-DumpPlatform = основна платформа — зупинка «це і є основна платформа», звіт не будувався' {
        $repo = New-DumpRepo 'dump-is-main'
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; DumpPlatform = '8.3.27.1644'; ForVersion = 34 }
        $script:SyncError | Should -BeLike '*це і є основна платформа*'
        Get-PlatformOps $script:Main | Should -BeNullOrEmpty
    }

    It 'комбінації параметрів — зупинка на вході: <Name>' -ForEach @(
        @{ Name = '-DumpPlatform без -ForVersion'; Params = @{ Source = 'base'; DumpPlatform = '8.3.25.1445' }; Like = '*лише разом*' }
        @{ Name = '-ForVersion без -DumpPlatform'; Params = @{ Source = 'base'; ForVersion = 34 }; Like = '*лише разом*' }
        @{ Name = '-SkipVersion разом із -DumpPlatform/-ForVersion'; Params = @{ Source = 'base'; SkipVersion = 34; DumpPlatform = '8.3.25.1445'; ForVersion = 34 }; Like = '*взаємовиключні*' }
        @{ Name = '-SkipVersion без -Source'; Params = @{ SkipVersion = 34 }; Like = '*вкажіть -Source*' }
        @{ Name = '-DumpPlatform/-ForVersion без -Source'; Params = @{ DumpPlatform = '8.3.25.1445'; ForVersion = 34 }; Like = '*вкажіть -Source*' }
        @{ Name = '-SkipVersion 0'; Params = @{ Source = 'base'; SkipVersion = 0 }; Like = '*-SkipVersion*додатним*' }
        @{ Name = '-ForVersion 0'; Params = @{ Source = 'base'; DumpPlatform = '8.3.25.1445'; ForVersion = 0 }; Like = '*-ForVersion*додатним*' }
    ) {
        $repo = New-DumpRepo ('combo-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
        $null = Invoke-DumpSync -Repo $repo -Params $Params
        $script:SyncError | Should -BeLike $Like
        Get-PlatformOps $script:Main | Should -BeNullOrEmpty -Because 'ні звіт, ні оновлення'
        Get-PlatformOps $script:Alt | Should -BeNullOrEmpty
    }

    It '-DumpPlatform для розширення — зупинка «не підтримується в 1.3.1», звіт не будувався' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'ext-dump') -WithHooks -WithGitignore -WithAgentBase
        $sd = Join-Path $TestDrive 'ext-dump-storage'; New-Item -ItemType Directory -Path $sd -Force | Out-Null
        Set-Content -LiteralPath (Join-Path $repo 'v8storagekit.local.yaml') -Encoding UTF8 -Value (@('storages:', "  Alpha_SMB: '$sd'") -join "`n")
        $script:Main = New-KitFakePlatform -Root (Join-Path $TestDrive 'ext-dump-pf64') -Version '8.3.27.1644' -Scenario @{ storages = @(@{ path = $sd; versions = @(New-StorageVersion 34) }) }
        $script:Alt = New-KitFakePlatform -Root (Join-Path $TestDrive 'ext-dump-pf64') -Version '8.3.25.1445' -Scenario @{ storages = @(@{ path = $sd; versions = @(New-StorageVersion 34) }) }
        Set-PlatformRoots ([ordered]@{ x64 = $script:Main.PlatformRoot; x86 = (Join-Path $TestDrive 'ext-dump-pf86\1cv8') })
        Add-Content -LiteralPath (Join-Path $repo '.git/info/exclude') -Value 'fake-platforms.json', 'fake-runner-journal.txt' -Encoding UTF8
        foreach ($w in @((Invoke-KitPreflight -RepoRoot $repo).Workspaces)) { Set-KitFakeRunnerPlatform -WorkspaceDir $w.FullPath -V8Path $script:Main.Path -Journal $script:Main }
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'Alpha_SMB'; Apply = $true; DumpPlatform = '8.3.25.1445'; ForVersion = 34 }
        $script:SyncError | Should -BeLike '*не підтримується в 1.3.1*'
        Get-PlatformOps $script:Main | Should -BeNullOrEmpty
        Get-PlatformOps $script:Alt | Should -BeNullOrEmpty
    }

    It 'прев''ю -DumpPlatform … -ForVersion 34: у переліку «платформою 8.3.25.1445» лише біля v34; обрана платформа не кликається' {
        $repo = New-DumpRepo 'preview-for'
        $text = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; DumpPlatform = '8.3.25.1445'; ForVersion = 34 }
        $script:SyncError | Should -BeNullOrEmpty
        $lines = @($text -split "`r?`n")
        @($lines | Where-Object { $_ -match 'v34 ' -and $_ -like '*платформою 8.3.25.1445*' }).Count | Should -Be 1
        @($lines | Where-Object { $_ -match 'v35 ' -and $_ -like '*платформою*' }).Count | Should -Be 0
        (Get-PlatformOps $script:Main | Where-Object op -eq 'Report').Count | Should -BeGreaterThan 0 -Because 'контроль: прогін дійшов до платформи'
        Assert-OnlyReports $script:Main
        Get-PlatformOps $script:Alt | Should -BeNullOrEmpty
        (Get-KitFakePlatformCalls -Platform $script:Main | Where-Object op -eq 'runner:platforms').Count | Should -Be 1 -Because 'основна платформа — від раннера, один раз на воркспейс'
        Should -Invoke -ModuleName sync Get-V8Path -Times 0 -Exactly -Scope It   # шлях обраної платформи потрібен лише з -Apply
    }

    It 'прев''ю -SkipVersion 34: v34 позначено «буде пропущено», платформа не кликається' {
        $repo = New-DumpRepo 'preview-skip'
        $text = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; SkipVersion = 34 }
        $script:SyncError | Should -BeNullOrEmpty
        $lines = @($text -split "`r?`n")
        @($lines | Where-Object { $_ -match 'v34 ' -and $_ -like '*буде пропущено*' }).Count | Should -Be 1
        Assert-OnlyReports $script:Main
    }

    It '-SkipVersion 34 -MaxVersions 1: пропущена версія не рахується — коміт рівно v35, v36 лишається' {
        $repo = New-DumpRepo 'skip-max' -Versions @(34, 35, 36)
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; SkipVersion = 34; MaxVersions = 1 }
        $script:SyncError | Should -BeNullOrEmpty
        $shas = @(git -C $repo log --reverse --format=%H storage/base)
        $shas.Count | Should -Be 2
        Get-Trailer -Repo $repo -Sha $shas[1] -Key 'Storage-Version' | Should -Be '35'
        Get-Trailer -Repo $repo -Sha $shas[1] -Key 'Storage-Skipped' | Should -Be '34'
        Get-UpdatedVersions $script:Main | Should -Be @(35)
        (Get-PlatformOps $script:Main | Where-Object op -eq 'DumpConfigToFiles').Count | Should -Be 1
    }

    It 'щасливий шлях без нових параметрів: ні Get-V8Path, ні Get-KitInstalledPlatforms не кликаються' {
        $repo = New-DumpRepo 'plain'
        # Шпигун над справжньою функцією: у фальшивої платформи виклик пошуку платформ не видно.
        Mock -ModuleName sync Get-KitInstalledPlatforms { & (Get-Command Get-KitInstalledPlatforms -Module V8) @PSBoundParameters }
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true }
        $script:SyncError | Should -BeNullOrEmpty
        Get-UpdatedVersions $script:Main | Should -Be @(34, 35)
        (Get-PlatformOps $script:Main | Where-Object op -eq 'DumpConfigToFiles').Count | Should -Be 2
        Get-PlatformOps $script:Alt | Should -BeNullOrEmpty
        Should -Invoke -ModuleName sync Get-V8Path -Times 0 -Exactly -Scope It
        Should -Invoke -ModuleName sync Get-KitInstalledPlatforms -Times 0 -Exactly -Scope It
        $script:SyncResult.Synced[0].DumpedVia | Should -BeNullOrEmpty
        @($script:SyncResult.Synced[0].Skipped).Count | Should -Be 0
    }
}
