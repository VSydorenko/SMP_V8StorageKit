#Requires -Version 7
Describe 'kit sync — порядок джерел клієнтського воркспейсу й попередження (фальшива платформа)' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $libDir = (Resolve-Path "$PSScriptRoot/../lib").Path
        $order = Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8 |
            ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') }
        foreach ($name in $order) { Import-Module (Join-Path $libDir "$name.psm1") -Force }
        Import-Module (Resolve-Path "$PSScriptRoot/../commands/sync.psm1").Path -Force
        # Раннер і платформа — фальшиві процеси, не Mock: фальшивий v8-runner (-RunnerPath) віддає на platforms шлях
        # фальшивої платформи з fake-platforms.json у теці воркспейсу; платформа відповідає за сценарієм і пише журнал.
        $script:Runner = Get-KitFakeRunnerPath

        # Репозиторій, сховища з ключів і фальшива платформа, в сценарії якої ці сховища є (без версій: прев'ю).
        function script:New-OrderRepo {
            param([string]$Name, $Workspaces = (New-KitClientWorkspaces), [string]$ManifestText, [string[]]$StorageKeys = @('ExtA', 'base', 'Доработки'))
            $repoArgs = @{ Root = (Join-Path $TestDrive $Name); Workspaces = $Workspaces; WithHooks = $true; WithGitignore = $true; WithAgentBase = $true }
            if ($ManifestText) { $repoArgs.ManifestText = $ManifestText }
            $repo = New-KitFakeRepo @repoArgs
            $storages = @(); $lines = [System.Collections.Generic.List[string]]::new(); $lines.Add('storages:')
            foreach ($k in $StorageKeys) {
                $d = Join-Path $TestDrive "$Name-storage-$k"; New-Item -ItemType Directory -Path $d -Force | Out-Null
                $lines.Add("  ${k}: '$d'"); $storages += @{ path = $d; versions = @() }
            }
            if (-not $ManifestText) { Set-Content -LiteralPath (Join-Path $repo 'v8storagekit.local.yaml') -Encoding UTF8 -Value ($lines -join "`n") }
            $platform = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-platform") -Scenario @{ storages = $storages }
            foreach ($ws in @($Workspaces.Keys)) { Set-KitFakeRunnerPlatform -WorkspaceDir (Join-Path $repo $ws) -V8Path $platform.Path }
            [pscustomobject]@{ Repo = $repo; Platform = $platform }
        }
        # Порядок звітів сховища = порядок обробки джерел; '<CONFIGURATION>' — звіт без -Extension.
        function script:Get-ReportOrder {
            param($Platform)
            @(Get-KitFakePlatformCalls -Platform $Platform | Where-Object op -eq 'Report' | ForEach-Object {
                    $i = [array]::IndexOf([string[]]$_.argv, '-Extension')
                    if ($i -ge 0) { $_.argv[$i + 1] } else { '<CONFIGURATION>' } })
        }
        # Прев'ю (без -Apply) кличе платформу лише для звіту сховища — будь-яка інша операція тут дефект.
        function script:Assert-OnlyReports {
            param($Platform)
            @(Get-KitFakePlatformCalls -Platform $Platform | Where-Object op -ne 'Report' | ForEach-Object op) | Should -BeNullOrEmpty
        }
    }

    It 'CONFIGURATION обробляється першим, хоча в маніфесті він другий; розширення — у маніфестному порядку' {
        $t = New-OrderRepo 'order'
        $null = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $t.Repo) -RunnerPath $script:Runner
        Get-ReportOrder $t.Platform | Should -Be @('<CONFIGURATION>', 'ExtA', 'Доработки')
        Assert-OnlyReports $t.Platform
    }

    It '-Source з розширенням при CONFIGURATION під storage у воркспейсі — попередження, не зупинка' {
        $t = New-OrderRepo 'warn-ext'
        $out = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $t.Repo) -Source 'ExtA' -RunnerPath $script:Runner 6>&1 | Out-String
        $out | Should -BeLike '*base*не синхронізовано*'
        Get-ReportOrder $t.Platform | Should -Be @('ExtA')
        Assert-OnlyReports $t.Platform
    }

    It 'повний прогін воркспейсу — попередження немає' {
        $t = New-OrderRepo 'no-warn'
        $out = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $t.Repo) -RunnerPath $script:Runner 6>&1 | Out-String
        $out | Should -Not -BeLike '*не синхронізовано*'
        Get-ReportOrder $t.Platform | Should -Be @('<CONFIGURATION>', 'ExtA', 'Доработки') -Because 'контроль: прогін справді дійшов до платформи'
        Assert-OnlyReports $t.Platform
    }

    It '-Source base — попередження немає' {
        $t = New-OrderRepo 'no-warn-base'
        $out = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $t.Repo) -Source 'base' -RunnerPath $script:Runner 6>&1 | Out-String
        $out | Should -Not -BeLike '*не синхронізовано*'
        Get-ReportOrder $t.Platform | Should -Be @('<CONFIGURATION>')
        Assert-OnlyReports $t.Platform
    }

    It 'вимкнене джерело без source-set: префлайт Strict не зупиняється, прев''ю обробляє звичайні джерела' {
        $lines = [System.Collections.Generic.List[string]]::new()
        foreach ($l in 'version: 1', 'product: Fake', 'workspaces:', '  - path: Client_UNF', '    sources:') { $lines.Add($l) }
        foreach ($k in 'ExtA', 'base', 'Доработки') { $lines.Add("      ${k}: { truth: storage, storage: { path: '$(Join-Path $TestDrive "disabled-storage-$k")' } }") }
        $lines.Add("      Нове: { truth: storage, storage: { path: 'C:\no-such-storage-new' }, enabled: false, reason: 'сховище ще не заведено' }")
        $t = New-OrderRepo 'disabled' -ManifestText ($lines -join "`n")
        $ctx = Invoke-KitPreflight -RepoRoot $t.Repo
        @($ctx.DisabledSources.Key) | Should -Be @('Нове')
        $null = Invoke-KitSync -Context $ctx -RunnerPath $script:Runner
        Get-ReportOrder $t.Platform | Should -Be @('<CONFIGURATION>', 'ExtA', 'Доработки')
        Assert-OnlyReports $t.Platform
    }

    It 'два воркспейси: порядок воркспейсів маніфестний, CONFIGURATION першим у кожному' {
        $ws = New-KitClientWorkspaces
        $ws['Second_UNF'] = @{ Infobase = 'File=build/ib'; Sets = @(
            @{ Name = 'ExtC';  Type = 'EXTENSION';     Path = 'cfe/ExtC/src' }
            @{ Name = 'base2'; Type = 'CONFIGURATION'; Path = 'cf/src'; Truth = 'storage' }) }
        $t = New-OrderRepo 'two-ws' -Workspaces $ws -StorageKeys @('ExtA', 'base', 'Доработки', 'ExtC', 'base2')
        $null = Invoke-KitSync -Context (Invoke-KitPreflight -RepoRoot $t.Repo) -RunnerPath $script:Runner
        Get-ReportOrder $t.Platform | Should -Be @('<CONFIGURATION>', 'ExtA', 'Доработки', '<CONFIGURATION>', 'ExtC')
        Assert-OnlyReports $t.Platform
    }
}
