#Requires -Version 7
# kit dump виконує kit.exe (ADR-0027 п. 3, #242): тести — чорна скринька через Invoke-KitCommand (stdout+stderr, код виходу,
# стан дерева, журнал фальшивої платформи). Об'єктів, що їх повертала Invoke-KitDump, більше немає: «Файлів: N» береться
# з виводу, виняток — з коду виходу й тексту зупинки.
Describe 'kit dump — прев''ю і штатні зупинки без платформи' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        function script:Invoke-Dump {
            param([string]$Repo, [string[]]$More = @())
            Invoke-KitCommand -Kit $script:Kit -Command 'dump' -Repo $Repo -More $More
        }
        $script:Overlay = "infobases:`n  dev:`n    connection: 'File=C:\bases\demo;'`n    user: 'Адмін'"
    }

    It 'прев''ю: база, ціль і попередження про 20–40 хвилин; нічого не змінено' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'preview') -OverlayText $script:Overlay -WithHooks
        $r = Invoke-Dump -Repo $repo
        $r.ExitCode | Should -Be 0
        $r.Output | Should -BeLike '*/F "C:\bases\demo"*Alpha_SMB/cf/src*'
        $r.Output | Should -BeLike '*-Apply*'
        (git -C $repo status --porcelain) | Should -BeNullOrEmpty
    }

    It 'дев-бази з dump.from немає в накладці — зупинка з готовим блоком infobases:, ціль не чіпалась' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'no-ib') -WithHooks
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cf/src/marker.txt') -Value 'є'
        $r = Invoke-Dump -Repo $repo -More @('-Apply')
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike "*dump: ERROR*'dev'*infobases:*connection:*"
        Join-Path $repo 'Alpha_SMB/cf/src/marker.txt' | Should -Exist
    }

    It 'Pwd у підключенні дев-бази — розбір падає до платформи: маркера немає, походження і рецепт є, ціль не чіпалась' {
        $overlay = "infobases:`n  dev:`n    connection: 'File=C:\bases\demo;Usr=u;Pwd=СЕКРЕТ-Ж7SECRETZ7'"
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'dev-pwd') -OverlayText $overlay -WithHooks
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cf/src/marker.txt') -Value 'є'
        $r = Invoke-Dump -Repo $repo -More @('-Apply')
        $r.ExitCode | Should -Be 1
        $r.Output | Should -Not -BeLike '*СЕКРЕТ-Ж7*'
        $r.Output | Should -Not -BeLike '*SECRETZ7*'
        $r.Output | Should -BeLike "*Дев-база 'dev' у *v8storagekit.local.yaml*"
        $r.Output | Should -BeLike '*пароль дев-бази kit не підтримує*'
        # план розбирається до будь-якого запуску платформи: «Джерело:» (друк першого кроку циклу) немає
        $r.Output | Should -Not -BeLike '*Джерело:*'
        Join-Path $repo 'Alpha_SMB/cf/src/marker.txt' | Should -Exist
    }

    It 'без джерел truth: dump/vendor — код 0 і пояснення' {
        $ws = [ordered]@{ 'epf' = @{ Sets = @(@{ Name = 'tools'; Type = 'EXTERNAL_DATA_PROCESSORS'; Path = 'src' }) } }
        $r = Invoke-Dump -Repo (New-KitFakeRepo -Root (Join-Path $TestDrive 'none') -Workspaces $ws -WithHooks)
        $r.ExitCode | Should -Be 0
        $r.Output | Should -BeLike '*dump*vendor*'
    }

    It '-Source на джерело з truth: storage — зупинка: дамп лише для dump/vendor' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'wrong-truth') -OverlayText $script:Overlay -WithHooks
        $r = Invoke-Dump -Repo $repo -More @('-Source', 'Alpha_SMB')
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*Alpha_SMB*storage*'
    }
}

