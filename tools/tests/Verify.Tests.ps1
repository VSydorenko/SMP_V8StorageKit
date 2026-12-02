#Requires -Version 7
# kit verify виконує kit.exe (ADR-0027 п. 3, #240): тести — чорна скринька через Invoke-KitCommand (stdout+stderr, код виходу,
# git-стан, журнал фальшивої платформи й раннера). Об'єктів, що їх повертала Invoke-KitVerify, більше немає.
Describe 'kit verify — штатні зупинки до платформи' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        function script:Invoke-Verify {
            param([string]$Repo, [string[]]$More = @())
            Invoke-KitCommand -Kit $script:Kit -Command 'verify' -Repo $Repo -More $More
        }
    }

    It 'дзеркала ще немає — зупинка «sync», build/verify не створено' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'no-mirror') -WithHooks
        $r = Invoke-Verify -Repo $repo
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*storage/Alpha_SMB*sync*'
        # Зупинка про дзеркало не стосується -Ref — префікса з ім'ям -Ref і sha не має бути.
        $r.Output | Should -Not -Match "-Ref 'main' \(коміт"
        Join-Path $repo 'build/verify' | Should -Not -Exist
    }

    It 'дзеркало є, але main його не зливав — зупинка «sync» до платформи' {
        # '*ніколи не зливав*storage/Alpha_SMB*' — точний підрядок штатної зупинки; відмова «невідома команда» його не має.
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'unmerged') -WithHooks
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' -FileName 'a.xml' -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
        $r = Invoke-Verify -Repo $repo
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*ніколи не зливав*storage/Alpha_SMB*'
        # Зупинка називає і ім'я -Ref (як його дала людина чи типове), і sha, з яким працювала команда.
        $r.Output | Should -Match "-Ref 'main' \(коміт [0-9a-f]{40}\)" -Because 'діагностика мусить показати ім''я -Ref, не лише sha'
        Join-Path $repo 'build/verify' | Should -Not -Exist
    }

    It 'без джерел truth: storage — код 0 і пояснення' {
        $ws = [ordered]@{ 'epf' = @{ Sets = @(@{ Name = 'tools'; Type = 'EXTERNAL_DATA_PROCESSORS'; Path = 'src' }) } }
        $r = Invoke-Verify -Repo (New-KitFakeRepo -Root (Join-Path $TestDrive 'none') -Workspaces $ws -WithHooks)
        $r.ExitCode | Should -Be 0
        $r.Output | Should -BeLike '*truth: storage*'
    }

    It '-Ref невідомий — зупинка з його ім''ям' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'bad-ref') -WithHooks
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' -FileName 'a.xml' -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
        $r = Invoke-Verify -Repo $repo -More @('-Ref', 'nope')
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike "*'nope'*"
    }

    It 'бази агента немає — verify зупиняється з рецептом, не створивши build/verify' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'verify-no-base') -WithHooks
        New-Item -ItemType Directory -Force -Path (Join-Path (Split-Path -Parent $repo) 'no-such-storage-Alpha_SMB') | Out-Null
        # Спільний предок 'main' і 'storage/Alpha_SMB' мусить нести валідний трейлер Storage-Version, інакше verify зупиниться
        # на «Розбір: kit check» ще до резолву бази агента.
        git -C $repo commit -q --allow-empty -m 'версія' -m "Storage-Source: Alpha_SMB`nStorage-Version: 1" 2>&1 | Out-Null
        git -C $repo branch 'storage/Alpha_SMB' 2>&1 | Out-Null
        $r = Invoke-Verify -Repo $repo
        $r.ExitCode | Should -Be 1
        $r.Output   | Should -BeLike '*v8storagekit:infobase-agent*'
        Join-Path $repo 'build/verify/Alpha_SMB' | Should -Not -Exist
    }

    It '-Version 0 поза git-репозиторієм — помилка виклику до префлайту, код 2' {
        # Без перевірки до префлайту код залежав би від стану репозиторію: тут префлайт зупинив би кодом 1.
        $dir = Join-Path $TestDrive 'validate-nogit'
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        $r = Invoke-Verify -Repo $dir -More @('-Version', '0')
        $r.ExitCode | Should -Be 2 -Because $r.Output
        $r.Output | Should -BeLike '*-Version*'
        $r.Output | Should -Not -BeLike '*.git*'
    }

    It 'поза git-репозиторієм — зупинка префлайту, код 1, перший рядок stderr verify: ERROR' {
        $dir = Join-Path $TestDrive 'preflight-nogit'
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        $r = Invoke-Verify -Repo $dir
        $r.ExitCode | Should -Be 1 -Because $r.Output
        $r.Output | Should -BeLike '*verify: ERROR*'
    }

    It '-Version без числа — помилка виклику (код 2) з поясненням, а не тиха звірка проти версії 1' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'bad-version') -WithHooks
        $r = Invoke-Verify -Repo $repo -More @('-Version', '-Ref', 'main')
        $r.ExitCode | Should -Be 2
        $r.Output | Should -BeLike '*-Version*значення*'
    }
}

