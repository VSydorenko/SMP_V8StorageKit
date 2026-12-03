#Requires -Version 7
Describe 'kit sync — розширення без бази агента: зупинка, другої бази kit не створює (фальшива платформа)' {
    # Інваріант (#279): розширення «не знайдено» в базі агента — зупинка з кодом 1 і кроком (push force, якщо дерево
    # в git є; ручне завантаження, якщо ні); тимчасової ІБ і зміни бази агента немає. Лише EXTENSION і лише на цій
    # відповіді. Платформа і раннер — фальшиві процеси (див. Sync.Order.Tests.ps1): «не знайдено» — збій Report у
    # сценарії платформи для бази агента (поле failures.ib); усі виклики платформи — в її журналі.
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        $script:Runner = Get-KitFakeRunnerPath

        # Версія сховища для сценарію фальшивої платформи; вивантаження версії порожнє (files = {}).
        function script:New-StorageVersion {
            param([int]$Version, [string]$Comment = 'версія')
            @{ version = $Version; user = 'gitbot'; comment = $Comment; files = @{} }
        }
        # WithAgentBase: без бази агента виконання зупинилось би в Get-KitSourceInfobase ДО звіту, і
        # тест не дійшов би до звіту (раніша зупинка перевіряла б не те). Каталог сховища — реальний,
        # з накладки: перевірка його існування стоїть перед звітом. Платформа — фальшива, з версіями для кожного
        # сховища; $ReportFailure — текст відповіді, з якою Report у базі агента (не в тимчасовій ІБ) падає;
        # $FailExtension звужує збій до звіту цього розширення. Платформа — у $script:Platform, база агента — в $script:AgentIb.
        function script:New-FallbackRepo {
            param([string]$Name, [System.Collections.IDictionary]$Workspaces, [string]$ReportFailure, [string]$FailExtension,
                [object[]]$Versions = @((New-StorageVersion -Version 1), (New-StorageVersion -Version 2)))
            $p = @{ Root = (Join-Path $TestDrive $Name); WithHooks = $true; WithGitignore = $true; WithAgentBase = $true }
            if ($Workspaces) { $p.Workspaces = $Workspaces }
            $repo = New-KitFakeRepo @p
            $wsDirs = @(Get-KitFakeWorkspaceDirs -Repo $repo)
            $keys = @(Get-KitFakeStorageKeys -Repo $repo)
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
            foreach ($ws in $wsDirs) { Set-KitFakeRunnerPlatform -WorkspaceDir $ws -V8Path $script:Platform.Path }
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
        function script:Get-AgentIbCalls {
            $agent = $script:AgentIb.Replace('/', '\').TrimEnd('\').ToLowerInvariant()
            @(Get-Calls | Where-Object { (Get-CallIb $_) -eq $agent })
        }
        # Зупинка sync: код 1, перший рядок помилки на stderr — `sync: ERROR …`.
        function script:Assert-SyncStops { param($Result, [string]$Like) $Result.ExitCode | Should -Be 1; $Result.Output | Should -BeLike "*sync: ERROR*$Like" }
        $script:NotFound = 'Расширение конфигурации с указанным именем не найдено'
        # Дерево розширення на диску: є хоч один файл або жодного.
        function script:Set-ExtensionTree {
            param([string]$Repo, [bool]$Present)
            $tree = Join-Path $Repo 'Alpha_SMB/cfe/src'
            if (Test-Path -LiteralPath $tree) { Get-ChildItem -LiteralPath $tree -Recurse -File | Remove-Item -Force }
            if ($Present) {
                New-Item -ItemType Directory -Path $tree -Force | Out-Null
                Set-Content -LiteralPath (Join-Path $tree 'Configuration.xml') -Value '<x/>' -Encoding UTF8
            }
        }
        # Тимчасової ІБ немає, база агента бачила лише збійний звіт, гілки дзеркала не створено.
        function script:Assert-NothingElseDone {
            param([string]$Repo)
            (Get-Calls 'CreateInfobase').Count | Should -Be 0
            @(Get-AgentIbCalls | ForEach-Object op) | Should -Be @('Report')
            @(Get-Calls | Where-Object { $_.op -in 'UpdateCfg', 'DumpConfigToFiles', 'LoadConfigFromFiles' }).Count | Should -Be 0
            git -C $Repo rev-parse --verify --quiet refs/heads/storage/Alpha_SMB 2>$null | Should -BeNullOrEmpty
        }
    }

    It 'розширення «не знайдено», дерево в git є — зупинка 1 з кроком push force, без тимчасової ІБ і змін бази агента' {
        $repo = New-FallbackRepo 'fb-ext' -ReportFailure $script:NotFound -FailExtension 'Alpha_SMB'
        Set-ExtensionTree -Repo $repo -Present $true
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        Assert-SyncStops $r "*У базі агента немає розширення 'Alpha_SMB'*"
        $r.Output | Should -BeLike '*"op":"push"*"sourceSet":"Alpha_SMB"*"force":true*'
        $r.Output | Should -Not -BeLike '*тимчасовій ІБ із заглушкою, без власника*'
        Assert-NothingElseDone -Repo $repo
    }

    It 'розширення «не знайдено», дерева немає (перше підключення) — зупинка 1 з кроком заглушки (unica:cfe-init, push force, прибрати дерево) ' {
        $repo = New-FallbackRepo 'fb-notree' -ReportFailure $script:NotFound -FailExtension 'Alpha_SMB'
        Set-ExtensionTree -Repo $repo -Present $false
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo -Params @{ Apply = $true }
        Assert-SyncStops $r "*У базі агента немає розширення 'Alpha_SMB'*"
        $r.Output | Should -BeLike '*Дерева розширення в git ще немає*unica:cfe-init*"op":"push"*"sourceSet":"Alpha_SMB"*"force":true*НЕ комітити*повторіть sync*'
        Assert-NothingElseDone -Repo $repo
    }

    It 'прев''ю (без -Apply) теж зупиняється: без тимчасової ІБ, гілка не створюється' {
        $repo = New-FallbackRepo 'fb-preview' -ReportFailure $script:NotFound -FailExtension 'Alpha_SMB'
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo
        Assert-SyncStops $r "*У базі агента немає розширення 'Alpha_SMB'*"
        Assert-NothingElseDone -Repo $repo
    }

    It 'CONFIGURATION на тому самому тексті — зупинка зі звітом платформи, без тимчасової ІБ' {
        $ws = [ordered]@{ 'Alpha_SMB' = @{ Infobase = 'File=build/ib'; Sets = @(@{ Name = 'base'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }) } }
        $repo = New-FallbackRepo 'fb-cfg' -Workspaces $ws -ReportFailure $script:NotFound
        Assert-SyncStops (Invoke-KitSyncCli -Kit $script:Kit -Repo $repo) '*не найдено*'
        (Get-Calls 'Report').Count | Should -Be 1 -Because 'контроль: збійний звіт справді був'
        (Get-Calls 'CreateInfobase').Count | Should -Be 0
    }

    It 'розширення, інша помилка звіту (автентифікація) — зупинка без кроку push, без тимчасової ІБ' {
        $repo = New-FallbackRepo 'fb-auth' -ReportFailure 'Ошибка аутентификации в хранилище конфигурации'
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo
        Assert-SyncStops $r '*відхилило користувача*'
        $r.Output | Should -Not -BeLike '*У базі агента немає розширення*'
        (Get-Calls 'Report').Count | Should -Be 1 -Because 'контроль: збійний звіт справді був'
        (Get-Calls 'CreateInfobase').Count | Should -Be 0
    }

    It 'розширення, яке Є в базі агента — зупинки немає, прогін доходить до звіту' {
        $repo = New-FallbackRepo 'fb-present' -Versions @(New-StorageVersion -Version 1)
        $r = Invoke-KitSyncCli -Kit $script:Kit -Repo $repo
        $r.Output | Should -Not -BeLike '*У базі агента немає розширення*'
        (Get-Calls 'Report').Count | Should -Be 1 -Because 'контроль: прогін дійшов до звіту сховища'
        (Get-Calls 'CreateInfobase').Count | Should -Be 0
    }
}