Describe 'kit dump — фальшива платформа: -Apply без реального 1cv8.exe' {
    # Платформа — фальшивий процес (New-KitFakePlatform), не Mock: dump бере її з явного кореня -PlatformRoot,
    # відповідає вона за сценарієм (бази й файли вивантаження, збої), виклики — у журналі (Get-KitFakePlatformCalls).
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        function script:Invoke-DumpApply {
            param([string]$Repo, $Platform)
            Invoke-KitCommand -Kit $script:Kit -Command 'dump' -Repo $Repo -More @('-Apply', '-PlatformRoot', $Platform.PlatformRoot)
        }
        $script:Overlay = "infobases:`n  dev:`n    connection: 'File=C:\bases\demo;'`n    user: 'Адмін'"
    }

    It 'успіх із непорожньою текою — «Файлів: 1» рахує реально записані файли' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'mock-happy') -OverlayText $script:Overlay -WithHooks
        # Платформа навмисно пише РІВНО один файл: тека РІВНО з одним елементом — окремий випадок підрахунку
        # (в PowerShell Get-ChildItem віддавав скалярний FileInfo, а не масив).
        $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive 'mock-happy-platform') -Scenario @{
            infobases = @(@{ ib = 'C:\bases\demo'; files = @{ 'Configuration.xml' = 'x' } }) }
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform

        $r.ExitCode | Should -Be 0
        $r.Output | Should -BeLike '*Готово. Файлів: 1*'
        Join-Path $repo 'Alpha_SMB/cf/src/Configuration.xml' | Should -Exist
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 1
    }

    It 'успіх (код 0) з порожньою текою — «Файлів: 0» без винятку на підрахунку' {
        # Платформа нічого не пише в ціль: штатно повернула 0 файлів (наприклад, -Extension, якого фактично немає
        # в цій ІБ). Порожня тека — не помилка підрахунку, а чесне «Готово. Файлів: 0».
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'mock-empty') -OverlayText $script:Overlay -WithHooks
        $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive 'mock-empty-platform') -Scenario @{
            infobases = @(@{ ib = 'C:\bases\demo'; files = @{} }) }
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 0
        $r.Output | Should -BeLike '*Готово. Файлів: 0*'
    }

    It 'код платформи ≠ 0, «база зайнята» у виводі платформи — порада Assert-V8InfobaseNotBusy, не сирий вивід' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'mock-busy') -OverlayText $script:Overlay -WithHooks
        $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive 'mock-busy-platform') -Scenario @{
            failures = @(@{ op = 'DumpConfigToFiles'; exit = 1; out = 'вже відкрита Конфігуратором' }) }
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*dump: ERROR*зайнята*Конфігуратором*'
    }

    It 'джерело типу EXTENSION — Arguments платформи несуть -Extension з ключем джерела' {
        $manifest = @('version: 1', 'product: Fake', 'workspaces:', '  - path: Alpha_SMB', '    sources:',
            '      Alpha_SMB: { truth: vendor, dump: { from: dev } }') -join "`n"
        $ws = [ordered]@{ 'Alpha_SMB' = @{ Sets = @(@{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }) } }
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'mock-ext') -Workspaces $ws -ManifestText $manifest -OverlayText $script:Overlay -WithHooks
        $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive 'mock-ext-platform') -Scenario @{
            infobases = @(@{ ib = 'C:\bases\demo'; extension = 'Alpha_SMB'; files = @{} }) }

        $null = Invoke-DumpApply -Repo $repo -Platform $script:Platform

        $calls = @(Get-KitFakePlatformCalls -Platform $script:Platform)
        $calls.Count | Should -Be 1
        $calls[0].op | Should -Be 'DumpConfigToFiles'
        ($calls[0].argv -join ' ') | Should -Match '-Extension Alpha_SMB'
    }

    It 'платформи в явному корені немає — зупинка після стирання цілі (як у PowerShell-версії), код 1' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'mock-noplat') -OverlayText $script:Overlay -WithHooks
        $empty = Join-Path $TestDrive 'mock-noplat-root'
        New-Item -ItemType Directory -Path $empty -Force | Out-Null
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'dump' -Repo $repo -More @('-Apply', '-PlatformRoot', $empty)
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*dump: ERROR Платформу 1С гілки 8.3.27.x не знайдено. Очікувався *8.3.27.1644*1cv8.exe*'
    }
}