Describe 'kit verify — щасливий шлях і звірка (фальшива платформа й раннер)' {
    # Платформа й раннер — фальшиві процеси: версії сховища й файли вивантаження — у сценарії фальшивої платформи, раннер —
    # -RunnerPath; «викликалось / не викликалось / з яким argv» — журнал платформи (Get-KitFakePlatformCalls). Моків немає.
    # Вердикт, списки розбіжностей, крок вирівнювання — текст stdout; Merged — git-стан після -Apply.
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $libDir = (Resolve-Path "$PSScriptRoot/../lib").Path
        $order = Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8 |
            ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') }
        foreach ($name in $order) { Import-Module (Join-Path $libDir "$name.psm1") -Force }
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit2')
        $script:Runner = Get-KitFakeRunnerPath

        function script:Invoke-V {
            param([string]$Repo, [string[]]$More = @())
            Invoke-KitCommand -Kit $script:Kit -Command 'verify' -Repo $Repo -More (@('-RunnerPath', $script:Runner) + $More)
        }
        function script:New-VerifyStorage {
            param([string]$Dir, [System.Collections.IDictionary]$Files, [int]$Version = 1)
            @{ path = $Dir; versions = @(@{ version = $Version; user = 'gitbot'; date = '01.01.2026'; time = '09:00:00'; comment = 'версія'; files = $Files }) }
        }
        # -Hooks: дії, які фальшива платформа виконує одразу після операції (@{ op; run = @(argv…) }) — так тест робить чужий
        # коміт у вікні між вивантаженням і експортом дерева.
        function script:Use-VerifyPlatform {
            param([string]$Repo, [string]$Name, [object[]]$Storages, [object[]]$Failures = @(), [object[]]$Hooks = @(), [string]$Version = '8.3.27.9999')
            $scenario = @{ storages = @($Storages) }
            if ($Failures.Count -gt 0) { $scenario.failures = @($Failures) }
            if ($Hooks.Count -gt 0) { $scenario.hooks = @($Hooks) }
            $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-platform") -Scenario $scenario -Version $Version
            Add-Content -LiteralPath (Join-Path $Repo '.git/info/exclude') -Value @('fake-platforms.json', 'fake-runner-journal.txt') -Encoding UTF8
            foreach ($ws in @((Invoke-KitPreflight -RepoRoot $Repo).Workspaces)) {
                Set-KitFakeRunnerPlatform -WorkspaceDir $ws.FullPath -V8Path $script:Platform.Path -Journal $script:Platform
            }
        }
        function script:Get-Ops { param([string]$Op) @(Get-KitFakePlatformCalls -Platform $script:Platform | Where-Object op -eq $Op) }
        function script:Set-VerifyStorageDir {
            param([string]$Repo, [string]$Name, [string]$Key = 'Alpha_SMB')
            $dir = Join-Path $TestDrive "$Name-storage"
            New-Item -ItemType Directory -Path $dir -Force | Out-Null
            Set-Content -LiteralPath (Join-Path $Repo 'v8storagekit.local.yaml') -Encoding UTF8 -Value (@('storages:', "  ${Key}: '$dir'") -join "`n")
            $dir
        }
        function script:Get-Lines { param([string]$Text) @($Text -split "`r?`n" | Where-Object { $_.Trim() }) }
    }

    It 'жоден файл не позначений binary — verify доходить до вердикту equal, платформа зроблена рівно двічі' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'mock-happy') -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        $content = New-KitFakeConfigurationXml -Name 'Alpha_SMB'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
            -FileName 'Configuration.xml' -Content $content -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'mock-happy'
        Use-VerifyPlatform -Repo $repo -Name 'mock-happy' -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $content }))

        $r = Invoke-V -Repo $repo -More @('-Ref', 'storage/Alpha_SMB')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        ([regex]::Matches($r.Output, 'Джерело:')).Count | Should -Be 1
        $r.Output | Should -BeLike '*Вердикт: equal*'
        (Get-Ops 'UpdateCfg').Count | Should -Be 1
        (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1
        @(Get-KitFakePlatformCalls -Platform $script:Platform | Where-Object { $_.op -notlike 'runner:*' } | ForEach-Object op) |
            Should -Be @('UpdateCfg', 'DumpConfigToFiles')
        (Get-Ops 'runner:platforms').Count | Should -Be 1
        (Get-Ops 'runner:agent').Count | Should -Be 1
        Join-Path $repo 'build/verify/Alpha_SMB/ib' | Should -Not -Exist
        (Get-Ops 'CreateInfobase').Count | Should -Be 0
    }

    It '#26: verify передає пароль бази агента в UpdateCfg і DumpConfigToFiles' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'mock-pwd') -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        Set-KitFakeAgentBase -Repo $repo -Connection 'File=build/ib' -User 'agent' -Password 'V3rify-pw'
        $content = New-KitFakeConfigurationXml -Name 'Alpha_SMB'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
            -FileName 'Configuration.xml' -Content $content -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'mock-pwd'
        Use-VerifyPlatform -Repo $repo -Name 'mock-pwd' -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $content }))
        $r = Invoke-V -Repo $repo -More @('-Ref', 'storage/Alpha_SMB')
        foreach ($op in 'UpdateCfg', 'DumpConfigToFiles') {
            $calls = Get-Ops $op
            $calls.Count | Should -Be 1 -Because $op
            $argv = [string[]]$calls[0].argv
            $argv[[array]::IndexOf($argv, '/P') + 1] | Should -BeExactly 'V3rify-pw' -Because $op
            $argv[[array]::IndexOf($argv, '/N') + 1] | Should -BeExactly 'agent' -Because $op
        }
        $r.Output | Should -Not -BeLike '*V3rify-pw*' -Because 'пароль не друкується'
    }

    It 'junction у робочій теці build/verify/Alpha_SMB — зупинка до платформи, ціль посилання ціла' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'mock-junction') -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        $content = New-KitFakeConfigurationXml -Name 'Alpha_SMB'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
            -FileName 'Configuration.xml' -Content $content -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'mock-junction'
        Use-VerifyPlatform -Repo $repo -Name 'mock-junction' -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $content }))
        $target = Join-Path $TestDrive 'mock-junction-target'
        New-Item -ItemType Directory -Path $target -Force | Out-Null
        Set-Content -LiteralPath (Join-Path $target 'keep.txt') -Value 'чужа ціль' -Encoding UTF8
        New-Item -ItemType Directory -Path (Join-Path $repo 'build/verify') -Force | Out-Null
        New-Item -ItemType Junction -Path (Join-Path $repo 'build/verify/Alpha_SMB') -Target $target | Out-Null
        $r = Invoke-V -Repo $repo -More @('-Ref', 'storage/Alpha_SMB')
        $r.ExitCode | Should -Be 1 -Because $r.Output
        $r.Output | Should -BeLike '*verify: ERROR*є посиланням*'
        (Get-Content -LiteralPath (Join-Path $target 'keep.txt') -Raw).Trim() | Should -Be 'чужа ціль'
        (Get-Ops 'UpdateCfg').Count | Should -Be 0
    }

    It 'платформа відповіла на UpdateCfg: <Case> — зупинка (код 1) і текст зупинки, вивантаження не було' -ForEach @(
        @{ Case = 'ліцензія (рос.)'; Out = 'Не удалось получить лицензию'; Like = '*Платформа повідомила про проблему з ліцензією*Не удалось получить лицензию*' }
        @{ Case = 'HASP'; Out = 'Ошибка: HASP-ключ не найден'; Like = '*Платформа повідомила про проблему з ліцензією*HASP-ключ*' }
        @{ Case = 'база зайнята'; Out = 'Информационная база уже открыта Конфигуратором'; Like = '*зайнята*Закрийте Конфігуратор*Платформа відповіла: Информационная база уже открыта Конфигуратором*' }
        @{ Case = 'база зайнята (англ.)'; Out = 'Failed to lock the infobase exclusively'; Like = '*зайнята*Закрийте Конфігуратор*Failed to lock the infobase exclusively*' }
    ) {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive "mock-stop-$($Case.GetHashCode())") -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        $content = New-KitFakeConfigurationXml -Name 'Alpha_SMB'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
            -FileName 'Configuration.xml' -Content $content -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name "mock-stop-$($Case.GetHashCode())"
        Use-VerifyPlatform -Repo $repo -Name "mock-stop-$($Case.GetHashCode())" `
            -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $content })) `
            -Failures @(@{ op = 'UpdateCfg'; exit = 1; out = $Out })
        $r = Invoke-V -Repo $repo -More @('-Ref', 'storage/Alpha_SMB')
        $r.ExitCode | Should -Be 1 -Because $r.Output
        $r.Output | Should -BeLike $Like
        (Get-Ops 'UpdateCfg').Count | Should -Be 1
        (Get-Ops 'DumpConfigToFiles').Count | Should -Be 0 -Because 'зупинка до вивантаження'
    }

    It 'основна платформа не вивантажує версію — власний текст verify без порад sync; прив''язки немає й знімати нічого' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'mock-dumpfail') -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        $content = New-KitFakeConfigurationXml -Name 'Alpha_SMB'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
            -FileName 'Configuration.xml' -Content $content -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'mock-dumpfail'
        Use-VerifyPlatform -Repo $repo -Name 'mock-dumpfail' -Version '8.3.27.1644' `
            -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $content })) `
            -Failures @(@{ op = 'DumpConfigToFiles'; exit = 1; out = 'ПЛАТФОРМА-ВІДПОВІДЬ' })
        $r = Invoke-V -Repo $repo -More @('-Ref', 'storage/Alpha_SMB')
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*Версію 1 основна платформа 8.3.27.1644 не вивантажує*'
        $r.Output | Should -BeLike '*verify на ній неможливий*'
        $r.Output | Should -BeLike '*ПЛАТФОРМА-ВІДПОВІДЬ*'
        $r.Output | Should -Not -BeLike '*-DumpPlatform*'
        $r.Output | Should -Not -BeLike '*-SkipVersion*'
        (Get-Ops 'UpdateCfg').Count | Should -Be 1 -Because 'контроль: збій саме на вивантаженні, оновлення пройшло'
        (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1
        # Прив'язки до сховища verify не робить: kit у сховище не пише (шапка модуля platform).
        (Get-Ops 'Bind').Count | Should -Be 0
        (Get-Ops 'Unbind').Count | Should -Be 0
    }

    It 'клієнтська основна конфігурація: .cf у дампі не дає «тільки в дампі» — equal' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'verify-supply') -Workspaces (New-KitClientWorkspaces) -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        $bin = 'bin-of-release-1-bytes-over-sixteen'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/base' -RepoPath 'Client_UNF/cf/src' -FileName 'Configuration.xml' -Content '<x/>' -Trailers @('Storage-Source: base', 'Storage-Version: 1')
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/base' -RepoPath 'Client_UNF/cf/src' -FileName 'Ext/ParentConfigurations.bin' -Content $bin -Trailers @('Storage-Source: base', 'Storage-Version: 2')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'verify-supply' -Key 'base'
        Use-VerifyPlatform -Repo $repo -Name 'verify-supply' -Storages @(New-VerifyStorage $storageDir ([ordered]@{
            'Configuration.xml' = '<x/>'; 'Ext/ParentConfigurations.bin' = $bin; 'Ext/ParentConfigurations/Vendor.cf' = 'cf' }) -Version 2)
        $r = Invoke-V -Repo $repo -More @('-Source', 'base', '-Ref', 'storage/base')
        $r.Output | Should -Not -BeLike '*Vendor.cf*'
        $r.Output | Should -BeLike '*Вердикт: equal*'
        $r.ExitCode | Should -Be 0
    }

    It 'клієнтська основна конфігурація: змінений .bin — Content (ознаки підтримки порівнюються), ref-ahead' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'verify-supply-bin') -Workspaces (New-KitClientWorkspaces) -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/base' -RepoPath 'Client_UNF/cf/src' -FileName 'Configuration.xml' -Content '<x/>' -Trailers @('Storage-Source: base', 'Storage-Version: 1')
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/base' -RepoPath 'Client_UNF/cf/src' -FileName 'Ext/ParentConfigurations.bin' -Content 'bin-of-release-1-bytes-over-sixteen' -Trailers @('Storage-Source: base', 'Storage-Version: 2')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'verify-supply-bin' -Key 'base'
        Use-VerifyPlatform -Repo $repo -Name 'verify-supply-bin' -Storages @(New-VerifyStorage $storageDir ([ordered]@{
            'Configuration.xml' = '<x/>'; 'Ext/ParentConfigurations.bin' = 'bin-of-release-2-bytes-over-sixteen'; 'Ext/ParentConfigurations/Vendor.cf' = 'cf' }) -Version 2)
        $r = Invoke-V -Repo $repo -More @('-Source', 'base', '-Ref', 'storage/base')
        $r.Output | Should -BeLike '*змістовні розбіжності (1):*Ext/ParentConfigurations.bin*'
        $r.Output | Should -Not -BeLike '*Vendor.cf*'
        $r.Output | Should -BeLike '*Вердикт: ref-ahead*'
        $r.ExitCode | Should -Be 4
    }

    It 'розширення клієнтського воркспейсу (Доработки) — equal, вивантаження з -Extension' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'verify-client-ext') -Workspaces (New-KitClientWorkspaces) -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        $extXml = New-KitFakeConfigurationXml -Name 'Доработки'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Доработки' -RepoPath 'Client_UNF/cfe/Доработки/src' -FileName 'Configuration.xml' -Content $extXml -Trailers @('Storage-Source: Доработки', 'Storage-Version: 1')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'verify-client-ext' -Key 'Доработки'
        Use-VerifyPlatform -Repo $repo -Name 'verify-client-ext' -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $extXml }))
        $r = Invoke-V -Repo $repo -More @('-Source', 'Доработки', '-Ref', 'storage/Доработки')
        $r.Output | Should -BeLike '*Вердикт: equal*'
        ([string[]](Get-Ops 'DumpConfigToFiles')[0].argv) | Should -Contain 'Доработки'
    }

    Context 'крок вирівнювання пам''яті раннера' {
        BeforeAll {
            # -Supply: у дереві й дампі набору base є Ext/ParentConfigurations.bin, що описує поставку (понад 16 байт); .cf немає.
            function script:New-AlignVerifyRepo {
                param([string]$Name, [switch]$Config, [switch]$Merge, [switch]$Supply)
                $params = @{ Root = (Join-Path $TestDrive $Name); WithHooks = $true; WithGitattributes = $true; WithGitignore = $true; WithAgentBase = $true }
                $setName = 'Alpha_SMB'; $repoPath = 'Alpha_SMB/cfe/src'
                if ($Config) {
                    $params.Workspaces = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'
                        Sets = @(@{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }) } }
                    $setName = 'base'; $repoPath = 'Alpha_SMB/cf/src'
                }
                $repo = New-KitFakeRepo @params
                $script:MockContent = New-KitFakeConfigurationXml -Name $setName
                $dump = [ordered]@{ 'Configuration.xml' = $script:MockContent }
                if ($Supply) {
                    $dump['Ext/ParentConfigurations.bin'] = 'bin-of-release-1-bytes-over-sixteen'
                    $files = [ordered]@{ "$repoPath/Configuration.xml" = $script:MockContent; "$repoPath/Ext/ParentConfigurations.bin" = 'bin-of-release-1-bytes-over-sixteen' }
                    Set-KitFakeBranchTree -Repo $repo -Branch "storage/$setName" -Message "v1`n`nStorage-Source: $setName`nStorage-Version: 1" -Files $files | Out-Null
                } else {
                    Add-KitFakeStorageCommit -Repo $repo -Branch "storage/$setName" -RepoPath $repoPath `
                        -FileName 'Configuration.xml' -Content $script:MockContent -Trailers @("Storage-Source: $setName", 'Storage-Version: 1')
                }
                if ($Merge) {
                    $env:V8KIT_SYNC = '1'
                    try { git -C $repo merge -q --no-edit --allow-unrelated-histories "storage/$setName" } finally { Remove-Item Env:\V8KIT_SYNC -ErrorAction SilentlyContinue }
                }
                $storageDir = Set-VerifyStorageDir -Repo $repo -Name $Name -Key $setName
                Use-VerifyPlatform -Repo $repo -Name $Name -Storages @(New-VerifyStorage $storageDir $dump)
                $repo
            }
        }

        It '-Ref = HEAD — рівно один рядок push з sourceSet і force:true, без extension і без pull' {
            $repo = New-AlignVerifyRepo -Name 'al-push' -Merge
            $r = Invoke-V -Repo $repo -More @('-Ref', 'main')
            $r.Output | Should -BeLike '*Вердикт: equal*'
            $lines = @(Get-Lines $r.Output | Where-Object { $_ -like '*unica.run {"op":"push"*' -and $_ -notlike 'next: *' })
            $lines | Should -HaveCount 1
            $lines[0] | Should -BeLike '*"sourceSet":"Alpha_SMB"*'
            $lines[0] | Should -BeLike '*"force":true*'
            $lines[0] | Should -Not -BeLike '*"extension"*' -Because 'push Уніки приймає лише sourceSet/full/force/noApply'
            $r.Output | Should -Not -BeLike '*"op":"pull"*'
            $r.ExitCode | Should -Be 0
        }
        It 'лічильник дерева розходиться з переліком git ПІСЛЯ вивантаження — крок push усе одно надруковано, помилка летить далі' {
            # Справжній збій файлової системи: шлях «a.xml.» NTFS зводить до «a.xml» — файлів на диску менше, ніж у переліку git.
            $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'al-throw') -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
            Set-KitFakeBranchTree -Repo $repo -Branch 'storage/Alpha_SMB' -Message "v1`n`nStorage-Source: Alpha_SMB`nStorage-Version: 1" `
                -Files ([ordered]@{ 'Alpha_SMB/cfe/src/a.xml' = 'a'; 'Alpha_SMB/cfe/src/a.xml.' = 'b' }) | Out-Null
            $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'al-throw'
            Use-VerifyPlatform -Repo $repo -Name 'al-throw' -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'a.xml' = 'a' }))
            $r = Invoke-V -Repo $repo -More @('-Ref', 'storage/Alpha_SMB')
            $r.ExitCode | Should -Be 1
            $r.Output | Should -BeLike '*втратила шляхи*' -Because 'оригінальна помилка не проковтнута'
            (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1 -Because 'контроль: збій справді після вивантаження'
            @(Get-Lines $r.Output | Where-Object { $_ -like '*unica.run {"op":"push"*' }) | Should -HaveCount 1
            $r.Output | Should -Not -BeLike '*Вердикт:*'
        }
        It 'крок не залежить від -Ref і вердикту: -Ref = дзеркало (не HEAD) — теж push force' {
            $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'al-ref') -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
            $script:MockContent = New-KitFakeConfigurationXml -Name 'Alpha_SMB'
            Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
                -FileName 'Configuration.xml' -Content $script:MockContent -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
            $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'al-ref'
            Use-VerifyPlatform -Repo $repo -Name 'al-ref' -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $script:MockContent }))
            $r = Invoke-V -Repo $repo -More @('-Ref', 'storage/Alpha_SMB')
            $r.Output | Should -BeLike '*"op":"push"*"force":true*'
        }
        It 'чужий коміт у main під час вивантаження (зміна файла й новий файл набору) — дерево й перелік шляхів зі старого sha: equal, без хибної зупинки лічильника' {
            $repo = New-AlignVerifyRepo -Name 'al-pin-x' -Merge
            $files = [ordered]@{ 'Alpha_SMB/cfe/src/Configuration.xml' = ($script:MockContent + '<!-- чужий коміт -->'); 'Alpha_SMB/cfe/src/Нова.xml' = 'x' }
            $race = Set-KitFakeBranchTree -Repo $repo -Branch 'race' -Parent 'main' -Message 'чужий коміт' -Files $files
            $old = (git -C $repo rev-parse main).Trim()
            # Після DumpConfigToFiles фальшива платформа пересуває main на чужий коміт; за ім'ям main дерево й перелік були б новими.
            Use-VerifyPlatform -Repo $repo -Name 'al-pin-x2' -Storages @(New-VerifyStorage (Join-Path $TestDrive 'al-pin-x-storage') ([ordered]@{ 'Configuration.xml' = $script:MockContent })) `
                -Hooks @(@{ op = 'DumpConfigToFiles'; run = @('git', '-C', $repo, 'update-ref', 'refs/heads/main', $race) })
            $r = Invoke-V -Repo $repo -More @('-Ref', 'main')
            (git -C $repo rev-parse main).Trim() | Should -Be $race -Because 'контроль: чужий коміт справді ліг у вікні між вивантаженням і експортом'
            (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1
            $r.ExitCode | Should -Be 0 -Because $r.Output
            $r.Output | Should -BeLike '*Вердикт: equal*'
            $r.Output | Should -BeLike "*ref: main*"
            $old | Should -Not -Be $race
        }
        It 'next: — storage-ahead з -Apply: звірочний коміт виконано, next: — крок push, а не повтор verify' {
            $repo = New-AlignVerifyRepo -Name 'al-next-apply' -Merge
            $mainBefore = (git -C $repo rev-parse main).Trim()
            Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
                -FileName 'Configuration.xml' -Content ($script:MockContent + '<!-- v2 -->') -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 2')
            $r = Invoke-V -Repo $repo -More @('-Ref', 'main', '-Apply')
            $r.Output | Should -BeLike '*Вердикт: storage-ahead*'
            $r.Output | Should -BeLike '*Звірочний коміт: merged*' -Because $r.Output
            (git -C $repo rev-parse main).Trim() | Should -Not -Be $mainBefore
            $r.ExitCode | Should -Be 4
            $lines = Get-Lines $r.Output
            $lines[-1] | Should -BeExactly 'next: unica.run {"op":"push","args":{"sourceSet":"Alpha_SMB","force":true},"dryRun":true}'
        }
        It 'next: — storage-ahead без -Apply: next — повтор verify -Apply' {
            $repo = New-AlignVerifyRepo -Name 'al-next-plain' -Merge
            Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
                -FileName 'Configuration.xml' -Content ($script:MockContent + '<!-- v2 -->') -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 2')
            $mainBefore = (git -C $repo rev-parse main).Trim()
            $r = Invoke-V -Repo $repo -More @('-Ref', 'main')
            $r.ExitCode | Should -Be 4
            (git -C $repo rev-parse main).Trim() | Should -Be $mainBefore -Because 'без -Apply нічого не зливається'
            (Get-Lines $r.Output)[-1] | Should -BeExactly 'next: kit verify -Ref main -Apply'
        }
        It '#133: -Ref не поточна гілка — крок push лишається (база вже зрушена), попередження каже, що він вантажить робоче дерево' {
            $repo = New-AlignVerifyRepo -Name 'al-ref-other' -Merge
            $r = Invoke-V -Repo $repo -More @('-Ref', 'storage/Alpha_SMB')
            $r.Output | Should -BeLike '*unica.run {"op":"push"*' -Because 'verify зрушив базу агента: без кроку вона лишилась би сумішшю'
            $r.Output | Should -BeLike "*'storage/Alpha_SMB' не є поточною гілкою*вантажить у базу агента робоче дерево*"
            $control = Invoke-V -Repo $repo -More @('-Ref', 'main')
            $control.Output | Should -Not -BeLike '*не є поточною гілкою*' -Because 'контроль: на поточній гілці попередження немає'
        }
        It '#133: дзеркало має неслиті версії — примітка про версії, списків «незастосоване» немає; без неслитих — список є' {
            $repo = New-AlignVerifyRepo -Name 'al-newer' -Merge
            $script:MockContent = $script:MockContent + '<!-- дамп відрізняється від дерева -->'
            $storageDir = Join-Path $TestDrive 'al-newer-storage'
            Use-VerifyPlatform -Repo $repo -Name 'al-newer-dump' -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $script:MockContent }))
            $control = Invoke-V -Repo $repo -More @('-Ref', 'main')
            $control.Output | Should -BeLike '*змістовні розбіжності*' -Because 'контроль: без неслитих версій список друкується'
            Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
                -FileName 'Configuration.xml' -Content ($script:MockContent + '<!-- v2 -->') -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 2')
            $r = Invoke-V -Repo $repo -More @('-Ref', 'main')
            $r.Output | Should -BeLike '*Вердикт: mixed*'
            $r.ExitCode | Should -Be 4
            $r.Output | Should -BeLike '*Порівняно з версією 1 (merge-base), дзеркало*вже на 2*kit verify -Apply*'
            $r.Output | Should -Not -BeLike '*змістовні розбіжності*'
            $r.Output | Should -Not -Match 'тільки в дереві .+ \(\d+\):'
        }
        It 'поставка missing на головній гілці — blocked, рецепт: повний pull і supply-marker, без push; на від''єднаному HEAD — «спершу поставка на головній гілці», без pull' {
            $repo = New-AlignVerifyRepo -Name 'al-supply' -Config -Merge -Supply
            $r = Invoke-V -Repo $repo -More @('-Ref', 'main')
            $r.Output | Should -BeLike '*ЗУПИНКА:*"op":"pull"*"force":true*supply-marker -Workspace Alpha_SMB -Source base -Apply*'
            $r.Output | Should -Not -BeLike '*"op":"push"*'
            (Get-Lines $r.Output)[-1] | Should -BeLike 'ЗУПИНКА:*' -Because 'після зупинки рядка next: немає'
            git -C $repo checkout -q --detach
            $r2 = Invoke-V -Repo $repo -More @('-Ref', 'main')
            $r2.Output | Should -BeLike '*ЗУПИНКА:*спершу поставка на головній гілці*'
            $r2.Output | Should -Not -BeLike '*"op":"pull"*' -Because 'на не-головній гілці pull не пропонується'
        }
        It 'OnMainBranch за поточною гілкою, а не за -Ref: -Ref = дзеркало на головній гілці, поставка stale — рецепт головної' {
            $repo = New-AlignVerifyRepo -Name 'al-supply-ref' -Config -Merge -Supply
            $dir = Join-Path $repo 'Alpha_SMB/cf/src/Ext/ParentConfigurations'
            New-Item -ItemType Directory -Path $dir -Force | Out-Null
            Set-Content -LiteralPath (Join-Path $dir 'Vendor.cf') -Value 'cf'
            [System.IO.File]::WriteAllText((Join-Path $dir '.kit-bin-sha1'), 'deadbeef')
            $r = Invoke-V -Repo $repo -More @('-Ref', 'storage/base')
            $r.Output | Should -BeLike '*ЗУПИНКА:*застаріла*"op":"pull"*supply-marker*'
        }
        It 'вивід: крок і контракт стану бази, без слова operation=' {
            $repo = New-AlignVerifyRepo -Name 'al-text' -Merge
            $r = Invoke-V -Repo $repo -More @('-Ref', 'main')
            $r.Output | Should -BeLike "*вирівняти пам'ять раннера для 'Alpha_SMB'*"
            $r.Output | Should -BeLike '*це контракт verify, не збій*'
            $r.Output | Should -Not -BeLike '*operation=*'
        }
        It 'немає джерел — крок не друкується, платформу не кликано' {
            $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'al-nosrc') -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
            Use-VerifyPlatform -Repo $repo -Name 'al-nosrc' -Storages @()
            $r = Invoke-V -Repo $repo -More @('-Workspace', 'Alpha_SMB', '-Source', 'base')
            $r.ExitCode | Should -Be 0
            $r.Output | Should -BeLike '*truth: storage*'
            $r.Output | Should -Not -BeLike '*"op":"push"*'
            @(Get-KitFakePlatformCalls -Platform $script:Platform) | Should -HaveCount 0
        }

        Context 'стан поставки не обчислено і збій у пізнішому джерелі' {
            It 'позначку поставки неможливо прочитати — blocked і рядок «стан поставки не обчислено», не push' {
                $repo = New-AlignVerifyRepo -Name 'as-exc' -Config -Merge -Supply
                $dir = Join-Path $repo 'Alpha_SMB/cf/src/Ext/ParentConfigurations'
                New-Item -ItemType Directory -Path $dir -Force | Out-Null
                Set-Content -LiteralPath (Join-Path $dir 'Vendor.cf') -Value 'cf'
                $marker = Join-Path $dir '.kit-bin-sha1'
                [System.IO.File]::WriteAllText($marker, 'deadbeef')
                # Файл позначки відкрито монопольно: читання дає порушення спільного доступу, а не «немає позначки».
                $lock = [System.IO.File]::Open($marker, 'Open', 'Read', 'None')
                try { $r = Invoke-V -Repo $repo -More @('-Ref', 'main') } finally { $lock.Dispose() }
                $r.Output | Should -BeLike "*стан поставки не обчислено:*(набір 'base')*"
                $r.Output | Should -Not -BeLike '*"op":"push"*'
                (Get-Lines $r.Output)[-1] | Should -BeLike 'ЗУПИНКА:*'
            }
            It 'збій у другому джерелі не губить ЗУПИНКА першого — друк у finally, помилка летить далі' {
                $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'; Sets = @(
                    @{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }
                    @{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }) } }
                $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'as-two') -Workspaces $ws -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
                $baseXml = New-KitFakeConfigurationXml -Name 'base'; $bin = 'bin-of-release-1-bytes-over-sixteen'
                Set-KitFakeBranchTree -Repo $repo -Branch 'storage/base' -Message "v1`n`nStorage-Source: base`nStorage-Version: 1" `
                    -Files ([ordered]@{ 'Alpha_SMB/cf/src/Configuration.xml' = $baseXml; 'Alpha_SMB/cf/src/Ext/ParentConfigurations.bin' = $bin }) | Out-Null
                Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' -FileName 'Configuration.xml' `
                    -Content (New-KitFakeConfigurationXml -Name 'Alpha_SMB') -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
                $env:V8KIT_SYNC = '1'
                try {
                    git -C $repo merge -q --no-edit --allow-unrelated-histories storage/base
                    git -C $repo merge -q --no-edit --allow-unrelated-histories storage/Alpha_SMB
                } finally { Remove-Item Env:\V8KIT_SYNC -ErrorAction SilentlyContinue }
                $d1 = Join-Path $TestDrive 'as-two-s1'; $d2 = Join-Path $TestDrive 'as-two-s2'
                New-Item -ItemType Directory -Path $d1, $d2 -Force | Out-Null
                Set-Content -LiteralPath (Join-Path $repo 'v8storagekit.local.yaml') -Encoding UTF8 -Value (@('storages:', "  base: '$d1'", "  Alpha_SMB: '$d2'") -join "`n")
                Use-VerifyPlatform -Repo $repo -Name 'as-two' -Storages @(
                    (New-VerifyStorage $d1 ([ordered]@{ 'Configuration.xml' = $baseXml; 'Ext/ParentConfigurations.bin' = $bin }))
                    (New-VerifyStorage $d2 ([ordered]@{ 'Configuration.xml' = (New-KitFakeConfigurationXml -Name 'Alpha_SMB') }))) `
                    -Failures @(@{ op = 'DumpConfigToFiles'; extension = 'Alpha_SMB'; exit = 1; out = 'збій дампу другого джерела' })
                $r = Invoke-V -Repo $repo -More @('-Ref', 'main')
                $r.ExitCode | Should -Be 1
                $r.Output | Should -BeLike '*збій дампу другого джерела*'
                $r.Output | Should -BeLike '*ЗУПИНКА:*supply-marker*' -Because 'ЗУПИНКА першого джерела надрукована, хоча друге впало'
            }
        }
    }

    Context 'регістр шляхів' {
        BeforeAll {
            function script:New-VerifyCaseRepo {
                param([string]$Name, [System.Collections.IDictionary]$Files, [System.Collections.IDictionary]$Dump)
                $repo = New-KitFakeRepo -Root (Join-Path $TestDrive $Name) -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
                Set-KitFakeBranchTree -Repo $repo -Branch 'storage/Alpha_SMB' -Message "v1`n`nStorage-Source: Alpha_SMB`nStorage-Version: 1" -Files $Files | Out-Null
                $storageDir = Set-VerifyStorageDir -Repo $repo -Name $Name
                Use-VerifyPlatform -Repo $repo -Name $Name -Storages @(New-VerifyStorage $storageDir $Dump)
                $repo
            }
        }

        It 'дерево з кириличним фантомом — не equal, група з позначеним справжнім членом, код 4 (#32)' {
            $f = [System.Collections.Specialized.OrderedDictionary]::new([System.StringComparer]::Ordinal)
            $f['Alpha_SMB/cfe/src/T/Образецанализ.xml'] = 'x'
            $f['Alpha_SMB/cfe/src/T/ОбразецАнализ.xml'] = 'x'
            $repo = New-VerifyCaseRepo 'verify-phantom' $f ([ordered]@{ 'T/ОбразецАнализ.xml' = 'x' })
            @(git -c core.quotepath=false -C $repo ls-tree -r --name-only storage/Alpha_SMB | Where-Object { $_ -like '*Образец*' }) | Should -HaveCount 2
            $r = Invoke-V -Repo $repo -More @('-Ref', 'storage/Alpha_SMB')
            $r.ExitCode | Should -Be 4
            $r.Output | Should -Not -BeLike '*Вердикт: equal*'
            $r.Output | Should -BeLike '*регістр-дублікати в дереві*(1):*T/ОбразецАнализ.xml (як у дампі) | T/Образецанализ.xml (фантом)*'
            # Звіт сходиться арифметично: шлях групи не губиться між «рівними» й Total.
            $r.Output | Should -BeLike '*Побайтово рівних: 0 із 1 (ще 1 шлях(ів) — у групах регістру*'
            $r.Output | Should -BeLike '*Увага: регістр-дублікати — дефект дерева git*'
        }

        It 'дерево зі старим ASCII-регістром — клас «лише регістр шляху», не пара додано/видалено' {
            $repo = New-VerifyCaseRepo 'verify-ascii' ([ordered]@{ 'Alpha_SMB/cfe/src/Sampleabc.xml' = 'x' }) ([ordered]@{ 'SampleaBc.xml' = 'x' })
            $r = Invoke-V -Repo $repo -More @('-Ref', 'storage/Alpha_SMB')
            $r.Output | Should -Not -BeLike '*Вердикт: equal*'
            $r.Output | Should -BeLike '*лише регістр шляху (дамп ↔ дерево) (1):*SampleaBc.xml ↔ Sampleabc.xml*'
            $r.Output | Should -Not -Match 'тільки в дампі зі сховища \(\d+\):'
            $r.Output | Should -Not -Match 'тільки в дереві .+ \(\d+\):'
        }
    }
}

