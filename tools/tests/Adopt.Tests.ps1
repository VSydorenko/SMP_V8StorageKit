#Requires -Version 7
Describe 'kit adopt — прев''ю показує ціну заміни' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        function script:Invoke-Adopt {
            param([string]$Repo, [string[]]$More = @())
            $out = & pwsh -NoProfile -File $script:Kit adopt -RepoRoot $Repo @More 2>&1 | Out-String
            [pscustomobject]@{ ExitCode = $LASTEXITCODE; Output = $out }
        }
        # Репозиторій із дзеркалом: у гілці задачі є файл, якого немає у дзеркалі (робота, яку
        # людина у сховище не взяла), і файл, який у дзеркалі інший.
        function script:New-AdoptRepo {
            param([string]$Name)
            # -WithGitignore обов'язковий: adopt пише в <корінь>/build/adopt/<ключ>/mirror, і без
            # шаблонного .gitignore асерція «git status порожній» впаде на робочому смітті самої команди.
            $repo = New-KitFakeRepo -Root (Join-Path $TestDrive $Name) -WithHooks -WithGitignore -WithGitattributes
            $src  = Join-Path $repo 'Alpha_SMB/cfe/src'
            Set-Content -LiteralPath (Join-Path $src 'Shared.xml') -Value 'версія гілки' -Encoding UTF8
            Set-Content -LiteralPath (Join-Path $src 'OnlyInBranch.xml') -Value 'лише в гілці' -Encoding UTF8
            git -C $repo add -A 2>&1 | Out-Null
            git -C $repo commit -q -m 'робота агента' 2>&1 | Out-Null
            # Дзеркало: та сама тека, але Shared.xml інший і OnlyInBranch.xml відсутній.
            git -C $repo checkout -q -b 'storage/Alpha_SMB' 2>&1 | Out-Null
            Remove-Item -LiteralPath (Join-Path $src 'OnlyInBranch.xml') -Force
            Set-Content -LiteralPath (Join-Path $src 'Shared.xml') -Value 'версія сховища' -Encoding UTF8
            git -C $repo add -A 2>&1 | Out-Null
            $env:V8KIT_SYNC = '1'
            # Трейлер Storage-Version: обов'язковий — Get-KitStorageBranchLastVersion (яку -Apply
            # бере для тексту коміту "adopt: … (версія N)") читає його і зупиняється на вершині без
            # нього ("гілку писав не sync"). Два -m: git сам вставляє порожній рядок між ними, тож
            # другий абзац читається як трейлер (той самий формат, що складає New-KitStorageCommitMessage).
            git -C $repo commit -q -m 'sync: версія 7' -m 'Storage-Version: 7' 2>&1 | Out-Null
            Remove-Item Env:\V8KIT_SYNC
            git -C $repo checkout -q main 2>&1 | Out-Null
            if ($MirrorIsAncestor) {
                # Гілка без злиття: дзеркало вже предок HEAD («Already up to date»), а гілка задачі має роботу поверх.
                git -C $repo merge -q --ff-only 'storage/base' 2>&1 | Out-Null
                Set-Content -LiteralPath (Join-Path $repo 'Client_UNF/cf/src/OnlyInBranch.xml') -Value 'лише в гілці' -Encoding UTF8
                git -C $repo add -- 'Client_UNF/cf/src/OnlyInBranch.xml' 2>&1 | Out-Null
                git -C $repo commit -q -m 'робота агента' 2>&1 | Out-Null
            }
            # Після дзеркала: у дзеркалі поставки бути не може (sync її не пише).
            if ($TrackSupply) {
                git -C $repo add -f -- 'Client_UNF/cf/src/Ext/ParentConfigurations/Vendor.cf' 2>&1 | Out-Null
                git -C $repo commit -q -m 'поставка відстежується (помилково)' 2>&1 | Out-Null
            }
            $repo
        }
        # Зупинка мусить настати ДО першого руйнівного кроку (git reset / merge -s ours): злиття не
        # почато (немає MERGE_HEAD), HEAD не зрушив, код виходу ненульовий.
        function script:Assert-AdoptStopsEarly {
            param([string]$Repo, [string]$Pattern)
            # Застейджена зміна в наборі поряд із невидимою роботою: git reset (перший руйнівний крок) скинув би її з індексу,
            # тож незмінність git diff --cached доводить, що зупинка настала ДО нього.
            Set-Content -LiteralPath (Join-Path $Repo 'Alpha_SMB/cfe/src/OnlyInBranch.xml') -Value 'застейджена правка' -Encoding UTF8
            git -C $Repo add -- Alpha_SMB/cfe/src/OnlyInBranch.xml 2>&1 | Out-Null
            $cachedBefore = (git -C $Repo diff --cached | Out-String)
            $cachedBefore | Should -BeLike '*застейджена правка*' -Because 'без застейдженої правки перевірка індексу нічого б не доводила'
            $headBefore = (git -C $Repo rev-parse HEAD).Trim()
            $r = Invoke-Adopt -Repo $Repo -More @('-Source', 'Alpha_SMB', '-Apply')
            $r.ExitCode | Should -Not -Be 0 -Because $r.Output
            $r.Output   | Should -BeLike $Pattern
            (git -C $Repo rev-parse -q --verify MERGE_HEAD) | Should -BeNullOrEmpty
            (git -C $Repo rev-parse HEAD).Trim() | Should -Be $headBefore
            (git -C $Repo diff --cached | Out-String) | Should -Be $cachedBefore
            Join-Path $Repo 'Alpha_SMB/cfe/src/OnlyInBranch.xml' | Should -Exist
        }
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

    It 'без -Apply нічого не змінює й називає обидва боки' {
        $repo = New-AdoptRepo -Name 'adopt-preview'
        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB')
        $r.ExitCode | Should -Be 0
        $r.Output   | Should -BeLike '*Shared.xml*'
        $r.Output   | Should -BeLike '*OnlyInBranch.xml*'
        $r.Output   | Should -BeLike '*-Apply*'
        (Get-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cfe/src/Shared.xml') -Raw).Trim() | Should -Be 'версія гілки'
        Join-Path $repo 'Alpha_SMB/cfe/src/OnlyInBranch.xml' | Should -Exist
        (git -C $repo status --porcelain) | Should -BeNullOrEmpty
    }

    It 'дзеркала немає — зупинка з іменем гілки' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'adopt-no-mirror') -WithHooks -WithGitattributes
        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB')
        $r.ExitCode | Should -Not -Be 0
        $r.Output   | Should -BeLike '*storage/Alpha_SMB*'
    }

    It 'дзеркало лише на origin (#101) — зупинка з рецептом git branch --track, не «kit sync -Apply»; дерево не змінене' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'adopt-remote-only') -WithHooks -WithGitattributes
        $ctl = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB')
        $ctl.Output | Should -BeLike '*kit sync -Source Alpha_SMB -Apply*'
        git -C $repo update-ref refs/remotes/origin/storage/Alpha_SMB HEAD
        $head = git -C $repo rev-parse HEAD
        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')
        $r.ExitCode | Should -Not -Be 0
        $r.Output   | Should -BeLike '*git branch --track storage/Alpha_SMB origin/storage/Alpha_SMB*'
        $r.Output   | Should -Not -BeLike '*kit sync -Source*'
        (git -C $repo rev-parse HEAD) | Should -Be $head
        (git -C $repo status --porcelain) | Should -BeNullOrEmpty
    }

    It '-Apply замінює дерево вмістом дзеркала й прибирає зайве' {
        $repo = New-AdoptRepo -Name 'adopt-apply'
        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')
        $r.ExitCode | Should -Be 0
        (Get-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cfe/src/Shared.xml') -Raw).Trim() | Should -Be 'версія сховища'
        Join-Path $repo 'Alpha_SMB/cfe/src/OnlyInBranch.xml' | Should -Not -Exist
        (git -C $repo status --porcelain) | Should -BeNullOrEmpty
        (git -C $repo log -1 --format=%s) | Should -BeLike 'adopt: Alpha_SMB*'
    }

    It '-Apply складає незакомічене в резервну копію перед заміною' {
        $repo = New-AdoptRepo -Name 'adopt-backup'
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cfe/src/Draft.xml') -Value 'чернетка' -Encoding UTF8
        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')
        $r.Output | Should -BeLike '*adopt-backup*'
        $copies = @(Get-ChildItem -Path (Join-Path $repo 'Alpha_SMB/build/adopt-backup') -Recurse -Filter 'Draft.xml' -ErrorAction SilentlyContinue)
        $copies.Count | Should -BeGreaterThan 0
    }

    It 'дерево вже збігається з дзеркалом — коміту немає' {
        $repo = New-AdoptRepo -Name 'adopt-noop'
        Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply') | Out-Null
        $before = (git -C $repo rev-parse HEAD)
        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')
        $r.Output | Should -BeLike '*вже збігається*'
        (git -C $repo rev-parse HEAD) | Should -Be $before
    }

    It 'незакомічене дорівнює дзеркалу (#41) — лише ancestry: без резервної копії, файли не переписані; контроль — один файл інший' {
        $repo = New-AdoptRepo -Name 'adopt-equal-dirty'
        $src  = Join-Path $repo 'Alpha_SMB/cfe/src'
        Set-Content -LiteralPath (Join-Path $src 'Shared.xml') -Value 'версія сховища' -Encoding UTF8
        Remove-Item -LiteralPath (Join-Path $src 'OnlyInBranch.xml') -Force
        $stamp = [datetime]::new(2020, 1, 1, 0, 0, 0, [System.DateTimeKind]::Utc)
        (Get-Item -LiteralPath (Join-Path $src 'Shared.xml')).LastWriteTimeUtc = $stamp

        $preview = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB')
        $preview.Output | Should -BeLike '*дорівнює дзеркалу*'

        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        $r.Output | Should -Not -BeLike '*резервн*копія перед*'
        Join-Path $repo 'Alpha_SMB/build/adopt-backup' | Should -Not -Exist
        (Get-Item -LiteralPath (Join-Path $src 'Shared.xml')).LastWriteTimeUtc | Should -Be $stamp
        git -C $repo merge-base --is-ancestor 'storage/Alpha_SMB' HEAD
        $LASTEXITCODE | Should -Be 0
        (git -C $repo status --porcelain) | Should -BeNullOrEmpty
        # Піддерево джерела в коміті = дереву дзеркала (blob id).
        (git -C $repo rev-parse 'HEAD:Alpha_SMB/cfe/src').Trim() | Should -Be (git -C $repo rev-parse 'storage/Alpha_SMB:Alpha_SMB/cfe/src').Trim()

        # Контроль: один файл відрізняється — звичайний шлях із резервною копією.
        $repo2 = New-AdoptRepo -Name 'adopt-equal-dirty-ctl'
        $src2  = Join-Path $repo2 'Alpha_SMB/cfe/src'
        Set-Content -LiteralPath (Join-Path $src2 'Shared.xml') -Value 'версія сховища' -Encoding UTF8
        Remove-Item -LiteralPath (Join-Path $src2 'OnlyInBranch.xml') -Force
        Set-Content -LiteralPath (Join-Path $src2 'Shared.xml') -Value 'інша правка' -Encoding UTF8
        $c = Invoke-Adopt -Repo $repo2 -More @('-Source', 'Alpha_SMB', '-Apply')
        $c.ExitCode | Should -Be 0 -Because $c.Output
        Join-Path $repo2 'Alpha_SMB/build/adopt-backup' | Should -Exist
        (Get-Content -LiteralPath (Join-Path $src2 'Shared.xml') -Raw).Trim() | Should -Be 'версія сховища'
    }

    It 'файл різниться лише CR — прев''ю називає окремо, -Apply замінює і не каже «вже збігається»' {
        # Регресія: CrOnly ігнорувався і в перевірці no-op, і в прев'ю —
        # дерево, що різниться з дзеркалом лише кінцями рядків, виглядало як «вже збігається»,
        # хоча CRLF/LF-розбіжність — підпис зламаної політики тексту (docs/text-policy.md), а
        # не шум, і verify.psm1 на тому самому дереві доповів би протилежне.
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'adopt-cronly') -WithHooks -WithGitignore -WithGitattributes
        $src  = Join-Path $repo 'Alpha_SMB/cfe/src'
        Set-Content -LiteralPath (Join-Path $src 'CrOnly.xml') -Value "рядок`r`n" -Encoding UTF8 -NoNewline
        git -C $repo add -A 2>&1 | Out-Null
        git -C $repo commit -q -m 'робота агента' 2>&1 | Out-Null
        # Дзеркало: той самий текст, але без CR (LF-only) — саме та різниця, яку Compare-KitTrees
        # класифікує як CrOnly (побайтово різні, однакові після вилучення \r).
        git -C $repo checkout -q -b 'storage/Alpha_SMB' 2>&1 | Out-Null
        Set-Content -LiteralPath (Join-Path $src 'CrOnly.xml') -Value "рядок`n" -Encoding UTF8 -NoNewline
        git -C $repo add -A 2>&1 | Out-Null
        $env:V8KIT_SYNC = '1'
        git -C $repo commit -q -m 'sync: версія 7' -m 'Storage-Version: 7' 2>&1 | Out-Null
        Remove-Item Env:\V8KIT_SYNC
        git -C $repo checkout -q main 2>&1 | Out-Null

        $preview = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB')
        $preview.Output | Should -BeLike '*лише CR*'
        $preview.Output | Should -BeLike '*CrOnly.xml*'

        $apply = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')
        $apply.ExitCode | Should -Be 0
        $apply.Output   | Should -Not -BeLike '*вже збігається*'
        (Get-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cfe/src/CrOnly.xml') -Raw) | Should -Be "рядок`n"
    }

    It '-Apply рухає ancestry: дзеркало стає предком гілки задачі через один злиттєвий коміт' {
        # verify визначає версію сховища через git merge-base
        # (Get-KitVerifyVersion, StorageBranch.psm1:556), а заміна піддерева сама по собі
        # merge-base не рухає. Властивість, на якій тримається verify, — рівно ці дві: дзеркало
        # мусить стати ПРЕДКОМ гілки задачі, і коміт заміни мусить бути ЗЛИТТЄВИМ (двобатьківським).
        $repo = New-AdoptRepo -Name 'adopt-ancestry'
        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')
        $r.ExitCode | Should -Be 0

        git -C $repo merge-base --is-ancestor 'storage/Alpha_SMB' HEAD
        $LASTEXITCODE | Should -Be 0

        (git -C $repo rev-list --count --merges 'HEAD~1..HEAD' | Out-String).Trim() | Should -Be '1'
    }

    It 'guard спрацьовує ДО Remove-Item: чужа незакомічена зміна поза шляхом джерела зупиняє -Apply' {
        # Коміт заміни йде через git merge, а
        # партійний коміт (--only) git під час злиття забороняє — тож коміт після merge
        # неминуче йде БЕЗ pathspec і фіксує ВЕСЬ індекс. Без guard'а чужа незакомічена робота
        # поза шляхом джерела поїхала б у цей коміт непомітно. Доказ, що зупинка стається ДО
        # знищення, а не після, — OnlyInBranch.xml (усередині шляху джерела) досі на місці.
        $repo = New-AdoptRepo -Name 'adopt-guard-outside'
        $strayPath = Join-Path $repo 'stray-outside.txt'
        Set-Content -LiteralPath $strayPath -Value 'чужа незакомічена робота поза шляхом джерела' -Encoding UTF8

        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')

        $r.ExitCode | Should -Not -Be 0
        $r.Output   | Should -BeLike '*stray-outside.txt*'
        Join-Path $repo 'Alpha_SMB/cfe/src/OnlyInBranch.xml' | Should -Exist
        (Get-Content -LiteralPath $strayPath -Raw) | Should -BeLike '*чужа незакомічена робота*'
    }

    It 'кириличне перейменування регістром, шлях зі злиттям — у коміті adopt лише новий регістр' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'adopt-case-merge') -WithHooks -WithGitignore -WithGitattributes
        $src = Join-Path $repo 'Alpha_SMB/cfe/src'
        New-Item -ItemType Directory -Path (Join-Path $src 'T/Образецанализ/Ext') -Force | Out-Null
        Set-Content -LiteralPath (Join-Path $src 'T/Образецанализ.xml') -Value 'xml' -NoNewline
        Set-Content -LiteralPath (Join-Path $src 'T/Образецанализ/Ext/T.bin') -Value 'bin' -NoNewline
        git -C $repo add -A 2>&1 | Out-Null; git -C $repo commit -q -m 'робота зі старим регістром' 2>&1 | Out-Null
        $conf = [System.IO.File]::ReadAllText((Join-Path $src 'Configuration.xml'))
        Set-KitFakeBranchTree -Repo $repo -Branch 'storage/Alpha_SMB' -Message "sync: версія 7`n`nStorage-Source: Alpha_SMB`nStorage-Version: 7" -Files ([ordered]@{
            'Alpha_SMB/cfe/src/Configuration.xml' = $conf
            'Alpha_SMB/cfe/src/T/ОбразецАнализ.xml' = 'xml'; 'Alpha_SMB/cfe/src/T/ОбразецАнализ/Ext/T.bin' = 'bin'
        }) | Out-Null
        $r = Invoke-Adopt -Repo $repo -More @('-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        $tree = @(git -c core.quotepath=false -C $repo ls-tree -r --name-only HEAD -- 'Alpha_SMB/cfe/src/T')
        # -BeExactly: Should -Be порівнює рядки нечутливо до регістру й пройшов би і зі старим.
        $tree | Should -BeExactly @('Alpha_SMB/cfe/src/T/ОбразецАнализ.xml', 'Alpha_SMB/cfe/src/T/ОбразецАнализ/Ext/T.bin')
        @(git -C $repo log -1 --format=%P HEAD) -split ' ' | Should -HaveCount 2
    }

    It 'кириличне перейменування регістром, дзеркало вже предок (коміт без злиття) — без фантома' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'adopt-case-plain') -WithHooks -WithGitignore -WithGitattributes
        $mirror = Set-KitFakeBranchTree -Repo $repo -Branch 'storage/Alpha_SMB' -Message "sync: версія 7`n`nStorage-Source: Alpha_SMB`nStorage-Version: 7" -Files ([ordered]@{
            'Alpha_SMB/cfe/src/T/ОбразецАнализ.xml' = 'xml'; 'Alpha_SMB/cfe/src/T/ОбразецАнализ/Ext/T.bin' = 'bin'
        })
        # Гілка задачі — нащадок дзеркала, але зі старим регістром (дзеркало вже предок → adopt комітить без merge).
        Set-KitFakeBranchTree -Repo $repo -Branch 'task' -Parent $mirror -Message 'локально старий регістр' -Files ([ordered]@{
            'Alpha_SMB/cfe/src/T/Образецанализ.xml' = 'xml'; 'Alpha_SMB/cfe/src/T/Образецанализ/Ext/T.bin' = 'bin'
            'v8storagekit.yaml' = (Get-Content -LiteralPath (Join-Path $repo 'v8storagekit.yaml') -Raw)
            'Alpha_SMB/v8project.yaml' = (Get-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/v8project.yaml') -Raw)
            '.gitattributes' = (Get-Content -LiteralPath (Join-Path $repo '.gitattributes') -Raw)
            '.gitignore' = (Get-Content -LiteralPath (Join-Path $repo '.gitignore') -Raw)
            'AUTHORS' = (Get-Content -LiteralPath (Join-Path $repo 'AUTHORS') -Raw)
        }) | Out-Null
        git -C $repo checkout -q -f task 2>&1 | Out-Null
        $r = Invoke-Adopt -Repo $repo -More @('-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        $tree = @(git -c core.quotepath=false -C $repo ls-tree -r --name-only HEAD -- 'Alpha_SMB/cfe/src/T')
        $tree | Should -BeExactly @('Alpha_SMB/cfe/src/T/ОбразецАнализ.xml', 'Alpha_SMB/cfe/src/T/ОбразецАнализ/Ext/T.bin')
        @(git -C $repo log -1 --format=%P HEAD) -split ' ' | Should -HaveCount 1
    }

    It 'шлях джерела без -text — зупинка до стирання дерева, дерево ціле, коміту немає' {
        $repo = New-AdoptRepo 'adopt-no-text'
        # Перекрити -text з шаблону для цього шляху: остання відповідна лінія перемагає.
        Add-Content -LiteralPath (Join-Path $repo '.gitattributes') -Value 'Alpha_SMB/cfe/src/** text' -Encoding UTF8
        git -C $repo add .gitattributes 2>&1 | Out-Null; git -C $repo commit -q -m 'зламана політика' 2>&1 | Out-Null
        $head = git -C $repo rev-parse HEAD
        $r = Invoke-Adopt -Repo $repo -More @('-Apply')
        $r.ExitCode | Should -Not -Be 0
        $r.Output | Should -BeLike '*не виведено з-під конверсії кінців рядків*'
        Join-Path $repo 'Alpha_SMB/cfe/src/OnlyInBranch.xml' | Should -Exist
        (git -C $repo rev-parse HEAD) | Should -Be $head
    }

    It 'дзеркало несе файл, який споживач ігнорує, — він потрапляє в гілку (add -f; гілка ≡ дзеркало)' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'adopt-ignored-file') -WithHooks -WithGitignore -WithGitattributes
        Add-Content -LiteralPath (Join-Path $repo '.gitignore') -Value '*.bak' -Encoding UTF8
        git -C $repo add .gitignore 2>&1 | Out-Null; git -C $repo commit -q -m 'ігнор *.bak' 2>&1 | Out-Null
        $conf = [System.IO.File]::ReadAllText((Join-Path $repo 'Alpha_SMB/cfe/src/Configuration.xml'))
        Set-KitFakeBranchTree -Repo $repo -Branch 'storage/Alpha_SMB' -Message "sync: версія 7`n`nStorage-Source: Alpha_SMB`nStorage-Version: 7" -Files ([ordered]@{
            'Alpha_SMB/cfe/src/Configuration.xml' = $conf; 'Alpha_SMB/cfe/src/New.xml' = 'n'; 'Alpha_SMB/cfe/src/local.bak' = 'b'
        }) | Out-Null
        $r = Invoke-Adopt -Repo $repo -More @('-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        $tree = @(git -c core.quotepath=false -C $repo ls-tree -r --name-only HEAD -- 'Alpha_SMB/cfe/src')
        ($tree -ccontains 'Alpha_SMB/cfe/src/local.bak') | Should -BeTrue -Because "у переліку: $($tree -join ', ')"
        ($tree -ccontains 'Alpha_SMB/cfe/src/New.xml') | Should -BeTrue -Because "у переліку: $($tree -join ', ')"
    }

    It 'exclude машини (.git/info/exclude: *.bin) не знімає відстежуваний .bin, який дзеркало несе — файл у HEAD' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'adopt-machine-exclude') -WithHooks -WithGitignore -WithGitattributes
        $bin = 'Alpha_SMB/cfe/src/Ext/Template.bin'
        New-Item -ItemType Directory -Path (Join-Path $repo 'Alpha_SMB/cfe/src/Ext') -Force | Out-Null
        [System.IO.File]::WriteAllText((Join-Path $repo $bin), 'old')
        git -C $repo add -- $bin 2>&1 | Out-Null; git -C $repo commit -q -m 'відстежуваний .bin' 2>&1 | Out-Null
        Add-Content -LiteralPath (Join-Path $repo '.git/info/exclude') -Value '*.bin' -Encoding ascii
        $conf = [System.IO.File]::ReadAllText((Join-Path $repo 'Alpha_SMB/cfe/src/Configuration.xml'))
        Set-KitFakeBranchTree -Repo $repo -Branch 'storage/Alpha_SMB' -Message "sync: версія 7`n`nStorage-Source: Alpha_SMB`nStorage-Version: 7" -Files ([ordered]@{
            'Alpha_SMB/cfe/src/Configuration.xml' = $conf; $bin = 'new'
        }) | Out-Null
        $r = Invoke-Adopt -Repo $repo -More @('-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        $tree = @(git -c core.quotepath=false -C $repo ls-tree -r --name-only HEAD -- 'Alpha_SMB/cfe/src')
        ($tree -ccontains $bin) | Should -BeTrue -Because "у переліку: $($tree -join ', ')"
        (git -C $repo show "HEAD:$bin").Trim() | Should -BeExactly 'new'
    }

    It 'глобальний конфіг ГітКонвертера (autocrlf=true, safecrlf=true): змішаний файл із дзеркала — blob побайтово' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'adopt-gitconverter') -WithHooks -WithGitignore -WithGitattributes
        # Фікстура ставить ЛОКАЛЬНИЙ core.autocrlf=false, який перекриває глобальний конфіг.
        git -C $repo config --unset core.autocrlf 2>&1 | Out-Null
        $conf = [System.IO.File]::ReadAllText((Join-Path $repo 'Alpha_SMB/cfe/src/Configuration.xml'))
        $mixed = "<a>`r`nt`nt</a>"
        Set-KitFakeBranchTree -Repo $repo -Branch 'storage/Alpha_SMB' -Message "sync: версія 7`n`nStorage-Source: Alpha_SMB`nStorage-Version: 7" -Files ([ordered]@{
            'Alpha_SMB/cfe/src/Configuration.xml' = $conf; 'Alpha_SMB/cfe/src/Form.xml' = $mixed
        }) | Out-Null
        $mirrorBlob = (git -C $repo rev-parse 'storage/Alpha_SMB:Alpha_SMB/cfe/src/Form.xml').Trim()
        $cfg = Join-Path $TestDrive 'adopt-gitconverter.gitconfig'
        Set-Content -LiteralPath $cfg -Value "[core]`n`tautocrlf = true`n`tsafecrlf = true" -Encoding ascii
        $env:GIT_CONFIG_GLOBAL = $cfg
        try { $r = Invoke-Adopt -Repo $repo -More @('-Apply') } finally { Remove-Item Env:GIT_CONFIG_GLOBAL -ErrorAction SilentlyContinue }
        $r.ExitCode | Should -Be 0 -Because $r.Output
        (git -C $repo rev-parse 'HEAD:Alpha_SMB/cfe/src/Form.xml').Trim() | Should -Be $mirrorBlob
    }

    It 'Файл під .git/info/exclude — зупинка до злиття, MERGE_HEAD немає, HEAD на місці, тека ціла' {
        $repo = New-AdoptRepo -Name 'adopt-inv-ignored'
        Add-Content -LiteralPath (Join-Path $repo '.git/info/exclude') -Value 'Alpha_SMB/cfe/src/mine.txt' -Encoding UTF8
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cfe/src/mine.txt') -Value 'робота' -Encoding UTF8
        Assert-AdoptStopsEarly -Repo $repo -Pattern '*adopt -Apply зупинено*невидима робота під набором*ignored*mine.txt*'
        Join-Path $repo 'Alpha_SMB/cfe/src/mine.txt' | Should -Exist
    }
    It '<Flag> на зміненому файлі — зупинка до злиття' -ForEach @(
        @{ Flag = 'assume-unchanged' }
        @{ Flag = 'skip-worktree' }
    ) {
        $repo = New-AdoptRepo -Name "adopt-inv-$Flag"
        $f = Join-Path $repo 'Alpha_SMB/cfe/src/Shared.xml'
        Set-Content -LiteralPath $f -Value 'правка агента' -Encoding UTF8
        git -C $repo update-index "--$Flag" Alpha_SMB/cfe/src/Shared.xml
        Assert-AdoptStopsEarly -Repo $repo -Pattern '*невидима робота під набором*flagged*Shared.xml*'
        (Get-Content -LiteralPath $f -Raw) | Should -BeLike '*правка агента*'
    }
    It 'Gitlink під набором — зупинка до злиття' {
        $repo = New-AdoptRepo -Name 'adopt-inv-gitlink'
        $sha = (git -C $repo rev-parse HEAD).Trim()
        git -C $repo update-index --add --cacheinfo "160000,$sha,Alpha_SMB/cfe/src/sub"
        Assert-AdoptStopsEarly -Repo $repo -Pattern '*невидима робота під набором*gitlink*sub*'
    }
    It 'Вкладений git-репозиторій — зупинка до злиття, історія ціла' {
        $repo = New-AdoptRepo -Name 'adopt-inv-nested'
        $nest = Join-Path $repo 'Alpha_SMB/cfe/src/nest'
        New-Item -ItemType Directory -Path $nest -Force | Out-Null
        git -C $nest init -q
        Set-Content -LiteralPath (Join-Path $nest 'history.txt') -Value 'історія' -Encoding UTF8
        Assert-AdoptStopsEarly -Repo $repo -Pattern '*невидима робота під набором*nested-repo*Alpha_SMB/cfe/src/nest*'
        Join-Path $nest 'history.txt' | Should -Exist
    }
    It 'Junction під набором — зупинка до злиття, ціль посилання ціла' {
        $repo = New-AdoptRepo -Name 'adopt-inv-junction'
        $target = Join-Path $TestDrive 'adopt-inv-junction-target'
        New-Item -ItemType Directory -Path $target -Force | Out-Null
        Set-Content -LiteralPath (Join-Path $target 'keep.txt') -Value 'ціль' -Encoding UTF8
        New-Item -ItemType Junction -Path (Join-Path $repo 'Alpha_SMB/cfe/src/lnk') -Target $target | Out-Null
        Assert-AdoptStopsEarly -Repo $repo -Pattern '*невидима робота під набором*link*Alpha_SMB/cfe/src/lnk*прибрати посилання з набору*'
        Join-Path $target 'keep.txt' | Should -Exist
    }
    It '<Mode>: набір за junction назовні — зупинка (link) до злиття, MERGE_HEAD немає, HEAD на місці, вміст цілі цілий' -ForEach @(
        @{ Mode = 'e2' }
        @{ Mode = 'e1' }
    ) {
        $repo = New-AdoptRepo -Name "adopt-p25-$Mode"
        $target = Set-SetBehindLink -Repo $repo -Mode $Mode -Parent 'cfe' -Leaf 'src' -Tag 'adopt'
        $before = Get-LinkTargetState $target
        $head = (git -C $repo rev-parse HEAD).Trim()
        $expected = if ($Mode -eq 'e2') { 'Alpha_SMB/cfe' } else { 'Alpha_SMB/cfe/src' }
        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')
        $r.ExitCode | Should -Not -Be 0 -Because $r.Output
        $r.Output   | Should -BeLike "*невидима робота під набором*link*$expected*"
        (git -C $repo rev-parse -q --verify MERGE_HEAD) | Should -BeNullOrEmpty
        (git -C $repo rev-parse HEAD).Trim() | Should -Be $head
        Get-LinkTargetState $target | Should -Be $before
        $before | Should -BeLike '*keep.txt=чужа ціль*'
    }
    It 'Junction у робочій теці build/adopt — виняток guard Assert-SafeWorkPath, ціль не стерта' {
        $repo = New-AdoptRepo -Name 'adopt-p25-build'
        $target = Join-Path $TestDrive 'adopt-p25-build-target'
        New-Item -ItemType Directory -Path $target -Force | Out-Null
        Set-Content -LiteralPath (Join-Path $target 'keep.txt') -Value 'чужа ціль' -Encoding UTF8
        New-Item -ItemType Directory -Path (Join-Path $repo 'build/adopt') -Force | Out-Null
        New-Item -ItemType Junction -Path (Join-Path $repo 'build/adopt/Alpha_SMB') -Target $target | Out-Null
        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')
        $r.ExitCode | Should -Not -Be 0 -Because $r.Output
        $r.Output   | Should -BeLike '*є посиланням*kit нічого не видаляє крізь посилання*'
        (Get-Content -LiteralPath (Join-Path $target 'keep.txt') -Raw).Trim() | Should -Be 'чужа ціль'
    }
    It 'Контроль: repo\build — junction назовні (корінь власності) → adopt -Apply проходить, чужі файли в цілі цілі' {
        $repo = New-AdoptRepo -Name 'adopt-p25-buildlink'
        $target = Join-Path $TestDrive 'adopt-p25-buildlink-target'
        New-Item -ItemType Directory -Path $target -Force | Out-Null
        Set-Content -LiteralPath (Join-Path $target 'other.txt') -Value 'чужий файл' -Encoding UTF8
        New-Item -ItemType Junction -Path (Join-Path $repo 'build') -Target $target | Out-Null
        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        (git -C $repo log -1 --format=%s) | Should -BeLike 'adopt: Alpha_SMB*'
        (Get-Content -LiteralPath (Join-Path $target 'other.txt') -Raw).Trim() | Should -Be 'чужий файл'
        Join-Path $target 'adopt' | Should -Exist -Because 'робоча тека kit лежить у цілі кореня власності'
    }
    It 'repo\build\adopt — junction (build справжній) → adopt зупиняється до злиття, ціль ціла' {
        $repo = New-AdoptRepo -Name 'adopt-p25-adoptlink'
        $target = Join-Path $TestDrive 'adopt-p25-adoptlink-target'
        New-Item -ItemType Directory -Path (Join-Path $target 'Alpha_SMB') -Force | Out-Null
        Set-Content -LiteralPath (Join-Path $target 'Alpha_SMB/keep.txt') -Value 'чужа ціль' -Encoding UTF8
        New-Item -ItemType Directory -Path (Join-Path $repo 'build') -Force | Out-Null
        New-Item -ItemType Junction -Path (Join-Path $repo 'build/adopt') -Target $target | Out-Null
        $head = (git -C $repo rev-parse HEAD).Trim()
        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')
        $r.ExitCode | Should -Not -Be 0 -Because $r.Output
        $r.Output   | Should -BeLike '*є посиланням*'
        (git -C $repo rev-parse -q --verify MERGE_HEAD) | Should -BeNullOrEmpty
        (git -C $repo rev-parse HEAD).Trim() | Should -Be $head
        (Get-Content -LiteralPath (Join-Path $target 'Alpha_SMB/keep.txt') -Raw).Trim() | Should -Be 'чужа ціль'
    }
    It 'Контроль: похідне (ConfigDumpInfo.xml) під набором — зупинки немає, заміна проходить' {
        $repo = New-AdoptRepo -Name 'adopt-inv-derived'
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cfe/src/ConfigDumpInfo.xml') -Value '<x/>' -Encoding UTF8
        git -C $repo check-ignore -q 'Alpha_SMB/cfe/src/ConfigDumpInfo.xml'; $LASTEXITCODE | Should -Be 0 -Because 'контроль має спиратись на справді ігнорований файл'
        $r = Invoke-Adopt -Repo $repo -More @('-Source', 'Alpha_SMB', '-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        (git -C $repo log -1 --format=%s) | Should -BeLike 'adopt: Alpha_SMB*'
    }
}