Describe 'kit dump — жива дев-база (лише читання, 20–40 хв)' -Tag Integration -Skip:($env:V8KIT_LIVE_DUMP -ne '1') {
    # Запускається лише з V8KIT_LIVE_DUMP=1: це дорого й потребує доступу до бази людини.
    # -Skip: на Describe, а НЕ Set-ItResult у BeforeAll: Set-ItResult легальний лише всередині It,
    # а в BeforeAll кидає "a 'break' or 'continue' statement ... escaped from your code" і, без
    # захисту Pester, тихо обірвав би ВЕСЬ прогін без результату (pester#2669).
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        $overlay = "infobases:`n  devUNF:`n    connection: 'Srvr=VSDEV;Ref=SMP_UNF_sydorenko;'`n    user: 'Администратор'"
        $manifest = @('version: 1', 'product: BankExchange', 'workspaces:', '  - path: Alpha_SMB', '    sources:',
            '      base: { truth: vendor, dump: { from: devUNF } }', "      Alpha_SMB: { truth: storage, storage: { path: '$TestDrive' } }") -join "`n"
        $script:Repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'live') -ManifestText $manifest -OverlayText $overlay -WithHooks -WithGitattributes -WithGitignore
    }
    It 'вивантажує конфігурацію в Alpha_SMB/cf/src; результат гітігнорований' {
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'dump' -Repo $script:Repo -More @('-Source', 'base', '-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        Join-Path $script:Repo 'Alpha_SMB/cf/src/Configuration.xml' | Should -Exist
        (git -C $script:Repo status --porcelain) | Should -BeNullOrEmpty
    }
}

