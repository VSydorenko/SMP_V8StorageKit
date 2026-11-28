#Requires -Version 7
Describe 'Manifest.psm1 — схема v8storagekit.yaml' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/../lib/Manifest.psm1").Path -Force
        $script:Fixtures = (Resolve-Path "$PSScriptRoot/fixtures").Path

        # Усередині BeforeAll — інакше не доживе до фази run (див. StorageSync.Tests.ps1).
        function script:Write-Yaml {
            param([Parameter(Mandatory)][string]$Name, [Parameter(Mandatory)][string[]]$Lines)
            $p = Join-Path $TestDrive $Name
            Set-Content -LiteralPath $p -Value ($Lines -join "`n") -Encoding UTF8
            $p
        }
    }

    Context 'приклади' {
        It 'продуктовий: kind/label, три воркспейси, truth і типові значення' {
            $m = Read-KitManifest -Path (Join-Path $script:Fixtures 'manifest-product.yaml')
            $m.Kind | Should -Be 'product'
            $m.Label | Should -Be 'BankExchange'
            $m.MainBranch | Should -Be 'main'
            $m.Workspaces.Count | Should -Be 3

            $smb = $m.Workspaces[0].Sources | Where-Object Key -eq 'SMP_BankExchange_SMB'
            $smb.Truth | Should -Be 'storage'
            $smb.StoragePath | Should -Be 'R:\СховищаРозширень_1С\СМП_BankExchange_SMB'
            $smb.StorageUser | Should -Be 'gitbot'

            $base = $m.Workspaces[0].Sources | Where-Object Key -eq 'base'
            $base.Truth | Should -Be 'vendor'
            $base.DumpFrom | Should -Be 'devUNF'
            $base.StoragePath | Should -BeNullOrEmpty

            # user не вказано — типовий gitbot
            ($m.Workspaces[1].Sources | Where-Object Key -eq 'SMP_BankExchange_SMBru').StorageUser | Should -Be 'gitbot'
            ($m.Workspaces[2].Sources | Where-Object Key -eq 'external-processors').Truth | Should -Be 'git'
        }

        It 'клієнтський: base під сховищем, кириличний ключ, користувач сховища за іменем бази' {
            $m = Read-KitManifest -Path (Join-Path $script:Fixtures 'manifest-client.yaml')
            $m.Kind | Should -Be 'client'
            $m.Label | Should -Be 'Alpenpharma'
            $src = $m.Workspaces[0].Sources
            ($src | Where-Object Key -eq 'base').Truth | Should -Be 'storage'
            $src.Key | Should -Contain 'Адаптация'
            ($src | Where-Object Key -eq 'SMP_BankExchange_SMB').StorageUser | Should -Be 'Alpenpharma'
        }
    }

    Context 'відмови схеми — кожна називає місце і причину' {
        It 'невідомий truth' {
            $p = Write-Yaml 'bad-truth.yaml' @('version: 1', 'product: X', 'workspaces:', '  - path: A', '    sources:', '      a: { truth: mirror }')
            { Read-KitManifest -Path $p } | Should -Throw "*'mirror'*storage, dump, vendor, git*"
        }
        It 'truth: storage без storage.path' {
            $p = Write-Yaml 'no-storage-path.yaml' @('version: 1', 'product: X', 'workspaces:', '  - path: A', '    sources:', '      a: { truth: storage, storage: { user: u } }')
            { Read-KitManifest -Path $p } | Should -Throw "*'path'*"
        }
        It 'truth: storage без блоку storage:' {
            $p = Write-Yaml 'no-storage.yaml' @('version: 1', 'product: X', 'workspaces:', '  - path: A', '    sources:', '      a: { truth: storage }')
            { Read-KitManifest -Path $p } | Should -Throw '*storage:*'
        }
        It 'truth: storage зі storage: і dump: одночасно — суперечність' {
            $p = Write-Yaml 'storage-with-dump.yaml' @('version: 1', 'product: X', 'workspaces:', '  - path: A', '    sources:', "      a: { truth: storage, storage: { path: 'x' }, dump: { from: 'y' } }")
            { Read-KitManifest -Path $p } | Should -Throw '*storage*dump:*'
        }
        It 'truth: vendor без dump.from' {
            $p = Write-Yaml 'no-from.yaml' @('version: 1', 'product: X', 'workspaces:', '  - path: A', '    sources:', '      a: { truth: vendor }')
            { Read-KitManifest -Path $p } | Should -Throw '*dump:*from*'
        }
        It 'truth: vendor: dump.from порожній при наявному блоці dump: — зупинка' {
            $p = Write-Yaml 'empty-dump-from.yaml' @('version: 1', 'product: X', 'workspaces:', '  - path: A', '    sources:', "      a: { truth: vendor, dump: { from: '' } }")
            { Read-KitManifest -Path $p } | Should -Throw '*dump.from*порожній*'
        }
        It 'truth: dump зі storage: одночасно — суперечність' {
            $p = Write-Yaml 'dump-with-storage.yaml' @('version: 1', 'product: X', 'workspaces:', '  - path: A', '    sources:', "      a: { truth: dump, dump: { from: 'x' }, storage: { path: 'y' } }")
            { Read-KitManifest -Path $p } | Should -Throw '*dump*storage:*'
        }
        It 'truth: git зі storage: — суперечність' {
            $p = Write-Yaml 'git-with-storage.yaml' @('version: 1', 'product: X', 'workspaces:', '  - path: A', '    sources:', "      a: { truth: git, storage: { path: 'x' } }")
            { Read-KitManifest -Path $p } | Should -Throw '*git*storage*'
        }
        It 'truth: git з dump: — суперечність' {
            $p = Write-Yaml 'git-with-dump.yaml' @('version: 1', 'product: X', 'workspaces:', '  - path: A', '    sources:', "      a: { truth: git, dump: { from: 'x' } }")
            { Read-KitManifest -Path $p } | Should -Throw '*git*dump*'
        }
        It 'невідомий кореневий ключ' {
            $p = Write-Yaml 'unknown-root.yaml' @('version: 1', 'product: X', 'products: Y', 'workspaces:', '  - path: A', '    sources:', '      a: { truth: git }')
            $m = try { Read-KitManifest -Path $p } catch { $_.Exception.Message }
            $m | Should -BeLike "*невідомий ключ (ім'я не друкується)*version, product, client, mainBranch, workspaces*"
            $m | Should -Not -BeLike '*products*'
        }
        It 'невідомий ключ усередині джерела (структуру описує v8project.yaml, не маніфест)' {
            $p = Write-Yaml 'unknown-source-key.yaml' @('version: 1', 'product: X', 'workspaces:', '  - path: A', '    sources:', "      a: { truth: git, path: 'cfe/src' }")
            $m = try { Read-KitManifest -Path $p } catch { $_.Exception.Message }
            $m | Should -BeLike "*невідомий ключ (ім'я не друкується)*truth, storage, dump*"
            $m | Should -Not -BeLike "*'path'*"
        }
        It 'product і client разом — зупинка' {
            $p = Write-Yaml 'both.yaml' @('version: 1', 'product: X', 'client: Y', 'workspaces:', '  - path: A', '    sources:', '      a: { truth: git }')
            { Read-KitManifest -Path $p } | Should -Throw '*product*client*'
        }
        It 'ні product, ні client — зупинка' {
            $p = Write-Yaml 'neither.yaml' @('version: 1', 'workspaces:', '  - path: A', '    sources:', '      a: { truth: git }')
            { Read-KitManifest -Path $p } | Should -Throw '*product*client*'
        }
        It 'version: 2 — зупинка' {
            $p = Write-Yaml 'v2.yaml' @('version: 2', 'product: X', 'workspaces:', '  - path: A', '    sources:', '      a: { truth: git }')
            { Read-KitManifest -Path $p } | Should -Throw '*version: 2*'
        }
        It 'workspaces[].path із роздільником — зупинка (воркспейс лише безпосередньо в корені)' {
            $p = Write-Yaml 'nested-ws.yaml' @('version: 1', 'product: X', 'workspaces:', '  - path: a/b', '    sources:', '      a: { truth: git }')
            { Read-KitManifest -Path $p } | Should -Throw "*'a/b'*"
        }
        It 'той самий воркспейс двічі — зупинка' {
            $p = Write-Yaml 'dup-ws.yaml' @('version: 1', 'product: X', 'workspaces:', '  - path: A', '    sources:', '      a: { truth: git }', '  - path: A', '    sources:', '      b: { truth: git }')
            { Read-KitManifest -Path $p } | Should -Throw '*двічі*'
        }
    }

    Context 'enabled/reason і truth: derived (спека B1 §5.1.1, інваріант 2)' {
        BeforeAll {
            function script:Read-OneSource([string]$Name, [string]$Src) {
                $p = Write-Yaml $Name @('version: 1', 'product: X', 'workspaces:', '  - path: A', '    sources:', "      a: $Src")
                Read-KitManifest -Path $p
            }
        }
        It 'enabled: false з reason і truth: derived приймаються; enabled: true — як без поля' {
            $s = (Read-OneSource 'dis.yaml' "{ truth: storage, storage: { path: 'C:\st' }, enabled: false, reason: 'сховище закрите' }").Workspaces[0].Sources[0]
            $s.Enabled | Should -BeFalse
            $s.Reason | Should -BeExactly 'сховище закрите'
            $s.StoragePath | Should -Be 'C:\st'
            $on = (Read-OneSource 'on.yaml' '{ truth: git, enabled: true }').Workspaces[0].Sources[0]
            $on.Enabled | Should -BeTrue
            $on.Reason | Should -BeNullOrEmpty
            $d = (Read-OneSource 'derived.yaml' '{ truth: Derived }').Workspaces[0].Sources[0]
            $d.Truth | Should -BeExactly 'Derived'
            $d.Enabled | Should -BeTrue
        }
        It '<Tag>: відмова з тим самим текстом, що в Rust' -ForEach @(
            @{ Tag = 'reason без enabled'; Src = '{ truth: git, reason: x }'; Want = 'reason: буває лише разом з enabled: false.' }
            @{ Tag = 'reason при enabled: true'; Src = '{ truth: git, enabled: true, reason: x }'; Want = 'reason: буває лише разом з enabled: false.' }
            @{ Tag = 'enabled: false без reason'; Src = '{ truth: git, enabled: false }'; Want = 'enabled: false потребує непорожнього reason: — чому джерело вимкнене.' }
            @{ Tag = 'порожній reason'; Src = "{ truth: git, enabled: false, reason: '' }"; Want = 'enabled: false потребує непорожнього reason: — чому джерело вимкнене.' }
            @{ Tag = 'reason з пробілів'; Src = "{ truth: git, enabled: false, reason: '  ' }"; Want = 'enabled: false потребує непорожнього reason: — чому джерело вимкнене.' }
            @{ Tag = "enabled: 'false' (рядок)"; Src = "{ truth: git, enabled: 'false', reason: x }"; Want = 'enabled: має бути булевим значенням true або false без лапок (значення не друкується).' }
            @{ Tag = 'enabled: no'; Src = '{ truth: git, enabled: no, reason: x }'; Want = 'enabled: має бути булевим значенням true або false без лапок (значення не друкується).' }
            @{ Tag = 'enabled: 0'; Src = '{ truth: git, enabled: 0, reason: x }'; Want = 'enabled: має бути булевим значенням true або false без лапок (значення не друкується).' }
            @{ Tag = 'derived зі storage:'; Src = "{ truth: derived, storage: { path: 'C:\st' } }"; Want = 'truth: derived означає похідний набір без зовнішнього джерела: ні storage:, ні dump: тут не буває.' }
            @{ Tag = 'derived з dump:'; Src = '{ truth: derived, dump: { from: dev } }'; Want = 'truth: derived означає похідний набір без зовнішнього джерела: ні storage:, ні dump: тут не буває.' }
            @{ Tag = 'вимкнене storage без блоку storage: — ті самі правила truth'; Src = '{ truth: storage, enabled: false, reason: x }'; Want = 'truth: storage потребує блоку storage: { path: … }.' }
        ) {
            $m = try { Read-OneSource 'bad.yaml' $Src; 'не кинуло' } catch { $_.Exception.Message }
            $m | Should -BeLike "*воркспейс 'A', джерело 'a' — $Want"
        }
    }

    Context 'mainBranch' {
        It 'типово main; явний master приймається' {
            $p = Write-Yaml 'master.yaml' @('version: 1', 'product: X', 'mainBranch: master', 'workspaces:', '  - path: A', '    sources:', '      a: { truth: git }')
            (Read-KitManifest -Path $p).MainBranch | Should -Be 'master'
        }
        It 'mainBranch у просторі storage/ — зупинка' {
            $p = Write-Yaml 'bad-main.yaml' @('version: 1', 'product: X', 'mainBranch: storage/x', 'workspaces:', '  - path: A', '    sources:', '      a: { truth: git }')
            { Read-KitManifest -Path $p } | Should -Throw '*mainBranch*'
        }
    }

    Context 'kitVersion — поле прибрано' {
        It 'маніфест із kitVersion — зупинка з рецептом: версію тримає профіль процесу' {
            $p = Write-Yaml 'with-kitversion.yaml' @('version: 1', 'kitVersion: 1.0.1', 'product: Fake', 'workspaces:', '  - path: A', '    sources:', '      a: { truth: git }')
            { Read-KitManifest -Path $p } | Should -Throw '*kitVersion прибрано*kit.profile.json*v8storagekit.version*onboarding*'
        }
    }
}

