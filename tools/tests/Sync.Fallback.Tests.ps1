#Requires -Version 7
Describe 'kit sync — запасний шлях для розширення без бази агента (фальшива платформа)' {
    # Інваріанти: перемикання на тимчасову ІБ із заглушкою — лише для EXTENSION і лише на відповіді
    # «розширення не знайдено»; весь прогін джерела (звіт і кожна версія) іде в тимчасовій ІБ;
    # база агента не чіпається. Запасний шлях — ознака ДЖЕРЕЛА (попередження в його секції виводу), не прогону.
    # kit sync виконує kit.exe підпроцесом (Invoke-KitSyncCli). Платформа і раннер — фальшиві
    # процеси, не Mock (див. Sync.Order.Tests.ps1): відповідь «не знайдено» — збій Report у сценарії платформи для
    # бази агента (поле failures.ib), тимчасова ІБ — справжній CreateInfobase фальшивої платформи, усі виклики — в
    # її журналі.
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $libDir = (Resolve-Path "$PSScriptRoot/../lib").Path
        $order = Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8 |
            ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') }
        foreach ($name in $order) { Import-Module (Join-Path $libDir "$name.psm1") -Force }
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        $script:Runner = Get-KitFakeRunnerPath

        # Версія сховища для сценарію фальшивої платформи; вивантаження версії порожнє (files = {}).
        function script:New-StorageVersion {
            param([int]$Version, [string]$Comment = 'версія')
            @{ version = $Version; user = 'gitbot'; comment = $Comment; files = @{} }
        }
        # WithAgentBase: без бази агента виконання зупинилось би в Get-KitSourceInfobase ДО звіту, і
        # тест не дійшов би до запасного шляху (kit-dev, case 21 (б)). Каталог сховища — реальний,
        # з накладки: перевірка його існування стоїть перед звітом. Платформа — фальшива, з версіями для кожного
        # сховища; $ReportFailure — текст відповіді, з якою Report у базі агента (не в тимчасовій ІБ) падає;
        # $FailExtension звужує збій до звіту цього розширення. Платформа — у $script:Platform, база агента — в $script:AgentIb.
        function script:New-FallbackRepo {
            param([string]$Name, [System.Collections.IDictionary]$Workspaces, [string]$ReportFailure, [string]$FailExtension,
                [object[]]$Versions = @((New-StorageVersion -Version 1), (New-StorageVersion -Version 2)))
            $p = @{ Root = (Join-Path $TestDrive $Name); WithHooks = $true; WithGitignore = $true; WithAgentBase = $true }
            if ($Workspaces) { $p.Workspaces = $Workspaces }
            $repo = New-KitFakeRepo @p
            $ctx0 = Invoke-KitPreflight -RepoRoot $repo
            $keys = @($ctx0.Workspaces | ForEach-Object { $_.Sources } | Where-Object Truth -eq 'storage' | ForEach-Object Key)
            $storages = @(); $lines = @('storages:')
            foreach ($k in $keys) {
                $d = Join-Path $TestDrive "$Name-storage-$k"; New-Item -ItemType Directory -Path $d -Force | Out-Null
                $lines += "  ${k}: '$d'"; $storages += @{ path = $d; versions = $Versions }
            }
            Set-Content -LiteralPath (Join-Path $repo 'v8storagekit.local.yaml') -Encoding UTF8 -Value ($lines -join "`n")
            $script:AgentIb = Join-Path $repo 'Alpha_SMB/build/ib'
            $scenario = @{ storages = $storages }
            if ($ReportFailure) {
                $f = @{ op = 'Report'; ib = $script:AgentIb; exit = 1; out = $ReportFailure }
                if ($FailExtension) { $f.extension = $FailExtension }
                $scenario.failures = @($f)
            }
            $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-platform") -Scenario $scenario
            foreach ($ws in @($ctx0.Workspaces)) { Set-KitFakeRunnerPlatform -WorkspaceDir $ws.FullPath -V8Path $script:Platform.Path }
            # Копія лишається чистою для справжнього злиття в main: файл відповіді раннера лежить у воркспейсі.
            Add-Content -LiteralPath (Join-Path $repo '.git/info/exclude') -Value 'fake-platforms.json' -Encoding UTF8
            $repo
        }
        function script:Get-CallIb {
            param($Call)
            $a = [string[]]$Call.argv
            $i = [array]::IndexOf($a, '/F')
            $v = if ($i -ge 0) { $a[$i + 1] } else { ($a | Where-Object { $_ -like 'File=*' } | Select-Object -First 1) -replace '^File=', '' }
            "$v".Trim().Trim('"').TrimEnd(';').Replace('/', '\').TrimEnd('\').ToLowerInvariant()
        }
        function script:Get-Calls { param([string]$Op) @(Get-KitFakePlatformCalls -Platform $script:Platform | Where-Object { -not $Op -or $_.op -eq $Op }) }
        # Виклики платформи в базі, яка не є базою агента (тимчасова ІБ запасного шляху).
        function script:Get-TempIbCalls {
            $agent = $script:AgentIb.Replace('/', '\').TrimEnd('\').ToLowerInvariant()
            @(Get-Calls | Where-Object { $_.op -ne 'CreateInfobase' -and (Get-CallIb $_) -ne $agent })
        }
        function script:Get-AgentIbCalls {
            $agent = $script:AgentIb.Replace('/', '\').TrimEnd('\').ToLowerInvariant()
            @(Get-Calls | Where-Object { (Get-CallIb $_) -eq $agent })
        }
        # Зупинка sync: код 1, перший рядок помилки на stderr — `sync: ERROR …`.
        function script:Assert-SyncStops { param($Result, [string]$Like) $Result.ExitCode | Should -Be 1; $Result.Output | Should -BeLike "*sync: ERROR*$Like" }
        $script:NotFound = 'Расширение конфигурации с указанным именем не найдено'
    }


    It 'розширення «не знайдено» в базі агента — прогін у тимчасовій ІБ, попередження, коміти, база агента не чіпана' {
        $repo = New-FallbackRepo 'fb-ext' -ReportFailure $script:NotFound -FailExtension 'Alpha_SMB'
        # Користувач бази агента задано: у тимчасовій ІБ його бути не мусить.
        Set-KitFakeAgentBase -Repo $repo -Connection 'File=build/ib' -User 'agent'
        $out = (Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }).Output
        $out | Should -BeLike '*прогін у тимчасовій ІБ із заглушкою*'
        $out | Should -BeLike '*База агента не змінювалась*'
        $out | Should -Not -BeLike '*тепер містить версію*'
        @(git -C $repo log --format=%H storage/Alpha_SMB).Count | Should -Be 2
        # База агента бачила лише збійний звіт; кожна інша платформна операція (звіт, UpdateCfg і дамп кожної версії) — у тимчасовій ІБ.
        @(Get-AgentIbCalls | ForEach-Object op) | Should -Be @('Report')
        $temp = Get-TempIbCalls
        @($temp | Where-Object op -eq 'UpdateCfg').Count | Should -Be 2
        @($temp | Where-Object op -eq 'DumpConfigToFiles').Count | Should -Be 2
        # Користувач тимчасової ІБ — порожній (у ній користувачів немає), не користувач бази агента.
        @($temp | Where-Object { $_.argv -contains '/N' }).Count | Should -Be 0
        (Get-AgentIbCalls)[0].argv | Should -Contain '/N' -Because 'контроль: звіт у базі агента ніс користувача'
        (Get-Calls 'CreateInfobase').Count | Should -Be 1
        # Тимчасова ІБ розширення теж іде на платформі раннера, а не на Get-V8Path: інша платформа тут не існує,
        # тож CreateInfobase у журналі фальшивої платформи раннера — і є доказом.
    }

    It 'Fallback — поле запису джерела: одне розширення запасним шляхом, інше штатно в тому самому прогоні' {
        $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'; Sets = @(
            @{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }
            @{ Name = 'Beta_SMB';  Type = 'EXTENSION'; Path = 'cfe2/src' }) } }
        $repo = New-FallbackRepo 'fb-two' -Workspaces $ws -ReportFailure $script:NotFound -FailExtension 'Alpha_SMB'
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        # Обидва джерела перенесено (по гілці на джерело); запасний шлях — лише в Alpha_SMB: попередження називає тільки його.
        git -C $repo rev-parse --verify --quiet refs/heads/storage/Alpha_SMB | Should -Not -BeNullOrEmpty
        git -C $repo rev-parse --verify --quiet refs/heads/storage/Beta_SMB | Should -Not -BeNullOrEmpty
        $r.Output | Should -BeLike "*розширення 'Alpha_SMB' ще немає в базі агента*"
        $r.Output | Should -Not -BeLike "*розширення 'Beta_SMB' ще немає в базі агента*"
        (Get-Calls 'CreateInfobase').Count | Should -Be 1
    }

    It 'прев''ю (без -Apply) теж перемикається: звіт у тимчасовій ІБ, гілка не створюється' {
        $repo = New-FallbackRepo 'fb-preview' -ReportFailure $script:NotFound -FailExtension 'Alpha_SMB'
        $null = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo
        (Get-Calls 'CreateInfobase').Count | Should -Be 1
        @(Get-TempIbCalls | Where-Object op -eq 'Report').Count | Should -Be 1
        @(Get-TempIbCalls | Where-Object { $_.op -notin 'Report', 'LoadConfigFromFiles' }).Count | Should -Be 0 -Because 'прев''ю — лише звіт (і заглушка при створенні тимчасової ІБ), без реплею'
        git -C $repo rev-parse --verify --quiet refs/heads/storage/Alpha_SMB 2>$null | Should -BeNullOrEmpty
    }

    It 'CONFIGURATION на тому самому тексті — зупинка, як зараз, без тимчасової ІБ' {
        $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'; Sets = @(@{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }) } }
        $repo = New-FallbackRepo 'fb-cfg' -Workspaces $ws -ReportFailure $script:NotFound
        Assert-SyncStops (Invoke-KitSyncCli -Kit $script:Kit -Repo $repo) '*не найдено*'
        (Get-Calls 'Report').Count | Should -Be 1 -Because 'контроль: збійний звіт справді був'
        (Get-Calls 'CreateInfobase').Count | Should -Be 0
    }

    It 'розширення, інша помилка звіту (автентифікація) — зупинка, без тимчасової ІБ' {
        $repo = New-FallbackRepo 'fb-auth' -ReportFailure 'Ошибка аутентификации в хранилище конфигурации'
        # kit обертає відповідь платформи про автентифікацію власним текстом.
        Assert-SyncStops (Invoke-KitSyncCli -Kit $script:Kit -Repo $repo) '*відхилило користувача*'
        (Get-Calls 'Report').Count | Should -Be 1 -Because 'контроль: збійний звіт справді був'
        (Get-Calls 'CreateInfobase').Count | Should -Be 0
    }

    It 'запасний шлях — кроку вирівнювання немає: база агента не зрушена, нічого вирівнювати' {
        $repo = New-FallbackRepo 'fb-noalign' -ReportFailure $script:NotFound -FailExtension 'Alpha_SMB'
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        $text = $r.Output
        $r.ExitCode | Should -Be 0
        $text | Should -BeLike '*прогін у тимчасовій ІБ із заглушкою*' -Because 'контроль: це справді запасний шлях'
        $text | Should -Not -BeLike '*"op":"pull"*'
        $text | Should -Not -BeLike '*"op":"push"*'
    }

    It 'розширення, яке Є в базі агента — запасний шлях не вмикається' {
        $repo = New-FallbackRepo 'fb-present' -Versions @(New-StorageVersion -Version 1)
        $null = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo
        (Get-Calls 'Report').Count | Should -Be 1 -Because 'контроль: прогін дійшов до звіту сховища'
        (Get-Calls 'CreateInfobase').Count | Should -Be 0
    }

    It '#26: запасний шлях — тимчасова ІБ не отримує пароль бази агента (звіт і checkout)' {
        $repo = New-FallbackRepo 'fb-pwd' -ReportFailure $script:NotFound -FailExtension 'Alpha_SMB'
        Set-KitFakeAgentBase -Repo $repo -Connection 'File=build/ib' -User 'agent' -Password 'Fb-agent-pw'
        $null = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        # Контроль: до перемикання звіт по базі агента справді ніс її пароль.
        $agentCalls = Get-AgentIbCalls
        @($agentCalls | Where-Object { $_.op -eq 'Report' -and (($_.argv -join ' ') -like '*Fb-agent-pw*') }).Count | Should -Be 1
        # Після перемикання — і звіт, і платформні виклики в тимчасовій ІБ без пароля (і без користувача бази агента).
        $tmp = Get-TempIbCalls
        $tmp.Count | Should -BeGreaterThan 1
        @($tmp | Where-Object { ($_.argv -join ' ') -like '*Fb-agent-pw*' -or $_.argv -contains '/P' }).Count | Should -Be 0
    }
}