Describe 'kit dump -Apply — зупинка на невидимій і незакоміченій роботі під набором' {
    # dump -Apply стирає теку набору цілком і копії незакоміченого не робить взагалі, тож зупинка
    # стоїть ДО видалення і до платформи: на невидимій для git status роботі й на будь-якому записі git status.
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        function script:Invoke-DumpApply {
            param([string]$Repo, $Platform)
            Invoke-KitCommand -Kit $script:Kit -Command 'dump' -Repo $Repo -More @('-Apply', '-PlatformRoot', $Platform.PlatformRoot)
        }
        $script:Overlay = "infobases:`n  dev:`n    connection: 'File=C:\bases\demo;'`n    user: 'Адмін'"
        function script:New-DumpInvRepo { param([string]$Name)
            # Ціль дампу — розширення Alpha_SMB (truth: dump): його дерево відстежується git і не ігнорується,
            # тож є що губити й видно, що саме зупиняє. Вендорська конфігурація (дерево ціле гітігнороване)
            # окремо — контроль нижче.
            $manifest = @('version: 1', 'product: Fake', 'workspaces:', '  - path: Alpha_SMB', '    sources:',
                '      Alpha_SMB: { truth: dump, dump: { from: dev } }') -join "`n"
            $ws = [ordered]@{ 'Alpha_SMB' = @{ Sets = @(@{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }) } }
            New-KitFakeRepo -Root (Join-Path $TestDrive $Name) -Workspaces $ws -ManifestText $manifest -OverlayText $script:Overlay -WithGitignore -WithHooks }
    }
    BeforeEach {
        $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive "platform-$([guid]::NewGuid().ToString('N'))") -Scenario @{ infobases = @(@{ ib = 'C:\bases\demo'; files = @{} }) }
    }
    It 'файл під .git/info/exclude — зупинка з переліком і рецептом, тека ціла, платформа не запускалась' {
        $repo = New-DumpInvRepo 'dinv-ignored'
        Add-Content -LiteralPath (Join-Path $repo '.git/info/exclude') -Value 'Alpha_SMB/cfe/src/mine.txt' -Encoding UTF8
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cfe/src/mine.txt') -Value 'робота' -Encoding UTF8
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*dump -Apply зупинено*невидима робота під набором*ignored*mine.txt*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
        Join-Path $repo 'Alpha_SMB/cfe/src/mine.txt' | Should -Exist
        Join-Path $repo 'Alpha_SMB/cfe/src/Configuration.xml' | Should -Exist
    }
    It '<Flag> на зміненому файлі — зупинка, тека ціла, платформа не запускалась' -ForEach @(
        @{ Flag = 'assume-unchanged' }
        @{ Flag = 'skip-worktree' }
    ) {
        $repo = New-DumpInvRepo "dinv-$Flag"
        $f = Join-Path $repo 'Alpha_SMB/cfe/src/Configuration.xml'
        Set-Content -LiteralPath $f -Value 'правка людини' -Encoding UTF8
        git -C $repo update-index "--$Flag" Alpha_SMB/cfe/src/Configuration.xml
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*невидима робота під набором*flagged*Configuration.xml*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
        (Get-Content -LiteralPath $f -Raw) | Should -BeLike '*правка людини*'
    }
    It 'gitlink під набором — зупинка, платформа не запускалась' {
        $repo = New-DumpInvRepo 'dinv-gitlink'
        $sha = (git -C $repo rev-parse HEAD).Trim()
        git -C $repo update-index --add --cacheinfo "160000,$sha,Alpha_SMB/cfe/src/sub"
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*невидима робота під набором*gitlink*sub*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
        Join-Path $repo 'Alpha_SMB/cfe/src/Configuration.xml' | Should -Exist
    }
    It 'вкладений git-репозиторій — зупинка (nested-repo), історія ціла, платформа не запускалась' {
        $repo = New-DumpInvRepo 'dinv-nested'
        $nest = Join-Path $repo 'Alpha_SMB/cfe/src/nest'
        New-Item -ItemType Directory -Path $nest -Force | Out-Null
        git -C $nest init -q
        Set-Content -LiteralPath (Join-Path $nest 'history.txt') -Value 'історія' -Encoding UTF8
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*невидима робота під набором*nested-repo*Alpha_SMB/cfe/src/nest*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
        Join-Path $nest '.git' | Should -Exist
        Join-Path $nest 'history.txt' | Should -Exist
    }
    It 'junction під набором — зупинка (link) з рецептом, ціль посилання ціла, платформа не запускалась' {
        $repo = New-DumpInvRepo 'dinv-junction'
        $target = Join-Path $TestDrive 'dinv-junction-target'
        New-Item -ItemType Directory -Path $target -Force | Out-Null
        Set-Content -LiteralPath (Join-Path $target 'keep.txt') -Value 'ціль' -Encoding UTF8
        New-Item -ItemType Junction -Path (Join-Path $repo 'Alpha_SMB/cfe/src/lnk') -Target $target | Out-Null
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*невидима робота під набором*link*Alpha_SMB/cfe/src/lnk*прибрати посилання з набору*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
        Join-Path $target 'keep.txt' | Should -Exist
    }
    It 'звичайна незакомічена зміна (невідстежуваний файл) — зупинка, тека ціла, платформа не запускалась' {
        $repo = New-DumpInvRepo 'dinv-dirty-untracked'
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cfe/src/Нова.xml') -Value 'нова форма' -Encoding UTF8
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*dump -Apply зупинено*незакомічен*Alpha_SMB/cfe/src/Нова.xml*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
        Join-Path $repo 'Alpha_SMB/cfe/src/Нова.xml' | Should -Exist
    }
    It 'три незакомічені файли в новій теці — стоп-перелік містить рівно три записи (лічильник записів git status, не один згорнутий)' {
        # git status -z -uall: без -uall нова тека давала б ОДИН запис «?? Тека/».
        $repo = New-DumpInvRepo 'dinv-dirty-three'
        $dir = Join-Path $repo 'Alpha_SMB/cfe/src/НоваТека'
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        1..3 | ForEach-Object { Set-Content -LiteralPath (Join-Path $dir "Ф$_.xml") -Value "файл $_" -Encoding UTF8 }
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*dump -Apply зупинено*'
        ([regex]::Matches($r.Output, '\(набір Alpha_SMB\)')).Count | Should -Be 3
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
    }
    It 'звичайна незакомічена зміна (змінений відстежуваний файл) — зупинка, правка на місці' {
        $repo = New-DumpInvRepo 'dinv-dirty-tracked'
        $f = Join-Path $repo 'Alpha_SMB/cfe/src/Configuration.xml'
        Set-Content -LiteralPath $f -Value 'правка' -Encoding UTF8
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*незакомічен*Configuration.xml*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
        (Get-Content -LiteralPath $f -Raw) | Should -BeLike '*правка*'
    }
    It 'контроль: чисте дерево з похідним (ConfigDumpInfo.xml, Ext/ParentConfigurations) — зупинки немає, платформа запущена' {
        $repo = New-DumpInvRepo 'dinv-derived'
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cfe/src/ConfigDumpInfo.xml') -Value '<x/>' -Encoding UTF8
        $d = Join-Path $repo 'Alpha_SMB/cfe/src/Ext/ParentConfigurations'
        New-Item -ItemType Directory -Path $d -Force | Out-Null
        Set-Content -LiteralPath (Join-Path $d 'Vendor.cf') -Value 'cf' -Encoding ascii
        git -C $repo check-ignore -q 'Alpha_SMB/cfe/src/ConfigDumpInfo.xml'; $LASTEXITCODE | Should -Be 0 -Because 'контроль має спиратись на справді ігнорований файл'
        (git -C $repo status --porcelain) | Should -BeNullOrEmpty
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 0 -Because $r.Output
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 1
    }
    It 'контроль: чисте дерево без похідного — зупинки немає, платформа запущена' {
        $repo = New-DumpInvRepo 'dinv-clean'
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 0 -Because $r.Output
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 1
    }
}

