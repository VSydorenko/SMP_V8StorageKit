#Requires -Version 7
Describe 'kit sync — автор на конкретну версію сховища (фальшива платформа)' {
    # Invoke-KitSync викликається напряму, у цьому процесі (той самий прийом, що в Sync.Merge.Tests.ps1).
    # Платформа і раннер — фальшиві процеси, не Mock: версії сховища — у сценарії фальшивої платформи, її виклики —
    # в журналі (Get-KitFakePlatformCalls), раннер — -RunnerPath (див. Sync.Order.Tests.ps1).
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force

        $libDir = (Resolve-Path "$PSScriptRoot/../lib").Path
        $order = Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8 |
            ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') }
        foreach ($name in $order) { Import-Module (Join-Path $libDir "$name.psm1") -Force }
        Import-Module (Resolve-Path "$PSScriptRoot/../commands/sync.psm1").Path -Force
        $script:Runner = Get-KitFakeRunnerPath

        function script:New-KitTestContext {
            param([Parameter(Mandatory)][string]$Repo)
            Invoke-KitPreflight -RepoRoot $Repo
        }
        # Версія сховища для сценарію фальшивої платформи; вивантаження версії порожнє (files = {}).
        function script:New-StorageVersion {
            param([int]$Version, [string]$User = 'gitbot', [string]$Comment = 'версія')
            @{ version = $Version; user = $User; comment = $Comment; files = @{} }
        }
        function script:New-AuthorsRepo {
            param([string]$Name, [string[]]$AuthorsLines, [object[]]$Versions)
            $repo = New-KitFakeRepo -Root (Join-Path $TestDrive $Name) -WithHooks -WithGitignore -WithAgentBase
            $storageDir = Join-Path $TestDrive "$Name-storage"; New-Item -ItemType Directory -Path $storageDir -Force | Out-Null
            Set-Content -LiteralPath (Join-Path $repo 'v8storagekit.local.yaml') -Encoding UTF8 -Value (@('storages:', "  Alpha_SMB: '$storageDir'") -join "`n")
            Set-Content -LiteralPath (Join-Path $repo 'AUTHORS') -Encoding UTF8 -Value $AuthorsLines
            $platform = New-KitFakePlatform -Root (Join-Path $TestDrive "$Name-platform") -Scenario @{ storages = @(@{ path = $storageDir; versions = $Versions }) }
            Set-KitFakeRunnerPlatform -WorkspaceDir (Join-Path $repo 'Alpha_SMB') -V8Path $platform.Path
            [pscustomobject]@{ Repo = $repo; Platform = $platform }
        }
        # Прев'ю кличе платформу лише для звіту сховища — будь-яка інша операція тут дефект.
        function script:Assert-OnlyReports {
            param($Platform)
            @(Get-KitFakePlatformCalls -Platform $Platform | Where-Object op -ne 'Report' | ForEach-Object op) | Should -BeNullOrEmpty
        }
    }

    It 'спільний логін без рядка — зупинка на прев''ю, перелік конкретних версій, платформа не викликана' {
        $t = New-AuthorsRepo 'shared-stop' @('gitbot=Test Bot <test@example.invalid>', 'Alpha_SMB#2=Іван Петренко <ivan@example.invalid>') @(
            (New-StorageVersion -Version 1 -User 'Робоча база'),
            (New-StorageVersion -Version 2 -User 'Робоча база'),
            (New-StorageVersion -Version 3 -User 'Робоча база'))
        # Виняток — у змінну, Write-Host — через 6>&1 (той самий прийом, що в Sync.Order.Tests.ps1).
        $script:SyncError = $null
        $text = & { try { Invoke-KitSync -Context (New-KitTestContext -Repo $t.Repo) -RunnerPath $script:Runner } catch { $script:SyncError = $_.Exception.Message } } 6>&1 | Out-String
        $script:SyncError | Should -BeLike '*невідомих авторів*'
        $text | Should -BeLike '*Невідомі автори*'
        $text | Should -BeLike '*Alpha_SMB#1=*'
        $text | Should -BeLike '*Alpha_SMB#3=*'
        $text | Should -Not -BeLike '*Alpha_SMB#2=*'
        @(Get-KitFakePlatformCalls -Platform $t.Platform | Where-Object op -eq 'Report').Count | Should -Be 1 -Because 'контроль: прогін дійшов до звіту сховища'
        Assert-OnlyReports $t.Platform
    }

    It 'перелік: рядок на логін — перед блоком версій, рядки версій підряд, жоден рядок-заготовка не має хвоста' {
        $t = New-AuthorsRepo 'shared-order' @('gitbot=Test Bot <test@example.invalid>') @(
            (New-StorageVersion -Version 1 -User 'Робоча база' -Comment 'перша'),
            (New-StorageVersion -Version 2 -User 'Робоча база' -Comment 'друга'),
            (New-StorageVersion -Version 3 -User 'Робоча база' -Comment 'третя'))
        $script:SyncError = $null
        $text = & { try { Invoke-KitSync -Context (New-KitTestContext -Repo $t.Repo) -RunnerPath $script:Runner } catch { $script:SyncError = $_.Exception.Message } } 6>&1 | Out-String
        $lines = @($text -split "`r?`n")
        $templates = @($lines | Where-Object { $_ -match "^\s+.+?=Ім'я <пошта>\s*$" })
        # Порядок — той, який споживає Complete-Authors (Sync.Storage.Tests.ps1): спершу логін, далі версії.
        $templates.Count | Should -Be 4
        $templates[0].Trim() | Should -Be "Робоча база=Ім'я <пошта>"
        @($templates[1..3] | ForEach-Object { $_.Trim() }) | Should -Be @("Alpha_SMB#1=Ім'я <пошта>", "Alpha_SMB#2=Ім'я <пошта>", "Alpha_SMB#3=Ім'я <пошта>")
        # Рядки версій — підряд, між ними нічого не стоїть.
        $idx = @(0..($lines.Count - 1) | Where-Object { $lines[$_] -match "^\s+Alpha_SMB#\d+=Ім'я <пошта>\s*$" })
        ($idx[-1] - $idx[0]) | Should -Be 2
        # Коментар версії — окремий рядок, а не хвіст рядка-заготовки; і він є.
        $text | Should -BeLike '*третя*'
        Assert-OnlyReports $t.Platform
    }

    It '-Apply: версія з рядком на версію — під цією особою, решта — під логіном; Storage-User — сирий логін' {
        $t = New-AuthorsRepo 'shared-apply' @('gitbot=Test Bot <test@example.invalid>', 'Робоча база=Спільна Особа <shared@example.invalid>', 'Alpha_SMB#2=Іван Петренко <ivan@example.invalid>') @(
            (New-StorageVersion -Version 1 -User 'Робоча база'),
            (New-StorageVersion -Version 2 -User 'Робоча база'))
        $repo = $t.Repo
        Mock -ModuleName sync Invoke-KitMainMerge { $true }
        $r = Invoke-KitSync -Context (New-KitTestContext -Repo $repo) -Apply $true -RunnerPath $script:Runner
        $r.ExitCode | Should -Be 0
        $shas = @(git -C $repo log --reverse --format='%H' storage/Alpha_SMB)
        $shas.Count | Should -Be 2
        $info = foreach ($sha in $shas) {
            [pscustomobject]@{
                Author  = (git -C $repo log -1 --format='%an' $sha)
                Version = (git -C $repo log -1 --format='%(trailers:key=Storage-Version,valueonly)' $sha | Where-Object { $_ }) -join ''
                User    = (git -C $repo log -1 --format='%(trailers:key=Storage-User,valueonly)' $sha | Where-Object { $_ }) -join ''
            }
        }
        $info[0].Author | Should -Be 'Спільна Особа'
        $info[0].Version | Should -Be '1'
        $info[0].User | Should -Be 'Робоча база'
        $info[1].Author | Should -Be 'Іван Петренко'
        $info[1].Version | Should -Be '2'
        $info[1].User | Should -Be 'Робоча база'
        # Контроль: платформа справді виконала реплей (UpdateCfg на кожну версію), а не тест пройшов повз неї.
        @(Get-KitFakePlatformCalls -Platform $t.Platform | Where-Object op -eq 'UpdateCfg').Count | Should -Be 2
    }
}
