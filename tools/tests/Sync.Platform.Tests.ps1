#Requires -Version 7
Describe 'kit sync/verify — платформу для бази агента обирає раннер, перед платформою agent release (Unica 0.16; фальшива платформа)' {
    # Обидві команди викликаються в цьому процесі; платформа й раннер — фальшиві процеси, не Mock (див. Sync.Order.Tests.ps1):
    # -RunnerPath веде у фальшивий раннер, той віддає на platforms шлях фальшивої платформи й дописує свої виклики (agent,
    # platforms) у журнал цієї платформи — тож порядок «платформа раннера, agent release, звіт, оновлення/вивантаження»
    # видно в одному Get-KitFakePlatformCalls. Платформа, яку не дав раннер, у цей журнал не потрапила б: збіг очікуваних
    # викликів із журналом і є доказ, що кожен виклик пішов на платформу раннера, а не на знайдену через Get-V8Path.
    # Мок лишився лише для Get-KitRunnerPath у двох тестах «раннера немає» (причина — біля тестів).
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $libDir = (Resolve-Path "$PSScriptRoot/../lib").Path
        $order = Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8 |
            ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') }
        foreach ($name in $order) { Import-Module (Join-Path $libDir "$name.psm1") -Force }
        Import-Module (Resolve-Path "$PSScriptRoot/../commands/sync.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        # verify виконує kit.exe (#240): чорна скринька, платформа й раннер — фальшиві процеси.
        function script:Invoke-Verify { param([string]$Repo, [string[]]$More = @()) Invoke-KitCommand -Kit $script:Kit -Command 'verify' -Repo $Repo -More $More }
        $script:Runner = Get-KitFakeRunnerPath

        # Версія сховища для сценарію: вивантаження — Configuration.xml розширення Alpha_SMB.
        function script:New-StorageVersion {
            param([int]$Version)
            @{ version = $Version; user = 'gitbot'; date = '01.01.2026'; time = '09:00:00'; comment = 'версія'
               files = @{ 'Configuration.xml' = (New-KitFakeConfigurationXml -Name 'Alpha_SMB') } }
        }
        # Репозиторій, сховища з ключів джерел зі сховищем, фальшива платформа з $Versions у кожному сховищі (в
        # $script:Platform), фальшивий раннер на кожному воркспейсі пише у журнал цієї платформи.
        function script:New-PlatformRepo {
            param([string]$Name, $Workspaces, [switch]$NoAgentBase, [object[]]$Versions = @())
            $p = @{ Root = (Join-Path $TestDrive $Name); WithHooks = $true; WithGitignore = $true; WithAgentBase = (-not $NoAgentBase) }
            if ($Workspaces) { $p.Workspaces = $Workspaces }
            $repo = New-KitFakeRepo @p
            $ctx0 = Invoke-KitPreflight -RepoRoot $repo
            $keys = @($ctx0.Workspaces | ForEach-Object { $_.Sources } | Where-Object Truth -eq 'storage' | ForEach-Object Key)
            $lines = @('storages:'); $storages = @()
            foreach ($k in $keys) {
                $d = Join-Path $TestDrive "$Name-storage-$k"; New-Item -ItemType Directory -Path $d -Force | Out-Null
                $lines += "  ${k}: '$d'"; $storages += @{ path = $d; versions = @($Versions) }
            }
            Set-Content -LiteralPath (Join-Path $repo 'v8storagekit.local.yaml') -Encoding UTF8 -Value ($lines -join "`n")
            $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-platform") -Scenario @{ storages = $storages }
            # Файл відповіді раннера лежить у воркспейсі всередині репозиторію: без виключення копія брудна.
            Add-Content -LiteralPath (Join-Path $repo '.git/info/exclude') -Value 'fake-platforms.json', 'fake-runner-journal.txt' -Encoding UTF8
            foreach ($ws in @($ctx0.Workspaces)) { Set-KitFakeRunnerPlatform -WorkspaceDir $ws.FullPath -V8Path $script:Platform.Path -Journal $script:Platform }
            $repo
        }
        # Основна конфігурація під сховищем, дзеркало вже на v6, у звіті v6 і v7.
        function script:New-MirroredPlatformRepo {
            param([string]$Name)
            $repo = New-PlatformRepo $Name -Versions @((New-StorageVersion 6), (New-StorageVersion 7))
            Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' `
                -FileName 'Configuration.xml' -Content (New-KitFakeConfigurationXml -Name 'Alpha_SMB') `
                -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 6')
            $repo
        }
        # Послідовність викликів раннера й платформи (op) — одним списком, у порядку виконання.
        function script:Get-OpOrder { @(Get-KitFakePlatformCalls -Platform $script:Platform | ForEach-Object op) }
        function script:Get-Ops { param([string]$Op) @(Get-KitFakePlatformCalls -Platform $script:Platform | Where-Object op -eq $Op) }
    }

    BeforeEach {
        # Внутрішній Mock (не межа платформи): злиття в main не потрібне цим тестам.
        Mock -ModuleName sync Invoke-KitMainMerge { $true }
    }

    It 'sync -Apply: звіт і кожен виклик платформи йдуть на платформу раннера' {
        $repo = New-MirroredPlatformRepo 'sync-apply'
        $text = & { $null = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner } 6>&1 | Out-String
        # Звіт + UpdateCfg + DumpConfigToFiles однієї версії: усі три — у журналі платформи раннера, інших викликів немає.
        (Get-Ops 'Report').Count | Should -Be 1
        (Get-Ops 'UpdateCfg').Count | Should -Be 1
        (Get-Ops 'DumpConfigToFiles').Count | Should -Be 1
        @(Get-OpOrder | Where-Object { $_ -notlike 'runner:*' }).Count | Should -Be 3
        $text | Should -BeLike '*Платформа:  8.3.27.9999 (обрав раннер)*'
    }

    It 'sync: порядок — платформа, agent release, звіт, лише потім платформні виклики (Apply)' {
        $repo = New-MirroredPlatformRepo 'sync-order'
        $null = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner 6>$null
        Get-OpOrder | Should -Be @('runner:platforms', 'runner:agent', 'Report', 'UpdateCfg', 'DumpConfigToFiles')
    }

    It 'sync без -Apply: прев''ю теж читає звіт через платформу — спершу платформа й release' {
        $repo = New-MirroredPlatformRepo 'sync-preview'
        $null = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -RunnerPath $script:Runner 6>$null
        Get-OpOrder | Should -Be @('runner:platforms', 'runner:agent', 'Report')
    }

    It 'sync: платформа визначається раз на воркспейс, release — перед звітом кожного джерела' {
        $repo = New-PlatformRepo 'sync-cache' (New-KitClientWorkspaces)
        $null = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -RunnerPath $script:Runner 6>$null
        # Клієнтський воркспейс: три джерела (base, ExtA, Доработки) на одному воркспейсі.
        Get-OpOrder | Should -Be @('runner:platforms', 'runner:agent', 'Report', 'runner:agent', 'Report', 'runner:agent', 'Report')
    }

    It 'sync: явний -RunnerPath доходить до раннера (раннер із ним викликано, з іншим шляхом — зупинка до платформи)' {
        $repo = New-MirroredPlatformRepo 'sync-runnerpath'
        $null = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -RunnerPath $script:Runner 6>$null
        (Get-Ops 'runner:platforms').Count | Should -Be 1
        (Get-Ops 'runner:agent').Count | Should -Be 1
        # Контроль: шлях справді береться з параметра — неіснуючий раннер зупиняє sync до першого звернення до платформи.
        $repo2 = New-MirroredPlatformRepo 'sync-runnerpath-bad'
        { Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo2) -RunnerPath (Join-Path $TestDrive 'no-such-runner.cmd') 6>$null } | Should -Throw
        @(Get-KitFakePlatformCalls -Platform $script:Platform) | Should -BeNullOrEmpty
    }

    # Get-KitRunnerPath читає реєстр плагінів поточного користувача, де Уніка встановлена, а sync/verify параметра
    # реєстру не мають — «раннера немає» без Mock не відтворити; мок лишено лише на цій межі, платформа тут фальшива.
    It 'раннера немає: sync зупиняється до першого звернення до платформи, у тексті — пояснення з винятку' {
        $repo = New-MirroredPlatformRepo 'sync-no-runner'
        Mock -ModuleName sync Get-KitRunnerPath { throw 'Раннер не знайдено: Unica не встановлена. ПОЯСНЕННЯ-ТЕСТ' }
        $err = $null
        try { $null = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true 6>$null } catch { $err = $_.Exception.Message }
        $err | Should -BeLike '*Раннер не знайдено*ПОЯСНЕННЯ-ТЕСТ*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform) | Should -BeNullOrEmpty -Because 'ні раннер, ні платформа не кликались'
    }

    It 'порядок зупинок: бази агента немає — зупинка з рецептом provision, а не «Раннер не знайдено» (раннер резолвиться після аудиту бази)' {
        $repo = New-PlatformRepo 'sync-no-base-first' -NoAgentBase -Versions @(New-StorageVersion 7)
        $err = $null
        # Раннер, якого не існує: якби команда зверталась до нього до аудиту бази, у тексті була б помилка раннера.
        try { $null = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath (Join-Path $TestDrive 'no-such-runner.cmd') 6>$null } catch { $err = $_.Exception.Message }
        $err | Should -BeLike '*v8storagekit:infobase-agent*'
        $err | Should -Not -BeLike '*не JSON*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform) | Should -BeNullOrEmpty
    }

    It 'раннер не визначив платформу: sync зупиняється з текстом раннера до release і до звіту' {
        $repo = New-MirroredPlatformRepo 'sync-no-platform'
        # Відповідь раннера ok:false (знімок справжньої відповіді «no infobase is selected»), замість платформи.
        foreach ($ws in @((Invoke-KitPreflight -RepoRoot $repo).Workspaces)) {
            Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'fixtures/runner/platforms-no-infobase.json') -Destination (Join-Path $ws.FullPath 'fake-platforms.json') -Force
        }
        $err = $null
        try { $null = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $repo) -Apply $true -RunnerPath $script:Runner 6>$null } catch { $err = $_.Exception.Message }
        $err | Should -BeLike '*no infobase is selected*'
        Get-OpOrder | Should -Be @('runner:platforms') -Because 'ні release, ні звіт, ні оновлення бази'
    }

    It 'verify: платформа раннера й release — перед дампом; прив''язка і дамп ідуть на платформу раннера' {
        $repo = New-MirroredPlatformRepo 'verify-order'
        $r = Invoke-Verify -Repo $repo -More @('-Ref', 'storage/Alpha_SMB', '-RunnerPath', $script:Runner)
        $r.ExitCode | Should -BeIn 0, 4
        Get-OpOrder | Should -Be @('runner:platforms', 'runner:agent', 'UpdateCfg', 'DumpConfigToFiles')
    }

    It 'verify: явний -RunnerPath доходить до раннера; платформа — раз на воркспейс' {
        $repo = New-MirroredPlatformRepo 'verify-runnerpath'
        $text = (Invoke-Verify -Repo $repo -More @('-Ref', 'storage/Alpha_SMB', '-RunnerPath', $script:Runner)).Output
        (Get-Ops 'runner:platforms').Count | Should -Be 1
        (Get-Ops 'runner:agent').Count | Should -Be 1
        $text | Should -BeLike '*Платформа:  8.3.27.9999 (обрав раннер)*'
    }

    # Реєстр плагінів користувача чорною скринькою не підмінити (Mock у Rust немає), тож зупинку «раннера не вдалось
    # запустити» перевіряє неіснуючий -RunnerPath: нічого не дійшло ні до release, ні до платформи.
    It 'verify: раннер не запускається — зупинка до release і до дампу, код 1' {
        $repo = New-MirroredPlatformRepo 'verify-no-runner'
        $r = Invoke-Verify -Repo $repo -More @('-Ref', 'storage/Alpha_SMB', '-RunnerPath', (Join-Path $TestDrive 'no-such-runner.cmd'))
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*verify: ERROR*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform) | Should -BeNullOrEmpty
    }
}