Describe 'kit dump -Apply — вендорське дерево (гітігноровано цілком за задумом) не зупиняє на «ignored»' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        function script:Invoke-DumpApply {
            param([string]$Repo, $Platform)
            Invoke-KitCommand -Kit $script:Kit -Command 'dump' -Repo $Repo -More @('-Apply', '-PlatformRoot', $Platform.PlatformRoot)
        }
        $script:Overlay = "infobases:`n  dev:`n    connection: 'File=C:\bases\demo;'`n    user: 'Адмін'"
    }
    BeforeEach {
        $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive "platform-$([guid]::NewGuid().ToString('N'))") -Scenario @{ infobases = @(@{ ib = 'C:\bases\demo'; files = @{} }) }
    }
    It 'truth: vendor, файли дампу в гітігнорованому дереві — зупинки немає, платформа запущена (інакше dump не пройшов би у штатному репозиторії)' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'dinv-vendor') -OverlayText $script:Overlay -WithGitignore -WithHooks
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cf/src/Configuration.xml') -Value 'кеш дампу' -Encoding UTF8
        git -C $repo check-ignore -q 'Alpha_SMB/cf/src/Configuration.xml'; $LASTEXITCODE | Should -Be 0 -Because 'контроль має спиратись на справді ігнорований файл'
        # Передумова: дерево справді має «ignored»-записи (інакше виняток vendor нічого б не доводив).
        @(git -C $repo ls-files -z --others --ignored --exclude-standard -- 'Alpha_SMB/cf/src') | Should -Not -HaveCount 0
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 0 -Because $r.Output
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 1
    }
    It 'truth: vendor, але всередині вкладений репозиторій — зупинка (виняток лише для «ignored»)' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'dinv-vendor-nested') -OverlayText $script:Overlay -WithGitignore -WithHooks
        $nest = Join-Path $repo 'Alpha_SMB/cf/src/nest'
        New-Item -ItemType Directory -Path $nest -Force | Out-Null
        git -C $nest init -q
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*невидима робота під набором*nested-repo*Alpha_SMB/cf/src/nest*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
    }
}