Describe 'Manifest.psm1 — накладка v8storagekit.local.yaml' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/../lib/Manifest.psm1").Path -Force
        $script:Fixtures = (Resolve-Path "$PSScriptRoot/fixtures").Path
        function script:Write-Yaml {
            param([Parameter(Mandatory)][string]$Name, [Parameter(Mandatory)][string[]]$Lines)
            $p = Join-Path $TestDrive $Name
            Set-Content -LiteralPath $p -Value ($Lines -join "`n") -Encoding UTF8
            $p
        }
    }

    It 'читає приклад: дві дев-бази, перевизначення сховища, шаблон бази агента' {
        $o = Read-KitLocalOverlay -Path (Join-Path $script:Fixtures 'overlay-sample.yaml')
        $o.Infobases.Count | Should -Be 2
        $o.Infobases['devUNFru'].Connection | Should -Be 'Srvr=VSDEV;Ref=SMP_ruUNF_sydorenko;'
        $o.Infobases['devUNFru'].User | Should -Be 'Абдулов (директор)'
        $o.Storages['SMP_BankExchange_SMB'].Path | Should -Be 'D:\mirror\СМП_BankExchange_SMB'
        $o.Workspaces['SMP_BankExchange_SMB'].AgentBaseTemplate | Should -Be 'D:\dumps\UNF_demo.dt'
    }

    It 'storages.<ключ>: рядок — лише шлях; мапа — path/user/password; невідомий ключ мапи — зупинка' {
        $p = Write-Yaml 'storages-forms.yaml' @(
            'storages:'
            "  A: 'D:\mirror\A'"
            '  B:'
            "    path: 'D:\mirror\B'"
            "    user: 'Сидоренко'"
            "    password: 'secret'"
            '  C: { user: gitbot }')
        $o = Read-KitLocalOverlay -Path $p
        $o.Storages['A'].Path | Should -Be 'D:\mirror\A';  $o.Storages['A'].User | Should -BeNullOrEmpty
        $o.Storages['B'].Path | Should -Be 'D:\mirror\B';  $o.Storages['B'].User | Should -Be 'Сидоренко'; $o.Storages['B'].Password | Should -Be 'secret'
        $o.Storages['C'].Path | Should -BeNullOrEmpty;     $o.Storages['C'].User | Should -Be 'gitbot'
        $bad = Write-Yaml 'storages-bad.yaml' @('storages:', '  A: { path: x, pwd: y }')
        $m = try { Read-KitLocalOverlay -Path $bad } catch { $_.Exception.Message }
        $m | Should -BeLike "*невідомий ключ (ім'я не друкується)*path, user, password*"
        $m | Should -Not -BeLike '*pwd*'
    }

    It 'storages.<ключ>: порожня мапа {} — зупинка, а не тихий порожній запис' {
        $p = Write-Yaml 'storages-empty-map.yaml' @('storages:', '  A: {}')
        { Read-KitLocalOverlay -Path $p } | Should -Throw '*storages.A порожній*path, user або password*'
    }

    It 'storages.<ключ>: мапа з полем-лише-з-пробілів — трактується як «не задано», без зупинки (те саме правило, що storage.user в маніфесті, Read-KitManifest)' {
        # Не діра: whitespace-only значення для storage.user в маніфесті (Read-KitManifest,
        # рядок з `-not [string]::IsNullOrWhiteSpace(...)`) так само мовчки трактується як
        # "не задано", з fallback на типове значення. path/user/password тут — незалежні
        # опційні перекриття, а не обов'язкові поля мапи (обов'язковість мапи як такої вже
        # перевірена окремо — $v.Count -eq 0 вище), тож той самий запобіжник застосований
        # до кожного з трьох свідомо, а не як побічний ефект.
        $p = Write-Yaml 'storages-whitespace.yaml' @('storages:', "  A: { path: '   ' }")
        $o = Read-KitLocalOverlay -Path $p
        $o.Storages['A'].Path | Should -BeNullOrEmpty
    }

    It 'agentBase.template воркспейсу з пробілів чи порожній — помилка конфігу з ключем; не «шаблону немає»' {
        foreach ($val in @("' '", "''")) {
            $p = Write-Yaml 'tpl-blank.yaml' @('workspaces:', '  Beta_SMB:', '    agentBase:', "      template: $val")
            $m = try { Read-KitLocalOverlay -Path $p } catch { $_.Exception.Message }
            $m | Should -BeLike '*workspaces.Beta_SMB.agentBase.template порожній*'
            $m | Should -BeLike '*вкажіть правильний шлях до .dt; рішення прибрати шаблон — за людиною*'
            $m | Should -Not -BeLike '*приберіть ключ*'
        }
        # контроль, що може впасти: непорожній шаблон читається
        $ok = Write-Yaml 'tpl-ok.yaml' @('workspaces:', '  Beta_SMB:', '    agentBase:', "      template: 'D:\x.dt'")
        (Read-KitLocalOverlay -Path $ok).Workspaces['Beta_SMB'].AgentBaseTemplate | Should -Be 'D:\x.dt'
    }

    It 'порожня накладка — порожні таблиці, не помилка' {
        $p = Write-Yaml 'empty-overlay.yaml' @('# ще нічого')
        $o = Read-KitLocalOverlay -Path $p
        $o.Infobases.Count | Should -Be 0
        $o.Storages.Count | Should -Be 0
    }

    It 'невідомий кореневий ключ (наприклад, devInfobase зі старої конвенції) — зупинка' {
        $p = Write-Yaml 'old-overlay.yaml' @('devInfobase:', "  connection: 'File=x'")
        $m = try { Read-KitLocalOverlay -Path $p } catch { $_.Exception.Message }
        $m | Should -BeLike "*невідомий ключ (ім'я не друкується)*infobases, storages, workspaces*"
        $m | Should -Not -BeLike '*devInfobase*'
    }

    It 'дев-база без connection — зупинка' {
        $p = Write-Yaml 'no-conn.yaml' @('infobases:', '  dev:', "    user: 'u'")
        { Read-KitLocalOverlay -Path $p } | Should -Throw "*'connection'*"
    }

    It "Resolve-KitInfobase: знайдено — об’єкт; немає — зупинка з готовим блоком для вставки" {
        $o = Read-KitLocalOverlay -Path (Join-Path $script:Fixtures 'overlay-sample.yaml')
        (Resolve-KitInfobase -Overlay $o -Name 'devUNF').User | Should -Be 'Администратор'
        { Resolve-KitInfobase -Overlay $o -Name 'devBP' } | Should -Throw '*devBP*infobases:*connection:*'
        { Resolve-KitInfobase -Overlay $null -Name 'devBP' } | Should -Throw '*devBP*'
    }

    It 'Save-KitOverlayAgentBase створює накладку або дописує agentBase.template, не ламаючи інше' {
        $p = Join-Path $TestDrive 'save-overlay.yaml'
        Save-KitOverlayAgentBase -OverlayPath $p -WorkspacePath 'Alpha_SMB' -Template 'D:\dumps\demo.dt'
        (Read-KitLocalOverlay -Path $p).Workspaces['Alpha_SMB'].AgentBaseTemplate | Should -Be 'D:\dumps\demo.dt'

        Set-Content -LiteralPath $p -Encoding UTF8 -Value @('infobases:', '  dev:', "    connection: 'File=x'", 'workspaces:', '  Alpha_SMB:', '    agentBase:', "      template: 'old.dt'")
        Save-KitOverlayAgentBase -OverlayPath $p -WorkspacePath 'Alpha_SMB' -Template 'new.dt'
        $o = Read-KitLocalOverlay -Path $p
        $o.Workspaces['Alpha_SMB'].AgentBaseTemplate | Should -Be 'new.dt'
        $o.Infobases['dev'].Connection | Should -Be 'File=x'
    }
}
