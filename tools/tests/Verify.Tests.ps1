#Requires -Version 7
Describe 'kit verify — штатні зупинки до платформи' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        function script:Invoke-Verify {
            param([string]$Repo, [string[]]$More = @())
            $out = & pwsh -NoProfile -File $script:Kit verify -RepoRoot $Repo @More 2>&1 | Out-String
            [pscustomobject]@{ ExitCode = $LASTEXITCODE; Output = $out }
        }
    }

    It 'дзеркала ще немає — зупинка «sync», build/verify не створено' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'no-mirror') -WithHooks
        $r = Invoke-Verify -Repo $repo
        $r.ExitCode | Should -Not -Be 0
        $r.Output | Should -BeLike '*storage/Alpha_SMB*sync*'
        # Зупинка про дзеркало не стосується -Ref — префікса з ім'ям -Ref і sha не має бути.
        $r.Output | Should -Not -Match "-Ref 'main' \(коміт"
        Join-Path $repo 'build/verify' | Should -Not -Exist
    }

    It 'дзеркало є, але main його не зливав — зупинка «sync» до платформи' {
        # Дискримінуюча перевірка: проба на видаленому
        # commands/verify.psm1 показала, що '*sync*' збігається і з диспетчерською відмовою
        # «Невідома команда 'verify'. Доступні: check, sync.» — тест лишався зеленим навіть
        # коли команди в дереві не існувало взагалі. '*ніколи не зливав*storage/Alpha_SMB*' —
        # точний підрядок штатної зупинки Get-KitVerifyVersion, диспетчерська відмова його не має.
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'unmerged') -WithHooks
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' -FileName 'a.xml' -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
        $r = Invoke-Verify -Repo $repo
        $r.ExitCode | Should -Not -Be 0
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
        $r.ExitCode | Should -Not -Be 0
        $r.Output | Should -BeLike "*'nope'*"
    }

    It 'бази агента немає — verify зупиняється з рецептом, не створивши build/verify' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'verify-no-base') -WithHooks
        New-Item -ItemType Directory -Force -Path (Join-Path (Split-Path -Parent $repo) 'no-such-storage-Alpha_SMB') | Out-Null
        # Get-KitVerifyVersion (git-інваріанти дзеркала) звіряється РАНІШЕ за резолв бази
        # агента — щоб дійти до нього, спільний предок 'main' і 'storage/Alpha_SMB' має нести
        # валідний трейлер Storage-Version, інакше verify зупиниться на "Розбір: kit check"
        # ще до Get-KitSourceInfobase. Голий 'git branch' (без цього коміту) робив би merge-base
        # рівно вершиною main без трейлера — не той шлях, що ця перевірка має покрити.
        git -C $repo commit -q --allow-empty -m 'версія' -m "Storage-Source: Alpha_SMB`nStorage-Version: 1" 2>&1 | Out-Null
        git -C $repo branch 'storage/Alpha_SMB' 2>&1 | Out-Null
        $r = Invoke-Verify -Repo $repo
        $r.ExitCode | Should -Not -Be 0
        $r.Output   | Should -BeLike '*v8storagekit:infobase-agent*'
        Join-Path $repo 'build/verify/Alpha_SMB' | Should -Not -Exist
    }

    It '-Version без числа — помилка виклику (код 2) з поясненням, а не тиха звірка проти версії 1' {
        # CommandArgs = @('-Version', '-Ref', 'main'): наступний токен після '-Version' — інший
        # прапорець ('-Ref'), тож без захисту диспетчер підставив би $splat.Version = $true.
        # [Nullable[int]]$Version у verify.psm1 зв'язав би $true як 1 (bool->int), і
        # [ValidateRange(1, [int]::MaxValue)] пройшов би МОВЧКИ — це й був сценарій знахідки
        # ("kit verify -Version -Ref main", забули число, тихо звіряє проти версії 1).
        # Правку зробили ЦЕНТРАЛЬНО в диспетчері (tools/kit.ps1), не в самому verify:
        # $true підставляється лише справжньому [switch]-параметру команди; Version —
        # [Nullable[int]], тож диспетчер сам зупиняє виклик, ще ДО Invoke-KitVerify.
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'bad-version') -WithHooks
        $r = Invoke-Verify -Repo $repo -More @('-Version', '-Ref', 'main')
        $r.ExitCode | Should -Be 2
        $r.Output | Should -BeLike '*-Version*значення*'
    }
}