Describe 'kit verify — живе сховище: рівні → сховище попереду → звірочний коміт → рівні' -Tag Integration {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        $script:Storage = 'R:\СховищаРозширень_1С\СМП_BankExchange_SMB'
        $ws = [ordered]@{ 'SMP_BankExchange_SMB' = @{ Infobase = 'File=build/ib'; Sets = @(
            @{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src' }, @{ Name = 'SMP_BankExchange_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }) } }
        $manifest = @('version: 1', 'product: BankExchange', 'workspaces:', '  - path: SMP_BankExchange_SMB', '    sources:',
            '      base: { truth: vendor, dump: { from: devUNF } }',
            '      SMP_BankExchange_SMB:', '        truth: storage', "        storage: { path: '$script:Storage' }") -join "`n"
        $script:Repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'live') -Workspaces $ws -ManifestText $manifest -WithHooks -WithGitattributes -WithGitignore
        Copy-Item 'R:\github\SMP_BankExchange\AUTHORS' (Join-Path $script:Repo 'AUTHORS') -Force
        git -C $script:Repo rm -rq -- SMP_BankExchange_SMB/cfe/src
        git -C $script:Repo add -A; git -C $script:Repo commit -q -m 'AUTHORS; дерево джерела порожнє до першого sync'

        $stop = Invoke-KitCommand -Kit $script:Kit -Command 'provision' -Repo $script:Repo -More @('-Workspace', 'SMP_BankExchange_SMB', '-Apply')
        $stop.ExitCode | Should -Not -Be 0 -Because $stop.Output
        $stop.Output | Should -BeLike '*бракує власника*' -Because $stop.Output
        Import-Module (Resolve-Path "$PSScriptRoot/../lib/PathSafety.psm1").Path -Force
        Import-Module (Resolve-Path "$PSScriptRoot/../lib/V8.psm1").Path -Force
        $agentWork = Join-Path $script:Repo 'SMP_BankExchange_SMB/build'
        $null = New-ExtensionInfobase -Path (Join-Path $agentWork 'ib') -ExtensionName 'SMP_BankExchange_SMB' `
            -StubPath (Resolve-Path "$PSScriptRoot/../assets/empty-extension").Path -MustBeUnder $agentWork -RepoRoot $script:Repo -OwnedRoot $agentWork -V8Path (Get-V8Path)
        Join-Path $agentWork 'ib/1Cv8.1CD' | Should -Exist
        # verify виконує kit.exe, sync — диспетчер; маршрут обирає Invoke-KitCommand.
        function script:Run { param([string[]]$Arguments) Invoke-KitCommand -Kit $script:Kit -Command $Arguments[0] -Repo $script:Repo -More @($Arguments | Select-Object -Skip 1) }
        function script:Complete-Authors {
            param([string]$Output)
            $added = $false
            foreach ($line in ($Output -split "`r?`n")) {
                if ($line -match "^\s+(?<u>.+?)=Ім'я <пошта>\s*$") { Add-Content (Join-Path $script:Repo 'AUTHORS') "$($Matches.u)=Test Author <test@example.invalid>" -Encoding UTF8; $added = $true }
            }
            if ($added) { git -C $script:Repo commit -qam 'AUTHORS: тестові автори' }
            $added
        }
    }

    It 'після першого sync main ≡ сховище (нуль змістовних розбіжностей — знахідка BankExchange)' {
        $s = Run @('sync', '-Apply', '-MaxVersions', '1')
        if (Complete-Authors -Output $s.Output) { $s = Run @('sync', '-Apply', '-MaxVersions', '1') }
        $s.ExitCode | Should -Be 0 -Because $s.Output
        $s.Output | Should -Not -BeLike '*запасний шлях*' -Because $s.Output
        $s.Output | Should -Not -BeLike '*База агента не змінювалась*' -Because $s.Output
        $s.Output | Should -BeLike '*тепер містить версію*' -Because $s.Output
        $v = Run @('verify')
        $v.ExitCode | Should -Be 0 -Because $v.Output
        $v.Output | Should -BeLike '*Вердикт: equal*' -Because $v.Output
        $v.Output | Should -BeLike '*unica.run {"op":"push"*"sourceSet":"SMP_BankExchange_SMB"*"force":true*' -Because $v.Output
        $v.Output | Should -Not -BeLike '*"op":"pull"*' -Because $v.Output
        $v.Output | Should -Not -Match '\[-\]'
    }

    It 'ще одна версія в дзеркалі — «сховище попереду»; -Apply робить звірочний коміт; далі знову рівні' {
        $s = Run @('sync', '-Apply', '-MaxVersions', '1')
        if (Complete-Authors -Output $s.Output) { $s = Run @('sync', '-Apply', '-MaxVersions', '1') }
        $s.ExitCode | Should -Be 0 -Because $s.Output
        $v = Run @('verify')
        $v.ExitCode | Should -Be 4 -Because $v.Output
        $v.Output | Should -BeLike '*storage-ahead*'
        $mainBefore = git -C $script:Repo rev-parse main
        $a = Run @('verify', '-Apply')
        $a.ExitCode | Should -Be 4 -Because $a.Output
        (git -C $script:Repo rev-parse main) | Should -Not -Be $mainBefore
        $v2 = Run @('verify')
        $v2.ExitCode | Should -Be 0 -Because $v2.Output
    }
}