Describe 'kit adopt — основна конфігурація з поставкою вендора' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        function script:New-SupplyAdoptRepo {
            param([string]$Name, [switch]$NoSupplyIgnoreLine, [switch]$NegatedIgnore, [switch]$TrackSupply, [switch]$CrlfIgnore, [switch]$MirrorIsAncestor, [switch]$OldMirrorWithCf)
            $repo = New-KitFakeRepo -Root (Join-Path $TestDrive $Name) -Workspaces (New-KitClientWorkspaces) -WithHooks -WithGitignore -WithSupply -WithGitattributes
            if ($NoSupplyIgnoreLine) {
                # Репозиторій до 1.3.0: рядка ігнору поставки ще немає.
                $gi = Join-Path $repo '.gitignore'
                (Get-Content -LiteralPath $gi -Encoding UTF8 | Where-Object { $_.Trim() -ne '**/Ext/ParentConfigurations/' }) | Set-Content -LiteralPath $gi -Encoding UTF8
                git -C $repo commit -qam 'gitignore без рядка поставки' 2>&1 | Out-Null
            }
            if ($CrlfIgnore) {
                # CRLF + порожній рядок + без рядка поставки: форма проби з кінцевою рискою хибила б «ігнорується».
                [System.IO.File]::WriteAllText((Join-Path $repo '.gitignore'), "build/`r`n`r`n*.tmp`r`n")
                git -C $repo commit -qam 'gitignore CRLF без рядка поставки' 2>&1 | Out-Null
            }
            if ($NegatedIgnore) {
                # Правило з негацією: тека НЕ ігнорується цілком, .cf — «неігнорований».
                $gi = Join-Path $repo '.gitignore'
                $keep = @(Get-Content -LiteralPath $gi -Encoding UTF8 | Where-Object { $_.Trim() -ne '**/Ext/ParentConfigurations/' })
                Set-Content -LiteralPath $gi -Encoding UTF8 -Value ($keep + '**/Ext/ParentConfigurations/*' + '!**/Ext/ParentConfigurations/*.cf')
                git -C $repo commit -qam 'gitignore з негацією .cf' 2>&1 | Out-Null
            }
            # Дзеркало: той самий Configuration.xml, НОВИЙ .bin, без .cf (як пише sync).
            $env:V8KIT_SYNC = '1'
            try {
                git -C $repo checkout -q -b 'storage/base' 2>&1 | Out-Null
                [System.IO.File]::WriteAllBytes((Join-Path $repo 'Client_UNF/cf/src/Ext/ParentConfigurations.bin'), [byte[]](1..48))
                git -C $repo add -- 'Client_UNF/cf/src/Ext/ParentConfigurations.bin' 2>&1 | Out-Null
                if ($OldMirrorWithCf) {
                    # Дзеркало версії ≤1.2.0: .cf поставки вже в історії дзеркала, вмістом іншим за локальний.
                    $oldCf = Join-Path $repo 'Client_UNF/cf/src/Ext/ParentConfigurations/Vendor.cf'
                    [System.IO.File]::WriteAllBytes($oldCf, [byte[]](200..230))
                    git -C $repo add -f -- 'Client_UNF/cf/src/Ext/ParentConfigurations/Vendor.cf' 2>&1 | Out-Null
                }
                git -C $repo commit -q -m 'sync: версія 3' -m 'Storage-Version: 3' 2>&1 | Out-Null
            } finally { Remove-Item Env:\V8KIT_SYNC -ErrorAction SilentlyContinue }
            git -C $repo checkout -q main 2>&1 | Out-Null
            if ($OldMirrorWithCf) {
                # checkout main прибрав .cf дзеркала з диска (у main його немає) — повертаємо локальну поставку.
                [System.IO.File]::WriteAllBytes((Join-Path $repo 'Client_UNF/cf/src/Ext/ParentConfigurations/Vendor.cf'), [byte[]](1..40))
            }
            if ($MirrorIsAncestor) {
                # Гілка без злиття: дзеркало вже предок HEAD («Already up to date»), а гілка задачі має роботу поверх.
                git -C $repo merge -q --ff-only 'storage/base' 2>&1 | Out-Null
                Set-Content -LiteralPath (Join-Path $repo 'Client_UNF/cf/src/OnlyInBranch.xml') -Value 'лише в гілці' -Encoding UTF8
                git -C $repo add -- 'Client_UNF/cf/src/OnlyInBranch.xml' 2>&1 | Out-Null
                git -C $repo commit -q -m 'робота агента' 2>&1 | Out-Null
            }
            # Після дзеркала: у дзеркалі поставки бути не може (sync її не пише).
            if ($TrackSupply) {
                git -C $repo add -f -- 'Client_UNF/cf/src/Ext/ParentConfigurations/Vendor.cf' 2>&1 | Out-Null
                git -C $repo commit -q -m 'поставка відстежується (помилково)' 2>&1 | Out-Null
            }
            $repo
        }
    }

    It 'прев''ю: .cf не в списку «ЗНИКНЕ», .bin — у «прийде зі сховища»' {
        $repo = New-SupplyAdoptRepo 'supply-preview'
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'adopt' -Repo $repo -More @('-Source', 'base')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        $r.Output | Should -Not -BeLike '*Vendor.cf*'
        $r.Output | Should -BeLike '*ParentConfigurations.bin*'
    }

    It '-Apply: .cf лишається на диску, новий .bin на місці, без Ext/Ext, робоча копія чиста' {
        $repo = New-SupplyAdoptRepo 'supply-apply'
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'adopt' -Repo $repo -More @('-Source', 'base', '-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        $cfg = Join-Path $repo 'Client_UNF/cf/src'
        Join-Path $cfg 'Ext/ParentConfigurations/Vendor.cf' | Should -Exist
        (Get-Item -LiteralPath (Join-Path $cfg 'Ext/ParentConfigurations.bin')).Length | Should -Be 48
        Join-Path $cfg 'Ext/Ext' | Should -Not -Exist
        (git -C $repo status --porcelain) | Should -BeNullOrEmpty
        @(git -C $repo ls-files -- 'Client_UNF/cf/src/Ext/ParentConfigurations').Count | Should -Be 0
        @(git -C $repo ls-tree -r --name-only HEAD -- 'Client_UNF/cf/src/Ext/ParentConfigurations').Count | Should -Be 0
    }

    It '-Apply: старе дзеркало з .cf в історії не перезаписує локальну поставку, .cf не в ls-files і не в HEAD' {
        $repo = New-SupplyAdoptRepo 'supply-old-mirror-cf' -OldMirrorWithCf
        $localCf = Join-Path $repo 'Client_UNF/cf/src/Ext/ParentConfigurations/Vendor.cf'
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'adopt' -Repo $repo -More @('-Source', 'base', '-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        [System.IO.File]::ReadAllBytes($localCf) | Should -Be ([byte[]](1..40))
        @(git -C $repo ls-files -- 'Client_UNF/cf/src/Ext/ParentConfigurations').Count | Should -Be 0
        @(git -C $repo ls-tree -r --name-only HEAD -- 'Client_UNF/cf/src/Ext/ParentConfigurations').Count | Should -Be 0
    }

    It '#59: .cf поставки (не ігнорується) не потрапляє в резервну копію, сусідній незакомічений файл — потрапляє' {
        $repo = New-SupplyAdoptRepo 'supply-backup-filter' -NoSupplyIgnoreLine
        $cfg = Join-Path $repo 'Client_UNF/cf/src'
        Set-Content -LiteralPath (Join-Path $cfg 'Draft.xml') -Value 'чернетка' -Encoding UTF8
        (git -C $repo status --porcelain -uall) -join "`n" | Should -BeLike '*Vendor.cf*' -Because 'передумова: .cf видно в status'
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'adopt' -Repo $repo -More @('-Source', 'base', '-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        $backup = Join-Path $repo 'Client_UNF/build/adopt-backup'
        @(Get-ChildItem -LiteralPath $backup -Recurse -File -Filter 'Draft.xml' -ErrorAction SilentlyContinue).Count | Should -BeGreaterThan 0
        @(Get-ChildItem -LiteralPath $backup -Recurse -File -Filter 'Vendor.cf' -ErrorAction SilentlyContinue).Count | Should -Be 0
        Join-Path $cfg 'Ext/ParentConfigurations/Vendor.cf' | Should -Exist
    }

    It '#59: брудна лише .cf поставки, вміст дорівнює дзеркалу, дзеркало — предок: «вже збігається», не «лише ancestry»' {
        $repo = New-SupplyAdoptRepo 'supply-only-cf-dirty' -NoSupplyIgnoreLine -MirrorIsAncestor
        git -C $repo rm -q -- 'Client_UNF/cf/src/OnlyInBranch.xml' 2>&1 | Out-Null
        git -C $repo commit -q -m 'прибрано роботу агента' 2>&1 | Out-Null
        (git -C $repo status --porcelain -uall) -join "`n" | Should -BeLike '*Vendor.cf*' -Because 'передумова: .cf — єдина брудна'
        $before = (git -C $repo rev-parse HEAD)
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'adopt' -Repo $repo -More @('-Source', 'base', '-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        $r.Output | Should -BeLike '*вже збігається*'
        $r.Output | Should -Not -BeLike '*ancestry*'
        (git -C $repo rev-parse HEAD) | Should -Be $before
        Join-Path $repo 'Client_UNF/build/adopt-backup' | Should -Not -Exist
    }

    It '-Apply з CRLF-.gitignore (порожній рядок, без рядка поставки) — exclude додається: .cf не в індексі й не в HEAD, без попередження' {
        $repo = New-SupplyAdoptRepo 'supply-crlf' -CrlfIgnore
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'adopt' -Repo $repo -More @('-Source', 'base', '-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        $r.Output | Should -Not -BeLike '*потрапила в індекс*'
        @(git -C $repo ls-tree -r --name-only HEAD -- 'Client_UNF/cf/src/Ext/ParentConfigurations').Count | Should -Be 0
        Join-Path $repo 'Client_UNF/cf/src/Ext/ParentConfigurations/Vendor.cf' | Should -Exist
    }
    It '<Case>: рецепт БЕЗ коміту — зупинка до стирання, дерево й .cf на місці, текст із рецептом' -ForEach @(
        @{ Case = 'гілка без злиття'; Ancestor = $true }
        @{ Case = 'гілка зі злиттям'; Ancestor = $false }
    ) {
        $repo = if ($Ancestor) { New-SupplyAdoptRepo 'recipe-nocommit-a' -TrackSupply -MirrorIsAncestor } else { New-SupplyAdoptRepo 'recipe-nocommit-m' -TrackSupply }
        git -C $repo rm -r -q --cached -- 'Client_UNF/cf/src/Ext/ParentConfigurations' 2>&1 | Out-Null
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'adopt' -Repo $repo -More @('-Source', 'base', '-Apply')
        $r.ExitCode | Should -Not -Be 0
        $r.Output | Should -BeLike '*Поставка вендора відстежується git*'
        $r.Output | Should -BeLike "*git rm -r --cached -- 'Client_UNF/cf/src/Ext/ParentConfigurations'*"
        $cfg = Join-Path $repo 'Client_UNF/cf/src'
        Join-Path $cfg 'Ext/ParentConfigurations/Vendor.cf' | Should -Exist
        (Get-Item -LiteralPath (Join-Path $cfg 'Ext/ParentConfigurations.bin')).Length | Should -Be $(if ($Ancestor) { 48 } else { 32 }) -Because 'дерево не перезаписане'
    }

    It '<Case>: рецепт З комітом — adopt -Apply проходить, .cf на диску, не в ls-files і не в ls-tree HEAD' -ForEach @(
        @{ Case = 'гілка без злиття'; Ancestor = $true }
        @{ Case = 'гілка зі злиттям'; Ancestor = $false }
    ) {
        $repo = if ($Ancestor) { New-SupplyAdoptRepo 'recipe-commit-a' -TrackSupply -MirrorIsAncestor } else { New-SupplyAdoptRepo 'recipe-commit-m' -TrackSupply }
        git -C $repo rm -r -q --cached -- 'Client_UNF/cf/src/Ext/ParentConfigurations' 2>&1 | Out-Null
        git -C $repo commit -q -m 'поставка поза git' 2>&1 | Out-Null
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'adopt' -Repo $repo -More @('-Source', 'base', '-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        Join-Path $repo 'Client_UNF/cf/src/Ext/ParentConfigurations/Vendor.cf' | Should -Exist
        @(git -C $repo ls-files -- 'Client_UNF/cf/src/Ext/ParentConfigurations').Count | Should -Be 0 -Because $r.Output
        @(git -C $repo ls-tree -r --name-only HEAD -- 'Client_UNF/cf/src/Ext/ParentConfigurations').Count | Should -Be 0 -Because $r.Output
    }
    It '-Apply з .gitignore з негацією (!*.cf) — .cf ні в індексі, ні в HEAD, лишається на диску' {
        $repo = New-SupplyAdoptRepo 'supply-negation' -NegatedIgnore
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'adopt' -Repo $repo -More @('-Source', 'base', '-Apply')
        @(git -C $repo ls-files -- 'Client_UNF/cf/src/Ext/ParentConfigurations').Count | Should -Be 0 -Because $r.Output
        @(git -C $repo ls-tree -r --name-only HEAD -- 'Client_UNF/cf/src/Ext/ParentConfigurations').Count | Should -Be 0 -Because $r.Output
        Join-Path $repo 'Client_UNF/cf/src/Ext/ParentConfigurations/Vendor.cf' | Should -Exist
        (git -C $repo rev-parse -q --verify MERGE_HEAD 2>$null) | Should -BeNullOrEmpty -Because 'відкат мусить прибрати незавершене злиття'
    }

    It '-Apply, коли поставку відстежує git — зупинка ДО стирання дерева з рецептом git rm --cached' {
        $repo = New-SupplyAdoptRepo 'supply-tracked' -TrackSupply
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'adopt' -Repo $repo -More @('-Source', 'base', '-Apply')
        $r.ExitCode | Should -Not -Be 0
        $r.Output | Should -BeLike '*Поставка вендора відстежується git*'
        $r.Output | Should -BeLike "*git rm -r --cached -- 'Client_UNF/cf/src/Ext/ParentConfigurations'*"
        $cfg = Join-Path $repo 'Client_UNF/cf/src'
        Join-Path $cfg 'Ext/ParentConfigurations/Vendor.cf' | Should -Exist
        (Get-Item -LiteralPath (Join-Path $cfg 'Ext/ParentConfigurations.bin')).Length | Should -Be 32 -Because 'дерево не перезаписане'
        (git -C $repo rev-parse -q --verify MERGE_HEAD 2>$null) | Should -BeNullOrEmpty
    }

    It '-Apply у репозиторії без рядка ігнору поставки — .cf не потрапляє ні в індекс, ні в коміт' {
        $repo = New-SupplyAdoptRepo 'supply-noignore' -NoSupplyIgnoreLine
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'adopt' -Repo $repo -More @('-Source', 'base', '-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        @(git -C $repo ls-files -- 'Client_UNF/cf/src/Ext/ParentConfigurations').Count | Should -Be 0
        @(git -C $repo ls-tree -r --name-only HEAD -- 'Client_UNF/cf/src/Ext/ParentConfigurations').Count | Should -Be 0
        Join-Path $repo 'Client_UNF/cf/src/Ext/ParentConfigurations/Vendor.cf' | Should -Exist
    }

    It 'розширення клієнтського воркспейсу (кирилиця в імені) — adopt -Apply працює як раніше' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'ext-cyr') -Workspaces (New-KitClientWorkspaces) -WithHooks -WithGitignore -WithGitattributes
        $env:V8KIT_SYNC = '1'
        try {
            git -C $repo checkout -q -b 'storage/Доработки' 2>&1 | Out-Null
            Set-Content -LiteralPath (Join-Path $repo 'Client_UNF/cfe/Доработки/src/New.xml') -Value 'нове' -Encoding UTF8
            git -C $repo add -A 2>&1 | Out-Null
            git -C $repo commit -q -m 'sync: версія 2' -m 'Storage-Version: 2' 2>&1 | Out-Null
        } finally { Remove-Item Env:\V8KIT_SYNC -ErrorAction SilentlyContinue }
        git -C $repo checkout -q main 2>&1 | Out-Null
        $r = Invoke-KitCommand -Kit $script:Kit -Command 'adopt' -Repo $repo -More @('-Source', 'Доработки', '-Apply')
        $r.ExitCode | Should -Be 0 -Because $r.Output
        Join-Path $repo 'Client_UNF/cfe/Доработки/src/New.xml' | Should -Exist
    }
}

Describe 'Remove-KitSupplyFromIndex — страховка: поставка знімається з індексу, файл на диску цілий' {
    BeforeAll {
        $libDir = (Resolve-Path "$PSScriptRoot/../lib").Path
        $order = Get-Content -LiteralPath (Join-Path $libDir 'module-order.txt') -Encoding UTF8 |
            ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith('#') }
        foreach ($name in $order) { Import-Module (Join-Path $libDir "$name.psm1") -Force }
        Import-Module (Resolve-Path "$PSScriptRoot/../commands/adopt.psm1").Path -Force
        function script:New-StagedSupplyRepo {
            param([string]$Name, [switch]$Merge)
            $repo = Join-Path $TestDrive $Name
            New-Item -ItemType Directory -Path $repo -Force | Out-Null
            git -C $repo init -q -b main 2>&1 | Out-Null
            git -C $repo config user.email 'a@b.c'; git -C $repo config user.name 'n'
            Set-Content -LiteralPath (Join-Path $repo 'a.txt') -Value 'a'
            git -C $repo add -A 2>&1 | Out-Null; git -C $repo commit -q -m init 2>&1 | Out-Null
            if ($Merge) {
                git -C $repo checkout -q -b other 2>&1 | Out-Null
                Set-Content -LiteralPath (Join-Path $repo 'o.txt') -Value 'o'
                git -C $repo add -A 2>&1 | Out-Null; git -C $repo commit -q -m other 2>&1 | Out-Null
                git -C $repo checkout -q main 2>&1 | Out-Null
                git -C $repo merge --no-commit --no-ff -s ours other 2>&1 | Out-Null
            }
            $dir = Join-Path $repo 'src/Ext/ParentConfigurations'
            New-Item -ItemType Directory -Path $dir -Force | Out-Null
            Set-Content -LiteralPath (Join-Path $dir 'Vendor.cf') -Value 'cf'
            Set-Content -LiteralPath (Join-Path $repo 'src/Other.xml') -Value 'x'
            git -C $repo add -A 2>&1 | Out-Null
            $repo
        }
    }

    It '<Case>: знімає .cf з індексу, файл на диску, чужий застейджений файл лишається' -ForEach @(
        @{ Case = 'без злиття'; Merge = $false }
        @{ Case = 'у стані злиття (MERGE_HEAD)'; Merge = $true }
    ) {
        $repo = if ($Merge) { New-StagedSupplyRepo 'idx-merge' -Merge } else { New-StagedSupplyRepo 'idx-plain' }
        @(git -C $repo diff --cached --name-only -- 'src/Ext/ParentConfigurations').Count | Should -Be 1 -Because 'передумова: .cf застейджено'
        $removed = @(InModuleScope adopt -Parameters @{ R = $repo } { Remove-KitSupplyFromIndex -RepoRoot $R -SupplyPath 'src/Ext/ParentConfigurations' 3>$null })
        $removed | Should -Contain 'src/Ext/ParentConfigurations/Vendor.cf'
        @(git -C $repo diff --cached --name-only -- 'src/Ext/ParentConfigurations').Count | Should -Be 0
        Join-Path $repo 'src/Ext/ParentConfigurations/Vendor.cf' | Should -Exist
        @(git -C $repo diff --cached --name-only -- 'src/Other.xml').Count | Should -Be 1
        if ($Merge) { (git -C $repo rev-parse -q --verify MERGE_HEAD) | Should -Not -BeNullOrEmpty -Because 'злиття не скасовано' }
    }

    It 'нічого не застейджено — порожній результат, без змін' {
        $repo = New-StagedSupplyRepo 'idx-none'
        git -C $repo reset -q 2>&1 | Out-Null
        @(InModuleScope adopt -Parameters @{ R = $repo } { Remove-KitSupplyFromIndex -RepoRoot $R -SupplyPath 'src/Ext/ParentConfigurations' }).Count | Should -Be 0
    }
}