Describe 'kit verify — щасливий шлях без жодного binary-файла (фальшива платформа)' {
    # Жоден з тестів вище не виконує жодного рядка Invoke-KitVerify ПІСЛЯ
    # Get-KitVerifyVersion — усі зупиняються до платформи. Саме в цій сліпій зоні сидів
    # дефект: Compare-KitTrees приймав $BinaryPaths лише як Mandatory без
    # AllowEmptyCollection, а Get-KitBinaryPaths штатно повертає порожній HashSet, коли
    # жоден файл дерева не позначений binary в .gitattributes — саме так виглядає
    # найтиповіше дерево 1С (лише XML/BSL). Платформа й раннер — фальшиві процеси, не Mock:
    # версії сховища й файли їх вивантаження — у сценарії фальшивої платформи (UpdateCfg, DumpConfigToFiles),
    # раннер — -RunnerPath; «викликалось / не викликалось / з яким argv» — журнал платформи
    # (Get-KitFakePlatformCalls). Внутрішні Mock (Export-KitTree, Select-KitSources, Get-KitAlignStep,
    # Get-KitRelativeFiles) — не межа платформи й лишаються до переносу verify.
    # Export-KitTree, Get-KitBinaryPaths і Compare-KitTrees лишаються СПРАВЖНІМИ — саме в них сидів дефект. verify
    # дампить у базі агента (Get-KitSourceInfobase) — звідси -WithAgentBase нижче.
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $libDir = (Resolve-Path "$PSScriptRoot/../lib").Path
        $order = Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8 |
            ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') }
        foreach ($name in $order) { Import-Module (Join-Path $libDir "$name.psm1") -Force }
        Import-Module (Resolve-Path "$PSScriptRoot/../commands/verify.psm1").Path -Force
        # Фальшивий раннер: платформу воркспейсу й agent release verify бере з нього (-RunnerPath), не з Уніки на машині.
        $script:Runner = Get-KitFakeRunnerPath

        # Сховище для сценарію: одна версія з файлами вивантаження; $Files — відносний шлях → вміст.
        function script:New-VerifyStorage {
            param([string]$Dir, [System.Collections.IDictionary]$Files, [int]$Version = 1)
            @{ path = $Dir; versions = @(@{ version = $Version; user = 'gitbot'; date = '01.01.2026'; time = '09:00:00'; comment = 'версія'; files = $Files }) }
        }
        # Фальшива платформа зі сховищами $Storages (і збоями $Failures) та її адреса для раннера в кожному воркспейсі.
        # Платформа — в $script:Platform; журнал раннера (runner:agent, runner:platforms) іде в той самий журнал.
        function script:Use-VerifyPlatform {
            param([string]$Repo, [string]$Name, [object[]]$Storages, [object[]]$Failures = @(), [string]$Version = '8.3.27.9999')
            $scenario = @{ storages = @($Storages) }
            if ($Failures.Count -gt 0) { $scenario.failures = @($Failures) }
            $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-platform") -Scenario $scenario -Version $Version
            # Файл відповіді раннера лежить у воркспейсі всередині репозиторію: без виключення копія брудна, і справжнє злиття відмовляє.
            Add-Content -LiteralPath (Join-Path $Repo '.git/info/exclude') -Value @('fake-platforms.json', 'fake-runner-journal.txt') -Encoding UTF8
            foreach ($ws in @((Invoke-KitPreflight -RepoRoot $Repo).Workspaces)) {
                Set-KitFakeRunnerPlatform -WorkspaceDir $ws.FullPath -V8Path $script:Platform.Path -Journal $script:Platform
            }
        }
        function script:Get-Ops { param([string]$Op) @(Get-KitFakePlatformCalls -Platform $script:Platform | Where-Object op -eq $Op) }
        # Порожня тека сховища + накладка з нею для ключа $Key (шлях сховища фікстури навмисно неіснуючий — KitFixtures.psm1,
        # Test-Path у verify.psm1 упав би раніше за платформу).
        function script:Set-VerifyStorageDir {
            param([string]$Repo, [string]$Name, [string]$Key = 'Alpha_SMB')
            $dir = Join-Path $TestDrive "$Name-storage"
            New-Item -ItemType Directory -Path $dir -Force | Out-Null
            Set-Content -LiteralPath (Join-Path $Repo 'v8storagekit.local.yaml') -Encoding UTF8 -Value (@('storages:', "  ${Key}: '$dir'") -join "`n")
            $dir
        }
    }

    It 'жоден файл не позначений binary — verify не падає на прив''язці параметра, доходить до вердикту equal' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'mock-happy') -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        $content = New-KitFakeConfigurationXml -Name 'Alpha_SMB'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
            -FileName 'Configuration.xml' -Content $content -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'mock-happy'
        Use-VerifyPlatform -Repo $repo -Name 'mock-happy' -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $content }))

        $ctx = Invoke-KitPreflight -RepoRoot $repo
        # Ref = сама гілка дзеркала (SYNOPSIS Invoke-KitVerify: «storage/X — канонічність
        # самого дзеркала») — merge-base гілки із собою є вершина, без потреби зливати в
        # main і без ризику add/add-конфлікту фейкового Configuration.xml фікстури.
        $result = Invoke-KitVerify -Context $ctx -Ref 'storage/Alpha_SMB' -RunnerPath $script:Runner

        $result.ExitCode | Should -Be 0
        $result.Results.Count | Should -Be 1
        $result.Results[0].Verdict | Should -Be 'equal'
        # Доказ, що платформа справді відповідала (а не здогад із часу виконання): рівно одне оновлення бази до версії зі
        # сховища й одне вивантаження; нічого, крім них, платформа не робила; платформу обрав раннер.
        (Get-Ops 'UpdateCfg').Count | Should -Be 1
        (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1
        @(Get-KitFakePlatformCalls -Platform $script:Platform | Where-Object { $_.op -notlike 'runner:*' } | ForEach-Object op) |
            Should -Be @('UpdateCfg', 'DumpConfigToFiles')
        (Get-Ops 'runner:platforms').Count | Should -Be 1
        (Get-Ops 'runner:agent').Count | Should -Be 1
        # Позитивний доказ самої зміни: тимчасова ІБ більше не створюється — verify.psm1
        # дампить у базі агента (build/ib воркспейсу, не build/verify/<ключ>/ib).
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
        $null = Invoke-KitVerify -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'storage/Alpha_SMB' -RunnerPath $script:Runner 6>$null
        # Пароль і користувач — у кожному виклику Конфігуратора, що торкається бази агента (рівно по одному виклику).
        foreach ($op in 'UpdateCfg', 'DumpConfigToFiles') {
            $calls = Get-Ops $op
            $calls.Count | Should -Be 1 -Because $op
            $argv = [string[]]$calls[0].argv
            $argv[[array]::IndexOf($argv, '/P') + 1] | Should -BeExactly 'V3rify-pw' -Because $op
            $argv[[array]::IndexOf($argv, '/N') + 1] | Should -BeExactly 'agent' -Because $op
        }
    }

    It 'основна платформа не вивантажує версію (розпізнаваний виняток) — власний текст verify, без порад sync' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'mock-dumpfail') -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        $content = New-KitFakeConfigurationXml -Name 'Alpha_SMB'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
            -FileName 'Configuration.xml' -Content $content -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'mock-dumpfail'
        # Збій саме вивантаження ПІСЛЯ успішного UpdateCfg; версія платформи в тексті — з шляху фальшивої платформи.
        Use-VerifyPlatform -Repo $repo -Name 'mock-dumpfail' -Version '8.3.27.1644' `
            -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $content })) `
            -Failures @(@{ op = 'DumpConfigToFiles'; exit = 1; out = 'ПЛАТФОРМА-ВІДПОВІДЬ' })
        # Виняток: finally verify кличе Exit-KitStorageBind і на збої. Прив'язки тут немає (Bound = $false), тож Unbind у
        # журналі платформи був би порожнім доказом; спостерігати виклик можна лише шпигуном. Тіло шпигуна порожнє — як
        # справжня функція за Bound = $false (вона одразу повертається, платформу не кличе).
        Mock -ModuleName verify Exit-KitStorageBind { }

        $ctx = Invoke-KitPreflight -RepoRoot $repo
        $script:VerifyError = $null
        try { $null = Invoke-KitVerify -Context $ctx -Ref 'storage/Alpha_SMB' -RunnerPath $script:Runner 6>$null } catch { $script:VerifyError = $_.Exception.Message }
        $script:VerifyError | Should -BeLike '*Версію 1 основна платформа 8.3.27.1644 не вивантажує*'
        $script:VerifyError | Should -BeLike '*verify на ній неможливий*'
        $script:VerifyError | Should -BeLike '*ПЛАТФОРМА-ВІДПОВІДЬ*'
        # Поради sync у verify недоречні: він нічого не переносить.
        $script:VerifyError | Should -Not -BeLike '*-DumpPlatform*'
        $script:VerifyError | Should -Not -BeLike '*-SkipVersion*'
        (Get-Ops 'UpdateCfg').Count | Should -Be 1 -Because 'контроль: збій саме на вивантаженні, оновлення пройшло'
        (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1
        Should -Invoke -ModuleName verify Exit-KitStorageBind -Times 1 -Exactly
    }

    It 'клієнтська основна конфігурація: .cf у дампі не дає OnlyInDump — equal' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'verify-supply') -Workspaces (New-KitClientWorkspaces) -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        $bin = 'bin-of-release-1-bytes-over-sixteen'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/base' -RepoPath 'Client_UNF/cf/src' -FileName 'Configuration.xml' -Content '<x/>' -Trailers @('Storage-Source: base', 'Storage-Version: 1')
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/base' -RepoPath 'Client_UNF/cf/src' -FileName 'Ext/ParentConfigurations.bin' -Content $bin -Trailers @('Storage-Source: base', 'Storage-Version: 2')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'verify-supply' -Key 'base'
        # .cf у вмісті версії — файл дампу, який verify мусить відкинути з порівняння.
        Use-VerifyPlatform -Repo $repo -Name 'verify-supply' -Storages @(New-VerifyStorage $storageDir ([ordered]@{
            'Configuration.xml' = '<x/>'; 'Ext/ParentConfigurations.bin' = $bin; 'Ext/ParentConfigurations/Vendor.cf' = 'cf' }) -Version 2)
        $r = Invoke-KitVerify -Context (Invoke-KitPreflight -RepoRoot $repo) -Source 'base' -Ref 'storage/base' -RunnerPath $script:Runner
        $r.Results[0].Diff.OnlyInDump | Should -Not -Contain 'Ext/ParentConfigurations/Vendor.cf'
        $r.Results[0].Verdict | Should -Be 'equal'
    }

    It 'клієнтська основна конфігурація: змінений .bin — Content (ознаки підтримки порівнюються)' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'verify-supply-bin') -Workspaces (New-KitClientWorkspaces) -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/base' -RepoPath 'Client_UNF/cf/src' -FileName 'Configuration.xml' -Content '<x/>' -Trailers @('Storage-Source: base', 'Storage-Version: 1')
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/base' -RepoPath 'Client_UNF/cf/src' -FileName 'Ext/ParentConfigurations.bin' -Content 'bin-of-release-1-bytes-over-sixteen' -Trailers @('Storage-Source: base', 'Storage-Version: 2')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'verify-supply-bin' -Key 'base'
        Use-VerifyPlatform -Repo $repo -Name 'verify-supply-bin' -Storages @(New-VerifyStorage $storageDir ([ordered]@{
            'Configuration.xml' = '<x/>'; 'Ext/ParentConfigurations.bin' = 'bin-of-release-2-bytes-over-sixteen'; 'Ext/ParentConfigurations/Vendor.cf' = 'cf' }) -Version 2)
        $r = Invoke-KitVerify -Context (Invoke-KitPreflight -RepoRoot $repo) -Source 'base' -Ref 'storage/base' -RunnerPath $script:Runner
        $r.Results[0].Diff.Content | Should -Contain 'Ext/ParentConfigurations.bin'
        $r.Results[0].Diff.OnlyInDump | Should -Not -Contain 'Ext/ParentConfigurations/Vendor.cf'
        $r.Results[0].Verdict | Should -Be 'ref-ahead'
    }

    It 'розширення клієнтського воркспейсу (Доработки) — equal, як і раніше' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'verify-client-ext') -Workspaces (New-KitClientWorkspaces) -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
        $extXml = New-KitFakeConfigurationXml -Name 'Доработки'
        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Доработки' -RepoPath 'Client_UNF/cfe/Доработки/src' -FileName 'Configuration.xml' -Content $extXml -Trailers @('Storage-Source: Доработки', 'Storage-Version: 1')
        $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'verify-client-ext' -Key 'Доработки'
        Use-VerifyPlatform -Repo $repo -Name 'verify-client-ext' -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $extXml }))
        $r = Invoke-KitVerify -Context (Invoke-KitPreflight -RepoRoot $repo) -Source 'Доработки' -Ref 'storage/Доработки' -RunnerPath $script:Runner
        $r.Results[0].Verdict | Should -Be 'equal'
        # Розширення вивантажується з -Extension: фальшива платформа відповіла саме на його виклики.
        ([string[]](Get-Ops 'DumpConfigToFiles')[0].argv) | Should -Contain 'Доработки'
    }

    Context 'крок вирівнювання пам''яті раннера' {
        BeforeAll {
            # Спільна підготовка для тестів нижче: гілка дзеркала + (за потреби) злиття в main + фальшива платформа з версією 1
            # сховища (вивантаження — $script:MockContent). Злиття в тесті — під V8KIT_SYNC=1, як це робить kit (хук
            # pre-merge-commit фікстури інакше відмовить).
            function script:New-AlignVerifyRepo {
                param([string]$Name, [switch]$Config, [switch]$Merge)
                $params = @{ Root = (Join-Path $TestDrive $Name); WithHooks = $true; WithGitattributes = $true; WithGitignore = $true; WithAgentBase = $true }
                $setName = 'Alpha_SMB'; $repoPath = 'Alpha_SMB/cfe/src'
                if ($Config) {
                    $params.Workspaces = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'
                        Sets = @(@{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }) } }
                    $setName = 'base'; $repoPath = 'Alpha_SMB/cf/src'
                }
                $repo = New-KitFakeRepo @params
                $script:MockContent = New-KitFakeConfigurationXml -Name $setName
                Add-KitFakeStorageCommit -Repo $repo -Branch "storage/$setName" -RepoPath $repoPath `
                    -FileName 'Configuration.xml' -Content $script:MockContent -Trailers @("Storage-Source: $setName", 'Storage-Version: 1')
                if ($Merge) {
                    $env:V8KIT_SYNC = '1'
                    try { git -C $repo merge -q --no-edit --allow-unrelated-histories "storage/$setName" } finally { Remove-Item Env:\V8KIT_SYNC -ErrorAction SilentlyContinue }
                }
                $storageDir = Set-VerifyStorageDir -Repo $repo -Name $Name -Key $setName
                Use-VerifyPlatform -Repo $repo -Name $Name -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $script:MockContent }))
                $repo
            }
        }

        It '-Ref = HEAD — рівно один рядок push з sourceSet і force:true, без extension і без pull' {
            $repo = New-AlignVerifyRepo -Name 'al-push' -Merge
            $text = & { $script:R = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main' } 6>&1 | Out-String
            $script:R.Results[0].Verdict | Should -Be 'equal'
            $lines = @($text -split "`r?`n" | Where-Object { $_ -like '*unica.run {"op":"push"*' -and $_ -notlike 'next: *' })
            $lines | Should -HaveCount 1
            $lines[0] | Should -BeLike '*"sourceSet":"Alpha_SMB"*'
            $lines[0] | Should -BeLike '*"force":true*'
            $lines[0] | Should -Not -BeLike '*"extension"*' -Because 'push Уніки приймає лише sourceSet/full/force/noApply'
            $text | Should -Not -BeLike '*"op":"pull"*'
            # Той самий крок — і в елементі Results (споживачі читають його звідти).
            $script:R.Results[0].AlignStep | Should -Be $script:R.AlignSteps[0]
        }
        It 'лічильник дерева кидає виняток ПІСЛЯ вивантаження — крок push усе одно надруковано, виняток летить далі' {
            $repo = New-AlignVerifyRepo -Name 'al-throw' -Merge
            Mock -ModuleName verify Get-KitRelativeFiles { @() }
            $h = @{}
            $text = & {
                try { Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main' | Out-Null }
                catch { $h.Err = $_.Exception.Message }
            } 6>&1 | Out-String
            $h.Err | Should -BeLike '*втратила шляхи*' -Because 'оригінальний виняток не проковтнуто'
            (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1 -Because 'контроль: виняток справді після вивантаження'
            @($text -split "`r?`n" | Where-Object { $_ -like '*unica.run {"op":"push"*' }) | Should -HaveCount 1
        }
        It 'крок не залежить від -Ref і вердикту: -Ref = дзеркало (не HEAD) — теж push force' {
            $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'al-ref') -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
            $script:MockContent = New-KitFakeConfigurationXml -Name 'Alpha_SMB'
            Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
                -FileName 'Configuration.xml' -Content $script:MockContent -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1')
            $storageDir = Set-VerifyStorageDir -Repo $repo -Name 'al-ref'
            Use-VerifyPlatform -Repo $repo -Name 'al-ref' -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $script:MockContent }))
            $r = Invoke-KitVerify -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'storage/Alpha_SMB' -RunnerPath $script:Runner
            $r.AlignSteps[0].Op | Should -Be 'push'
        }
        It 'коміт у main після фіксації sha, до експорту дерева — дерево береться зі старого коміту (equal), крок push' {
            $repo = New-AlignVerifyRepo -Name 'al-pin-x' -Merge
            $script:RaceRepo = $repo; $script:RaceDone = $false
            # Export-KitTree іде одразу після вивантаження з бази агента: тут лягає чужий коміт зі зміною набору, потім —
            # справжній Export-KitTree.
            Mock -ModuleName verify Export-KitTree {
                $script:RaceDone = $true
                Add-Content -LiteralPath (Join-Path $script:RaceRepo 'Alpha_SMB/cfe/src/Configuration.xml') -Value '<!-- чужий коміт -->'
                git -C $script:RaceRepo commit -qam 'чужий коміт перед експортом'
                & (Get-Module TreeCompare) { param($a, $b, $c, $d) Export-KitTree -RepoRoot $a -Ref $b -RepoPath $c -Destination $d } $RepoRoot $Ref $RepoPath $Destination
            }
            $r = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main'
            $script:RaceDone | Should -BeTrue
            (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1 -Because 'контроль: вивантаження було до чужого коміту'
            # За іменем Export-KitTree прочитав би новий коміт і вердикт став би ref-ahead.
            $r.Results[0].Verdict | Should -Be 'equal'
            $r.AlignSteps[0].Op | Should -Be 'push'
        }
        It 'коміт у main між експортом дерева і переліком шляхів — перелік з того ж коміту, без хибної зупинки лічильника' {
            $repo = New-AlignVerifyRepo -Name 'al-pin-p' -Merge
            $script:RaceRepo = $repo; $script:RaceDone = $false
            Mock -ModuleName verify Export-KitTree {
                $n = & (Get-Module TreeCompare) { param($a, $b, $c, $d) Export-KitTree -RepoRoot $a -Ref $b -RepoPath $c -Destination $d } $RepoRoot $Ref $RepoPath $Destination
                $script:RaceDone = $true
                Set-Content -LiteralPath (Join-Path $script:RaceRepo 'Alpha_SMB/cfe/src/Нова.xml') -Value 'x' -Encoding UTF8
                git -C $script:RaceRepo add -- 'Alpha_SMB/cfe/src/Нова.xml'
                git -C $script:RaceRepo commit -qm 'чужий коміт: новий файл набору'
                $n }
            $r = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main'
            $script:RaceDone | Should -BeTrue
            $r.Results[0].Verdict | Should -Be 'equal'
            $r.AlignSteps[0].Op | Should -Be 'push'
        }
        It 'нова версія сховища зливається в main після фіксації sha — версія й merge-base зі старого коміту' {
            $repo = New-AlignVerifyRepo -Name 'al-pin-v' -Merge
            $script:RaceRepo = $repo; $script:RaceDone = $false
            # Select-KitSources іде після фіксації sha і до Get-KitVerifyVersion.
            Mock -ModuleName verify Select-KitSources {
                $s = & (Get-Module Preflight) { param($c, $w, $so, $tr) Select-KitSources -Context $c -Workspace $w -Source $so -Truth $tr } $Context $Workspace $Source $Truth
                if (-not $script:RaceDone) {
                    $script:RaceDone = $true
                    Add-KitFakeStorageCommit -Repo $script:RaceRepo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
                        -FileName 'Configuration.xml' -Content ($script:MockContent + '<!-- v2 -->') -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 2')
                    $env:V8KIT_SYNC = '1'
                    try { git -C $script:RaceRepo merge -q --no-edit storage/Alpha_SMB } finally { Remove-Item Env:\V8KIT_SYNC -ErrorAction SilentlyContinue }
                }
                $s }
            $r = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main'
            $script:RaceDone | Should -BeTrue
            # За іменем main merge-base був би новою версією 2 і вердикт — equal; за sha — версія 1, сховище попереду.
            $r.Results[0].Version | Should -Be 1
            $r.Results[0].Verdict | Should -Be 'storage-ahead'
        }
        It 'next: — storage-ahead з -Apply: звірочний коміт виконано, next: — крок push, а не повтор verify' {
            $repo = New-AlignVerifyRepo -Name 'al-next-apply' -Merge
            Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
                -FileName 'Configuration.xml' -Content ($script:MockContent + '<!-- v2 -->') -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 2')
            $text = & { $script:R = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main' -Apply $true } 6>&1 | Out-String
            $script:R.Results[0].Verdict | Should -Be 'storage-ahead'
            $script:R.Results[0].Merged | Should -BeTrue -Because $text
            $lines = @($text -split "`r?`n" | Where-Object { $_.Trim() })
            $lines[-1] | Should -BeExactly "next: $($script:R.AlignSteps[0].Steps[0])"
            $lines[-1] | Should -BeLike 'next: unica.run {"op":"push"*'
        }
        It '#133: -Ref не поточна гілка — крок push лишається (база вже зрушена), попередження каже, що він вантажить робоче дерево' {
            $repo = New-AlignVerifyRepo -Name 'al-ref-other' -Merge
            $text = & { $script:R = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'storage/Alpha_SMB' } 6>&1 | Out-String
            $text | Should -BeLike '*unica.run {"op":"push"*' -Because 'verify зрушив базу агента: без кроку вона лишилась би сумішшю'
            $text | Should -BeLike "*'storage/Alpha_SMB' не є поточною гілкою*вантажить у базу агента робоче дерево*"
            $control = & { $null = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main' } 6>&1 | Out-String
            $control | Should -Not -BeLike '*не є поточною гілкою*' -Because 'контроль: на поточній гілці попередження немає'
        }
        It '#133: дзеркало має неслиті версії — примітка про версії, списків «незастосоване» немає; без неслитих — список є' {
            $repo = New-AlignVerifyRepo -Name 'al-newer' -Merge
            # Дамп відрізняється від дерева: платформа вивантажує інший вміст.
            $script:MockContent = $script:MockContent + '<!-- дамп відрізняється від дерева -->'
            $storageDir = Join-Path $TestDrive 'al-newer-storage'
            Use-VerifyPlatform -Repo $repo -Name 'al-newer-dump' -Storages @(New-VerifyStorage $storageDir ([ordered]@{ 'Configuration.xml' = $script:MockContent }))
            $control = & { $null = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main' } 6>&1 | Out-String
            $control | Should -BeLike '*змістовні розбіжності*' -Because 'контроль: без неслитих версій список друкується'
            Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
                -FileName 'Configuration.xml' -Content ($script:MockContent + '<!-- v2 -->') -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 2')
            $text = & { $script:R = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main' } 6>&1 | Out-String
            $script:R.Results[0].Verdict | Should -Be 'mixed'
            $script:R.ExitCode | Should -Be 4
            $text | Should -BeLike '*Порівняно з версією 1 (merge-base), дзеркало*вже на 2*kit verify -Apply*'
            $text | Should -Not -BeLike '*змістовні розбіжності*'
            $text | Should -Not -BeLike '*тільки в дереві*'
        }
        It 'поставка missing на головній гілці — blocked, рецепт: повний pull і supply-marker, без push; на від''єднаному HEAD — «спершу поставка на головній гілці», без pull' {
            Mock -ModuleName UnicaStep Get-KitSupplyState { 'missing' }
            $repo = New-AlignVerifyRepo -Name 'al-supply' -Config -Merge
            $r = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main' 6>$null
            $r.AlignSteps[0].Op | Should -Be 'blocked'
            @($r.AlignSteps[0].Steps) | Should -HaveCount 0
            $r.AlignSteps[0].Recipe | Should -BeLike '*"op":"pull"*"force":true*supply-marker -Workspace Alpha_SMB -Source base -Apply*'
            $r.AlignSteps[0].Recipe | Should -Not -BeLike '*"op":"push"*'
            git -C $repo checkout -q --detach
            $r2 = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main' 6>$null
            $r2.AlignSteps[0].Op | Should -Be 'blocked'
            $r2.AlignSteps[0].Recipe | Should -BeLike '*спершу поставка на головній гілці*'
            $r2.AlignSteps[0].Recipe | Should -Not -BeLike '*"op":"pull"*' -Because 'на не-головній гілці pull не пропонується'
        }
        It 'OnMainBranch за поточною гілкою, а не за -Ref: -Ref = дзеркало на головній гілці — рецепт головної' {
            Mock -ModuleName UnicaStep Get-KitSupplyState { 'stale' }
            $repo = New-AlignVerifyRepo -Name 'al-supply-ref' -Config -Merge
            $r = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'storage/base' 6>$null
            $r.AlignSteps[0].Op | Should -Be 'blocked'
            $r.AlignSteps[0].Recipe | Should -BeLike '*"op":"pull"*supply-marker*'
        }
        It 'вивід: крок і контракт стану бази, без слова operation=' {
            $repo = New-AlignVerifyRepo -Name 'al-text' -Merge
            $text = & { $null = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main' } 6>&1 | Out-String
            $text | Should -BeLike "*вирівняти пам'ять раннера для 'Alpha_SMB'*"
            $text | Should -BeLike '*це контракт verify, не збій*'
            $text | Should -Not -BeLike '*operation=*'
        }
        It 'немає джерел — AlignSteps порожній, платформу не кликано' {
            $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'al-nosrc') -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
            Use-VerifyPlatform -Repo $repo -Name 'al-nosrc' -Storages @()
            $r = Invoke-KitVerify -Context (Invoke-KitPreflight -RepoRoot $repo) -Workspace 'Alpha_SMB' -Source 'base' -RunnerPath $script:Runner 6>$null
            @($r.AlignSteps) | Should -HaveCount 0
            @(Get-KitFakePlatformCalls -Platform $script:Platform) | Should -HaveCount 0
        }

        Context 'стан поставки не обчислено і виняток у пізнішому джерелі' {
            It 'виняток Get-KitSupplyState — blocked і рядок «стан поставки не обчислено», не push' {
                Mock -ModuleName UnicaStep Get-KitSupplyState { throw 'збій читання поставки' }
                $repo = New-AlignVerifyRepo -Name 'as-exc' -Config -Merge
                $h = @{}
                $text = & { $h.R = Invoke-KitVerify -RunnerPath $script:Runner -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main' } 6>&1 | Out-String
                $text | Should -BeLike '*стан поставки не обчислено: збій читання поставки*'
                $h.R.AlignSteps[0].Op | Should -Be 'blocked'
                $text | Should -Not -BeLike '*"op":"push"*'
                @($text -split "`r?`n" | Where-Object { $_.Trim() })[-1] | Should -BeLike 'ЗУПИНКА:*'
            }
            It 'виняток у другому джерелі не губить ЗУПИНКА першого — друк у finally, виняток летить далі' {
                $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'; Sets = @(
                    @{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }
                    @{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }) } }
                $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'as-two') -Workspaces $ws -WithHooks -WithGitattributes -WithGitignore -WithAgentBase
                Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/base' -RepoPath 'Alpha_SMB/cf/src' -FileName 'Configuration.xml' `
                    -Content (New-KitFakeConfigurationXml -Name 'base') -Trailers @('Storage-Source: base', 'Storage-Version: 1')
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
                # Збій вивантаження саме розширення Alpha_SMB (друге джерело); перше (base) вивантажується.
                Use-VerifyPlatform -Repo $repo -Name 'as-two' -Storages @(
                    (New-VerifyStorage $d1 ([ordered]@{ 'Configuration.xml' = (New-KitFakeConfigurationXml -Name 'base') }))
                    (New-VerifyStorage $d2 ([ordered]@{ 'Configuration.xml' = (New-KitFakeConfigurationXml -Name 'Alpha_SMB') }))) `
                    -Failures @(@{ op = 'DumpConfigToFiles'; extension = 'Alpha_SMB'; exit = 1; out = 'збій дампу другого джерела' })
                Mock -ModuleName verify Get-KitAlignStep { [pscustomobject]@{ SourceSet = 'base'; Workspace = 'Alpha_SMB'; RepoPath = 'Alpha_SMB/cf/src'
                    Op = 'blocked'; Supply = 'missing'; Steps = @(); Recipe = 'рецепт першого' } }
                $h = @{}
                $text = & {
                    try { Invoke-KitVerify -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'main' -RunnerPath $script:Runner | Out-Null }
                    catch { $h.Err = $_.Exception.Message }
                } 6>&1 | Out-String
                $h.Err | Should -BeLike '*збій дампу другого джерела*'
                $text | Should -BeLike '*ЗУПИНКА: рецепт першого*'
            }
        }
    }

    Context 'регістр шляхів' {
        BeforeAll {
            # $Files — дерево гілки дзеркала; $Dump — що вивантажує платформа (відносний шлях → вміст).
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
            # Не літерал [ordered]@{…}: хештаблиця PowerShell нечутлива до регістру ключів — пара
            # 'Образецанализ'/'ОбразецАнализ' або дала б ParseException, або мовчки злилась би в один ключ.
            $f = [System.Collections.Specialized.OrderedDictionary]::new([System.StringComparer]::Ordinal)
            $f['Alpha_SMB/cfe/src/T/Образецанализ.xml'] = 'x'
            $f['Alpha_SMB/cfe/src/T/ОбразецАнализ.xml'] = 'x'
            $repo = New-VerifyCaseRepo 'verify-phantom' $f ([ordered]@{ 'T/ОбразецАнализ.xml' = 'x' })
            # Контроль фікстури: у гілці справді обидва шляхи (інакше тест нічого б не міряв).
            @(git -c core.quotepath=false -C $repo ls-tree -r --name-only storage/Alpha_SMB | Where-Object { $_ -like '*Образец*' }) | Should -HaveCount 2
            $result = Invoke-KitVerify -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'storage/Alpha_SMB' -RunnerPath $script:Runner
            $result.Results[0].Verdict | Should -Not -Be 'equal'
            $result.ExitCode | Should -Be 4
            $result.Results[0].Diff.CaseCollisions | Should -HaveCount 1
            $result.Results[0].Diff.CaseCollisions[0].InDump | Should -BeExactly 'T/ОбразецАнализ.xml'
            # Звіт сходиться арифметично: шляхи груп регістру не губляться між «рівними» й Total.
            $d = $result.Results[0].Diff
            $d.CaseCollidedPaths | Should -BeGreaterThan 0
            ($d.Equal + $d.CaseCollidedPaths + $d.CrOnly.Count + $d.Content.Count + $d.OnlyInDump.Count + $d.OnlyInTree.Count + 2 * $d.CaseOnly.Count) |
                Should -Be $d.Total
        }

        It 'дерево зі старим ASCII-регістром — клас «лише регістр шляху», не пара додано/видалено' {
            $repo = New-VerifyCaseRepo 'verify-ascii' ([ordered]@{ 'Alpha_SMB/cfe/src/Sampleabc.xml' = 'x' }) ([ordered]@{ 'SampleaBc.xml' = 'x' })
            $result = Invoke-KitVerify -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'storage/Alpha_SMB' -RunnerPath $script:Runner
            $result.Results[0].Verdict | Should -Not -Be 'equal'
            $result.Results[0].Diff.CaseOnly | Should -HaveCount 1
            $result.Results[0].Diff.CaseOnly[0].Dump | Should -BeExactly 'SampleaBc.xml'
            $result.Results[0].Diff.CaseOnly[0].Tree | Should -BeExactly 'Sampleabc.xml'
            $result.Results[0].Diff.OnlyInDump | Should -HaveCount 0
            $result.Results[0].Diff.OnlyInTree | Should -HaveCount 0
        }

        It 'запобіжник лічильника: файлів у теці дерева менше, ніж очікує перелік git — виняток, не вердикт' {
            # Порожнє вивантаження — явне files = @{}: без нього фальшива платформа відповіла б збоєм, а не порожнім дампом.
            $repo = New-VerifyCaseRepo 'verify-tripwire' ([ordered]@{ 'Alpha_SMB/cfe/src/a.xml' = 'a'; 'Alpha_SMB/cfe/src/b.xml' = 'b' }) ([ordered]@{})
            Mock -ModuleName verify Export-KitTree {
                param($RepoRoot, $Ref, $RepoPath, $Destination)
                New-Item -ItemType Directory -Path $Destination -Force | Out-Null
                Set-Content -LiteralPath (Join-Path $Destination 'a.xml') -Value 'a' -NoNewline
                2
            }
            { Invoke-KitVerify -Context (Invoke-KitPreflight -RepoRoot $repo) -Ref 'storage/Alpha_SMB' -RunnerPath $script:Runner } | Should -Throw '*verify не ручається за звірку*'
            (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1 -Because 'контроль: виняток після вивантаження'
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
        # Прибрати фейковий Configuration.xml з main — інакше перше злиття дзеркала дасть add/add-конфлікт.
        git -C $script:Repo rm -rq -- SMP_BankExchange_SMB/cfe/src
        git -C $script:Repo add -A; git -C $script:Repo commit -q -m 'AUTHORS; дерево джерела порожнє до першого sync'

        # У житті розширення в базу агента вантажить push Уніки; у тестах kit Уніки немає, тож передумову готує тест — тим самим шляхом, яким запасний шлях sync будує тимчасову ІБ (New-ExtensionInfobase зі стабом)
        # До створення: справжній provision на цій фікстурі зупиняється з рецептом «власника немає» й бази не створює.
        $stop = Invoke-KitCommand -Kit $script:Kit -Command 'provision' -Repo $script:Repo -More @('-Workspace', 'SMP_BankExchange_SMB', '-Apply')
        $stop.ExitCode | Should -Not -Be 0 -Because $stop.Output
        $stop.Output | Should -BeLike '*бракує власника*' -Because $stop.Output
        # Ті самі -MustBeUnder/-RepoRoot/-OwnedRoot, що в provision.psm1, тож guard Assert-SafeWorkPath проходить як у житті.
        Import-Module (Resolve-Path "$PSScriptRoot/../lib/PathSafety.psm1").Path -Force
        Import-Module (Resolve-Path "$PSScriptRoot/../lib/V8.psm1").Path -Force
        $agentWork = Join-Path $script:Repo 'SMP_BankExchange_SMB/build'
        $null = New-ExtensionInfobase -Path (Join-Path $agentWork 'ib') -ExtensionName 'SMP_BankExchange_SMB' `
            -StubPath (Resolve-Path "$PSScriptRoot/../assets/empty-extension").Path -MustBeUnder $agentWork -RepoRoot $script:Repo -OwnedRoot $agentWork -V8Path (Get-V8Path)
        Join-Path $agentWork 'ib/1Cv8.1CD' | Should -Exist
        function script:Run { param([string[]]$Arguments) $out = & pwsh -NoProfile -File $script:Kit @Arguments -RepoRoot $script:Repo 2>&1 | Out-String; [pscustomobject]@{ ExitCode = $LASTEXITCODE; Output = $out } }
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
        # Звичайний шлях sync: розширення є в базі агента, тож запасного шляху (тимчасова ІБ) немає, і версію перенесено в базу.
        $s.Output | Should -Not -BeLike '*запасний шлях*' -Because $s.Output
        $s.Output | Should -Not -BeLike '*База агента не змінювалась*' -Because $s.Output
        $s.Output | Should -BeLike '*тепер містить версію*' -Because $s.Output
        $v = Run @('verify')
        $v.ExitCode | Should -Be 0 -Because $v.Output
        $v.Output | Should -BeLike '*Вердикт: equal*' -Because $v.Output
        # 1.6.0: після verify крок завжди push з sourceSet і force:true, без pull
        $v.Output | Should -BeLike '*unica.run {"op":"push"*"sourceSet":"SMP_BankExchange_SMB"*"force":true*' -Because $v.Output
        $v.Output | Should -Not -BeLike '*"op":"pull"*' -Because $v.Output
        $v.Output | Should -Not -Match '\[-\]'      # -BeLike трактує [-] як клас символів; -Match — літерально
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
        $a.ExitCode | Should -Be 4 -Because $a.Output     # звірка йшла проти старої версії; коміт зроблено
        (git -C $script:Repo rev-parse main) | Should -Not -Be $mainBefore
        $v2 = Run @('verify')
        $v2.ExitCode | Should -Be 0 -Because $v2.Output
    }
}