Describe 'kit dump -Apply — vendor: решта видів невидимої роботи зупиняє; перевірка всіх джерел іде до першого видалення' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        function script:Invoke-DumpApply {
            param([string]$Repo, $Platform)
            Invoke-KitCommand -Kit $script:Kit -Command 'dump' -Repo $Repo -More @('-Apply', '-PlatformRoot', $Platform.PlatformRoot)
        }
        $script:Overlay = "infobases:`n  dev:`n    connection: 'File=C:\bases\demo;'`n    user: 'Адмін'"
    }
    BeforeEach {
        $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive "platform-$([guid]::NewGuid().ToString('N'))") -Scenario @{ infobases = @(@{ ib = 'C:\bases\demo'; files = @{} }) }
    }
    It 'truth: vendor, гітігноровані файли дампу і junction у дереві — зупинка (link), ціль посилання ціла, платформа не запускалась' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'dinv-vendor-junction') -OverlayText $script:Overlay -WithGitignore -WithHooks
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cf/src/Configuration.xml') -Value 'кеш дампу' -Encoding UTF8
        $target = Join-Path $TestDrive 'dinv-vendor-junction-target'
        New-Item -ItemType Directory -Path $target -Force | Out-Null
        Set-Content -LiteralPath (Join-Path $target 'keep.txt') -Value 'ціль' -Encoding UTF8
        New-Item -ItemType Junction -Path (Join-Path $repo 'Alpha_SMB/cf/src/lnk') -Target $target | Out-Null
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*невидима робота під набором*link*Alpha_SMB/cf/src/lnk*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
        Join-Path $target 'keep.txt' | Should -Exist
        Join-Path $repo 'Alpha_SMB/cf/src/Configuration.xml' | Should -Exist
    }
    It 'truth: vendor, відстежуваний (add -f) файл з assume-unchanged у гітігнорованому дереві — зупинка (flagged)' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'dinv-vendor-flagged') -OverlayText $script:Overlay -WithGitignore -WithHooks
        $f = Join-Path $repo 'Alpha_SMB/cf/src/Configuration.xml'
        Set-Content -LiteralPath $f -Value 'кеш дампу' -Encoding UTF8
        git -C $repo add -f -- Alpha_SMB/cf/src/Configuration.xml 2>&1 | Out-Null
        git -C $repo commit -q -m 'відстежується' 2>&1 | Out-Null
        Set-Content -LiteralPath $f -Value 'правка людини' -Encoding UTF8
        git -C $repo update-index --assume-unchanged Alpha_SMB/cf/src/Configuration.xml
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*невидима робота під набором*flagged*Configuration.xml*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
        (Get-Content -LiteralPath $f -Raw) | Should -BeLike '*правка людини*'
    }
    It 'два джерела: друге брудне — перше лишається цілим (усі джерела перевіряються до першого видалення), платформа не запускалась' {
        $manifest = @('version: 1', 'product: Fake', 'workspaces:', '  - path: Alpha_SMB', '    sources:',
            '      Ext_One: { truth: dump, dump: { from: dev } }', '      Ext_Two: { truth: dump, dump: { from: dev } }') -join "`n"
        $ws = [ordered]@{ 'Alpha_SMB' = @{ Sets = @(
            @{ Name = 'Ext_One'; Type = 'EXTENSION'; Path = 'ext1/src' }
            @{ Name = 'Ext_Two'; Type = 'EXTENSION'; Path = 'ext2/src' }) } }
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'dinv-order') -Workspaces $ws -ManifestText $manifest -OverlayText $script:Overlay -WithGitignore -WithHooks
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/ext2/src/Нова.xml') -Value 'нова форма' -Encoding UTF8
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*незакомічен*Alpha_SMB/ext2/src/Нова.xml*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
        Join-Path $repo 'Alpha_SMB/ext1/src/Configuration.xml' | Should -Exist -Because 'перше джерело чисте, але зупинка має настати до будь-якого видалення'
        Join-Path $repo 'Alpha_SMB/ext2/src/Нова.xml' | Should -Exist
    }
    It 'два джерела: невидима робота лише в другому — перше цілеє, платформа не запускалась (перевірка невидимого — для всіх до видалення)' {
        $manifest = @('version: 1', 'product: Fake', 'workspaces:', '  - path: Alpha_SMB', '    sources:',
            '      Ext_One: { truth: dump, dump: { from: dev } }', '      Ext_Two: { truth: dump, dump: { from: dev } }') -join "`n"
        $ws = [ordered]@{ 'Alpha_SMB' = @{ Sets = @(
            @{ Name = 'Ext_One'; Type = 'EXTENSION'; Path = 'ext1/src' }
            @{ Name = 'Ext_Two'; Type = 'EXTENSION'; Path = 'ext2/src' }) } }
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'dinv-order-inv') -Workspaces $ws -ManifestText $manifest -OverlayText $script:Overlay -WithGitignore -WithHooks
        $nest = Join-Path $repo 'Alpha_SMB/ext2/src/nest'
        New-Item -ItemType Directory -Path $nest -Force | Out-Null
        git -C $nest init -q
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*невидима робота під набором*nested-repo*Alpha_SMB/ext2/src/nest*(набір Ext_Two)*'
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
        Join-Path $repo 'Alpha_SMB/ext1/src/Configuration.xml' | Should -Exist -Because 'перше джерело чисте, але зупинка має настати до будь-якого видалення'
    }
}

