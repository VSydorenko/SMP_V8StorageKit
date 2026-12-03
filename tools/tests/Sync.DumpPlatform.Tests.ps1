#Requires -Version 7
Describe 'kit sync — версія, яку основна платформа не вивантажує: зупинка або -SkipVersion; -DumpPlatform/-ForVersion не приймаються, другої бази kit не створює (фальшива платформа)' {
    # kit sync виконує kit.exe підпроцесом (Invoke-KitSyncCli); платформи й раннер — фальшиві процеси: основна платформа
    # воркспейсу (її віддає фальшивий раннер) і друга встановлена платформа, якої kit не кличе (контроль «тимчасової бази
    # немає») — окремі копії фальшивої платформи зі своїми сценарієм і журналом; сховище base має версії 34, 35 (і 36) у сценарії обох. «Установлені платформи» шукаються в
    # коренях, які тест передає явними параметрами -PlatformRoot (x64) і -PlatformRootX86 — це корені цих копій; код пошуку
    # справжній. Збій вивантаження — `failures` сценарію. Mock немає. Основна платформа — від раннера (приманка в корені
    # x64 лишається без викликів), друга платформа не кликається ніколи (її журнал порожній); збій переліку платформ у тексті зупинки — Rust unit-тест форматера зупинки.
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        $script:Runner = Get-KitFakeRunnerPath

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
        # 8.3.25.1445 x64 (друга, не кликається) і 8.3.25.1445 x86; -OnlyMain — лише основна. $Failure — запис
        # failures основної платформи. Платформи — в $script:Main, $script:Alt, $script:X86; корені пошуку — в $script:Roots.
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
            $script:Roots = @{ PlatformRoot = $script:Main.PlatformRoot; PlatformRootX86 = (Join-Path $TestDrive "$Name-pf86\1cv8") }
            if (-not $OnlyMain) {
                $script:Alt = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-pf64") -Version '8.3.25.1445' -Scenario @{ storages = $storages }
                $script:X86 = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-pf86") -Version '8.3.25.1445' -Scenario @{ storages = $storages }
            }
            # Файл відповіді раннера лежить у воркспейсі всередині репозиторію: без виключення копія брудна.
            Add-Content -LiteralPath (Join-Path $repo '.git/info/exclude') -Value 'fake-platforms.json', 'fake-runner-journal.txt' -Encoding UTF8
            foreach ($w in @(Get-KitFakeWorkspaceDirs -Repo $repo)) { Set-KitFakeRunnerPlatform -WorkspaceDir $w -V8Path $script:Main.Path -Journal $script:Main }
            $repo
        }
        # Звичайний запуск: текст зупинки (stderr) — у $script:SyncError, stdout — у поверненому тексті, результат — в $script:SyncResult.
        function script:Invoke-DumpSync {
            param([string]$Repo, [hashtable]$Params = @{})
            $p = @{} + $script:Roots; foreach ($k in $Params.Keys) { $p[$k] = $Params[$k] }
            $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $Repo -Params $p -Separate
            $script:SyncResult = $r
            $script:SyncError = if ($r.ExitCode -ne 0) { $r.Err } else { $null }
            $r.Out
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

    It 'зупинка: основна платформа не вивантажила v34 — текст із платформою, переліком і двома виходами, дзеркало на v33, worktree прибрано' {
        $repo = New-DumpRepo 'stop41' -Failure @{ op = 'DumpConfigToFiles'; version = 34; out = 'ПЛАТФОРМА-ВІДПОВІДЬ' }
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true }
        $script:SyncResult.ExitCode | Should -Be 1
        $script:SyncError | Should -BeLike '*sync: ERROR*'
        $script:SyncError | Should -BeLike '*34*не вивантажує*'
        $script:SyncError | Should -BeLike '*основна платформа 8.3.27.1644 не вивантажує*'
        $script:SyncError | Should -BeLike '*ПЛАТФОРМА-ВІДПОВІДЬ*'
        $script:SyncError | Should -BeLike '*x64: 8.3.27.1644 (основна), 8.3.25.1445*'
        $script:SyncError | Should -BeLike '*x86*8.3.25.1445*'
        $script:SyncError | Should -BeLike '*-SkipVersion 34*'
        $script:SyncError | Should -Not -BeLike '*-DumpPlatform*'
        $script:SyncError | Should -Not -BeLike '*-ForVersion*'
        $script:SyncError | Should -BeLike '*лишається на версії 33*'
        @(git -C $repo log --format=%H storage/base).Count | Should -Be 1
        Get-Trailer -Repo $repo -Sha 'storage/base' -Key 'Storage-Version' | Should -Be '33'
        Join-Path $repo 'build/sync/base/wt' | Should -Not -Exist
        Get-UpdatedVersions $script:Main | Should -Be @(34) -Because 'v35 не оновлювалась: зупинка на v34'
        Get-PlatformOps $script:Alt | Should -BeNullOrEmpty -Because 'інша платформа не кликається: тимчасової бази kit не створює'
        Join-Path $repo 'build/sync/base/alt-ib' | Should -Not -Exist
    }

    It 'Пропуск v34 активний, коміту ще не було, v35 падає — «не підтримується», дзеркало на v33, стандартних команд для v35 немає' {
        $repo = New-DumpRepo 'skip-then-fail' -Failure @{ op = 'DumpConfigToFiles'; version = 35; out = 'ПЛАТФОРМА-ВІДПОВІДЬ' }
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; SkipVersion = 34 }
        $script:SyncError | Should -BeLike '*не вивантажує*'
        $script:SyncError | Should -BeLike '*ПЛАТФОРМА-ВІДПОВІДЬ*'
        $script:SyncError | Should -BeLike '*у 1.3.1 не підтримується*'
        $script:SyncError | Should -BeLike '*лишилось на версії 33*'
        $script:SyncError | Should -Not -BeLike '*-ForVersion 35*'
        $script:SyncError | Should -Not -BeLike '*-SkipVersion 35*'
        @(git -C $repo log --format=%H storage/base).Count | Should -Be 1
        Get-Trailer -Repo $repo -Sha 'storage/base' -Key 'Storage-Version' | Should -Be '33'
    }

    It 'Пропуск v34 уже ліг у коміт v35, v36 падає — стандартні команди для v36 (гілка лише «ще не закомічено»)' {
        $repo = New-DumpRepo 'skip-commit-then-fail' -Versions @(34, 35, 36) -Failure @{ op = 'DumpConfigToFiles'; version = 36; out = 'ПЛАТФОРМА-ВІДПОВІДЬ' }
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; SkipVersion = 34 }
        $script:SyncError | Should -BeLike '*-SkipVersion 36*'
        $script:SyncError | Should -Not -BeLike '*-DumpPlatform*'
        $script:SyncError | Should -Not -BeLike '*не підтримується*'
        Get-Trailer -Repo $repo -Sha 'storage/base' -Key 'Storage-Skipped' | Should -Be '34'
    }

    # Збій переліку платформ у тексті зупинки (відповідь платформи й вихід -SkipVersion лишаються) чорною скринькою не відтворити: пошук платформ ковтає помилки коренів. Перевіряє Rust unit-тест
    # форматера зупинки дампу (rust/src/sync.rs, фаза 2).

    It '-SkipVersion 34: пропущена версія не потребує автора — невідомий автор v34 не зупиняє, коміт v35 є' {
        $repo = New-DumpRepo 'skip-unattributed' -Versions @(@{ version = 34; user = 'stranger' }, 35)
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; SkipVersion = 34 }
        $script:SyncError | Should -BeNullOrEmpty
        $shas = @(git -C $repo log --reverse --format=%H storage/base)
        $shas.Count | Should -Be 2
        Get-Trailer -Repo $repo -Sha $shas[1] -Key 'Storage-Version' | Should -Be '35'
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
        Get-Trailer -Repo $repo -Sha $shas[1] -Key 'Storage-Dump-Platform' | Should -BeNullOrEmpty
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

    It 'параметр -<Name> не приймається: код 2, помилка виклику, платформа не кликалась, другої бази немає' -ForEach @(
        @{ Name = 'DumpPlatform'; Params = @{ Source = 'base'; Apply = $true; DumpPlatform = '8.3.25.1445' } }
        @{ Name = 'ForVersion'; Params = @{ Source = 'base'; Apply = $true; ForVersion = 34 } }
    ) {
        $repo = New-DumpRepo ('gone-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
        $null = Invoke-DumpSync -Repo $repo -Params $Params
        $script:SyncResult.ExitCode | Should -Be 2
        $script:SyncError | Should -BeLike "*невідомий параметр -$Name*"
        Get-PlatformOps $script:Main | Should -BeNullOrEmpty -Because 'ні звіт, ні оновлення'
        Get-PlatformOps $script:Alt | Should -BeNullOrEmpty
        @(git -C $repo log --format=%H storage/base).Count | Should -Be 1
    }

    It 'комбінації параметрів — зупинка на вході: <Name>' -ForEach @(
        @{ Name = '-SkipVersion без -Source'; Params = @{ SkipVersion = 34 }; Like = '*вкажіть -Source*' }
        @{ Name = '-SkipVersion 0'; Params = @{ Source = 'base'; SkipVersion = 0 }; Like = '*-SkipVersion*додатним*' }
    ) {
        $repo = New-DumpRepo ('combo-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
        $null = Invoke-DumpSync -Repo $repo -Params $Params
        $script:SyncResult.ExitCode | Should -Be 1
        $script:SyncError | Should -BeLike $Like
        Get-PlatformOps $script:Main | Should -BeNullOrEmpty -Because 'ні звіт, ні оновлення'
        Get-PlatformOps $script:Alt | Should -BeNullOrEmpty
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

    It 'щасливий шлях: основна платформа — від раннера (приманка в корені x64 не кликається), іншої платформи й тимчасової бази немає' {
        $repo = New-DumpRepo 'plain'
        # Приманка: платформа тієї версії, яку знайшов би пошук за типовим коренем x64 (8.3.27.1644), але не та, що в раннера.
        $decoy = New-KitFakePlatform -Root (Join-Path $TestDrive 'plain-decoy') -Version '8.3.27.1644' -Scenario @{}
        $null = Invoke-DumpSync -Repo $repo -Params @{ Source = 'base'; Apply = $true; PlatformRoot = $decoy.PlatformRoot }
        $script:SyncError | Should -BeNullOrEmpty
        Get-UpdatedVersions $script:Main | Should -Be @(34, 35)
        (Get-PlatformOps $script:Main | Where-Object op -eq 'DumpConfigToFiles').Count | Should -Be 2
        Get-PlatformOps $script:Alt | Should -BeNullOrEmpty
        Get-PlatformOps $decoy | Should -BeNullOrEmpty -Because 'основну платформу дає раннер, а не пошук за коренем'
        Join-Path $repo 'build/sync/base/alt-ib' | Should -Not -Exist
        $shas = @(git -C $repo log --reverse --format=%H storage/base)
        Get-Trailer -Repo $repo -Sha $shas[-1] -Key 'Storage-Dump-Platform' | Should -BeNullOrEmpty
        Get-Trailer -Repo $repo -Sha $shas[-1] -Key 'Storage-Skipped' | Should -BeNullOrEmpty
    }
}