Describe 'kit dump -Apply — набір за junction: kit нічого не видаляє крізь посилання' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        function script:Invoke-DumpApply {
            param([string]$Repo, $Platform)
            Invoke-KitCommand -Kit $script:Kit -Command 'dump' -Repo $Repo -More @('-Apply', '-PlatformRoot', $Platform.PlatformRoot)
        }
        $script:Overlay = "infobases:`n  dev:`n    connection: 'File=C:\bases\demo;'`n    user: 'Адмін'"
        # Переносить частину дерева за межі репозиторію й ставить на її місце junction. Mode e2 — junction на
        # компоненті ВИЩЕ кореня набору (Alpha_SMB/<Parent>), e1 — сам корінь набору (Alpha_SMB/<Parent>/<Leaf>).
        # Повертає ціль (поза репо) з контрольним файлом keep.txt.
        function script:Set-SetBehindLink { param([string]$Repo, [string]$Mode, [string]$Parent, [string]$Leaf, [string]$Tag)
            $linkPath = if ($Mode -eq 'e2') { Join-Path $Repo "Alpha_SMB/$Parent" } else { Join-Path $Repo "Alpha_SMB/$Parent/$Leaf" }
            $target = Join-Path $TestDrive "outside-$Tag-$Mode"
            Move-Item -LiteralPath $linkPath -Destination $target
            Set-Content -LiteralPath (Join-Path $target 'keep.txt') -Value 'чужа ціль' -Encoding UTF8
            New-Item -ItemType Junction -Path $linkPath -Target $target | Out-Null
            $target }
        function script:Get-LinkTargetState { param([string]$Target)
            (Get-ChildItem -LiteralPath $Target -Recurse -File -Force | Sort-Object FullName | ForEach-Object { "$($_.FullName.Substring($Target.Length))=$((Get-Content -LiteralPath $_.FullName -Raw))" }) -join '|' }
    }
    BeforeEach {
        $script:Platform = New-KitFakePlatform -Root (Join-Path $TestDrive "platform-$([guid]::NewGuid().ToString('N'))") -Scenario @{ infobases = @(@{ ib = 'C:\bases\demo'; files = @{} }) }
    }
    It '<Mode>: junction назовні — зупинка (link), платформа не запускалась, вміст цілі цілий' -ForEach @(
        @{ Mode = 'e2' }
        @{ Mode = 'e1' }
    ) {
        $manifest = @('version: 1', 'product: Fake', 'workspaces:', '  - path: Alpha_SMB', '    sources:',
            '      Alpha_SMB: { truth: dump, dump: { from: dev } }') -join "`n"
        $ws = [ordered]@{ 'Alpha_SMB' = @{ Sets = @(@{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }) } }
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive "dp25-$Mode") -Workspaces $ws -ManifestText $manifest -OverlayText $script:Overlay -WithGitignore -WithHooks
        $target = Set-SetBehindLink -Repo $repo -Mode $Mode -Parent 'cfe' -Leaf 'src' -Tag 'dump'
        $before = Get-LinkTargetState $target
        $expected = if ($Mode -eq 'e2') { 'Alpha_SMB/cfe' } else { 'Alpha_SMB/cfe/src' }
        $r = Invoke-DumpApply -Repo $repo -Platform $script:Platform
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike "*невидима робота під набором*link*$expected*"
        @(Get-KitFakePlatformCalls -Platform $script:Platform).Count | Should -Be 0
        Get-LinkTargetState $target | Should -Be $before
        $before | Should -BeLike '*keep.txt=чужа ціль*'
    }
}
