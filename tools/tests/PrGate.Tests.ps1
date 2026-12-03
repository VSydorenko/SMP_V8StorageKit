#Requires -Version 7
# pr-gate (перенесено з agent-kit 0.9.1): запобіжники, чия поломка мовчки дає хибний результат —
# push у base/main, злиття конфліктного PR, злиття не тієї голови, видалення гілки без підтвердженого
# MERGED, worktree у спільному дереві. Справжня команда `pr-gate` — підпроцесом
# (bin/kit.exe) на синтетичному репо з bare-origin проти фальшивого gh.exe на початку PATH
# (fixtures/FakeGh.psm1). Кожен тест має контроль, що вміє впасти: нормальний шлях доходить до
# пишучого виклику, тож порожній журнал чи «нічого не змінилось» не означає, що фальшивка не
# підхоплена.
Describe 'pr-gate — запобіжники' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/FakeGh.psm1").Path -Force
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        $script:Bin = New-KitFakeGh -Dir (Join-Path $TestDrive 'fakebin')
        $script:Journal = Join-Path $TestDrive 'gh-calls.log'
        $script:Scenario = Join-Path $TestDrive 'scenario.json'
        $script:EmptyConfig = Join-Path $TestDrive 'xdg'   # машинний профіль не підмішується
        New-Item -ItemType Directory -Path $script:EmptyConfig | Out-Null
        $script:OldSha = 'a' * 40
        # Особа git — на весь файл: її потребують і підготовка репо, і сама команда (worktree, merge).
        $script:Git = @{ GIT_AUTHOR_NAME = 't'; GIT_AUTHOR_EMAIL = 't@t'; GIT_COMMITTER_NAME = 't'; GIT_COMMITTER_EMAIL = 't@t' }
        $script:SavedGit = @{}
        foreach ($k in $script:Git.Keys) { $script:SavedGit[$k] = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $script:Git[$k]) }

        # Головний checkout з bare-origin і одним комітом у main; профіль — хеш-таблиця.
        # SetEnvironmentVariable(k, $null) із PowerShell лишає порожню змінну, а не прибирає її: порожнє
        # GIT_AUTHOR_NAME ламало б git у наступних файлах того ж процесу.
        function script:Restore-PgEnv {
            param([string]$Name, $Value)
            if ($null -eq $Value) { Remove-Item -LiteralPath "env:$Name" -ErrorAction SilentlyContinue } else { [Environment]::SetEnvironmentVariable($Name, $Value) }
        }
        function script:New-PgRepo {
            param([string]$Name, [hashtable]$Profile)
            $origin = Join-Path $TestDrive "$Name-origin.git"
            $dir = Join-Path $TestDrive $Name
            git init -q --bare -b main $origin
            git init -q -b main $dir
            git -C $dir remote add origin $origin
            [System.IO.File]::WriteAllText((Join-Path $dir '.gitignore'), ".worktrees/`n.agents/`n")
            [System.IO.File]::WriteAllText((Join-Path $dir 'x.txt'), "x`n")
            git -C $dir add .gitignore x.txt
            git -C $dir commit -q -m init
            git -C $dir push -q origin main
            Set-PgProfile -Dir $dir -Profile $Profile
            [pscustomobject]@{ Dir = $dir; Origin = $origin }
        }
        function script:Set-PgProfile {
            param([string]$Dir, [hashtable]$Profile)
            New-Item -ItemType Directory -Path (Join-Path $Dir '.agents') -Force | Out-Null
            [System.IO.File]::WriteAllText((Join-Path $Dir '.agents/kit.profile.json'), ($Profile | ConvertTo-Json -Depth 5), [System.Text.UTF8Encoding]::new($false))
        }
        function script:Get-PgOriginBranches {
            param([string]$Origin)
            @(git -C $Origin for-each-ref --format='%(refname:short)' refs/heads)
        }
        # Відповідь `gh pr view --json …` для PR №5.
        function script:New-PrJson {
            param([hashtable]$Over = @{})
            $o = [ordered]@{
                number = 5; state = 'OPEN'; isDraft = $false; mergeable = 'MERGEABLE'; mergeStateStatus = 'CLEAN'
                headRefOid = $script:OldSha; headRefName = 'feat'; baseRefName = 'main'; isCrossRepository = $false
                url = 'https://github.com/acme/app/pull/5'; mergeCommit = $null; files = @(@{ path = 'x.txt' })
            }
            foreach ($k in $Over.Keys) { $o[$k] = $Over[$k] }
            $o | ConvertTo-Json -Compress
        }
        # CI (#316): правила gh для land: після злиття PR MERGED, до нього — `pr view` з переліку Views.
        function script:New-CiRules {
            param([object[]]$Views)
            @(@{ prefix = @('pr', 'view'); after = @('pr', 'merge'); stdout = (New-PrJson @{ state = 'MERGED'; mergeCommit = @{ oid = 'c' * 40 } }) }) +
            $Views + @(
                @{ prefix = @('pr', 'merge') }
                @{ prefix = @('pr', 'list'); stdout = '[]' }
                @{ prefix = @('api', 'repos/{owner}/{repo}/git/ref/heads/feat'); stdout = $script:OldSha }
                @{ prefix = @('api') }
            )
        }
        function script:New-CiView {
            param($Rollup, [int]$Times = 0)
            $h = @{ prefix = @('pr', 'view'); stdout = (New-PrJson @{ statusCheckRollup = $Rollup }) }
            if ($Times -gt 0) { $h.times = $Times }
            $h
        }
        function script:New-CiRepo {
            param([string]$Name, [hashtable]$Ci = @{ required = $true })
            New-PgRepo -Name $Name -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash'; ci = $Ci } }
        }
        $script:CiGreen = @(@{ name = 'build'; status = 'COMPLETED'; conclusion = 'SUCCESS' })
        $script:CiRed = @(@{ name = 'build'; status = 'COMPLETED'; conclusion = 'FAILURE' }, @{ name = 'lint'; status = 'COMPLETED'; conclusion = 'SUCCESS' })
        $script:CiPending = @(@{ name = 'build'; status = 'IN_PROGRESS'; conclusion = '' })
        function script:Invoke-PrGateCmd {
            param([string]$Cwd, [string[]]$Arguments, [object[]]$Rules, [hashtable]$Default)
            Remove-Item -LiteralPath $script:Journal -ErrorAction SilentlyContinue
            $null = Write-KitFakeGhScenario -Path $script:Scenario -Rules $Rules -Default $(if ($Default) { $Default } else { @{} })
            $saved = @{}
            $vars = @{ PATH = "$script:Bin$([System.IO.Path]::PathSeparator)$env:PATH"; FAKE_GH_LOG = $script:Journal; FAKE_GH_SCENARIO = $script:Scenario; XDG_CONFIG_HOME = $script:EmptyConfig } + $script:Git
            foreach ($k in $vars.Keys) { $saved[$k] = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $vars[$k]) }
            # Чорна скринька: bin/kit.exe копії з фальшивим pwsh на початку PATH (запуск pwsh валить виклик).
            try { $r = Invoke-KitExeProcess -Kit $script:Kit -WorkDir $Cwd -Command 'pr-gate' -Arguments $Arguments }
            finally { foreach ($k in $saved.Keys) { Restore-PgEnv $k $saved[$k] } }
            [pscustomobject]@{
                Code = $r.ExitCode; Out = ($r.Out -join "`n"); Err = ($r.Err -join "`n")
                Calls = @(Get-KitFakeGhCalls -Log $script:Journal)
            }
        }
    }

    AfterAll {
        foreach ($k in $script:SavedGit.Keys) { Restore-PgEnv $k $script:SavedGit[$k] }
    }

    It 'open на base і на main — відмова, push не відбувся (origin без нової гілки); контроль: гілка задачі пушиться' {
        $r = New-PgRepo -Name 'open' -Profile @{ pr = @{ base = 'develop' } }
        $rules = @(
            @{ prefix = @('pr', 'list'); stdout = '[]' }
            @{ prefix = @('pr', 'create'); stdout = 'https://github.com/acme/app/pull/5' }
        )
        $before = Get-PgOriginBranches $r.Origin

        # На main (а base — develop): main не пушиться ніколи.
        $onMain = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('open') -Rules $rules
        $onMain.Code | Should -Be 2
        $onMain.Err | Should -Match 'не пушить захищену гілку'
        # На base.
        git -C $r.Dir switch -q -c develop
        $onBase = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('open') -Rules $rules
        $onBase.Code | Should -Be 2
        $onBase.Err | Should -Match 'не пушить захищену гілку'
        Get-PgOriginBranches $r.Origin | Should -Be $before -Because 'відмова мала спрацювати до git push'

        # Контроль: гілка задачі — push і PR створено проти base з профілю.
        git -C $r.Dir switch -q -c feat
        $ok = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('open', '-Title', 'T') -Rules $rules
        $ok.Code | Should -Be 0 -Because $ok.Err
        Get-PgOriginBranches $r.Origin | Should -Contain 'feat'
        $ok.Calls | Should -Contain 'pr create --base develop --head feat --title T --fill'
    }

    It 'open -BodyFile: відносний шлях рахується від теки виклику, а не від головного checkout (gh працює в головному)' {
        $r = New-PgRepo -Name 'bodyfile' -Profile @{ pr = @{ base = 'develop' } }
        git -C $r.Dir switch -q -c feat
        [IO.File]::WriteAllText((Join-Path $r.Dir 'body.md'), 'тіло')
        $rules = @(
            @{ prefix = @('pr', 'list'); stdout = '[]' }
            @{ prefix = @('pr', 'create'); stdout = 'https://github.com/acme/app/pull/5' }
        )
        $c = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('open', '-Title', 'T', '-BodyFile', 'body.md') -Rules $rules
        $c.Code | Should -Be 0 -Because $c.Err
        $create = @($c.Calls | Where-Object { $_ -like 'pr create*' })[0]
        $create | Should -Match '--body-file ' -Because $create
        $create | Should -Not -Match '--body-file body\.md( |$)' -Because 'шлях мусить бути абсолютним'
    }

    It 'land: -MergeableTimeout поза межами — помилка виклику до будь-якого виклику gh, а не паніка' {
        $r = New-PgRepo -Name 'timeout' -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash' } }
        $c = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5', '-MergeableTimeout', '1e20') -Rules @(@{ prefix = @('pr', 'view'); stdout = (New-PrJson) })
        $c.Code | Should -Be 2 -Because "$($c.Out)`n$($c.Err)"
        @($c.Calls | Where-Object { $_ -like 'pr *' }) | Should -BeNullOrEmpty
    }
    It 'land: на конфлікті (mergeable=CONFLICTING) — відмова, у журналі gh немає pr merge' {
        $r = New-PgRepo -Name 'conflict' -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash' } }
        $rules = @(
            @{ prefix = @('pr', 'view'); stdout = (New-PrJson @{ mergeable = 'CONFLICTING'; mergeStateStatus = 'DIRTY' }) }
            @{ prefix = @('pr', 'merge') }
        )
        $c = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $rules
        @($c.Calls | Where-Object { $_ -like 'pr view 5 --json*' }) | Should -Not -BeNullOrEmpty -Because 'гейт мав дійти до gh'
        @($c.Calls | Where-Object { $_ -like 'pr merge*' }) | Should -BeNullOrEmpty
        $c.Code | Should -Be 1
        $c.Err | Should -Match 'конфлікті з main'
        ($c.Out + $c.Err) | Should -Match 'merge origin/main'
    }

    It 'land: голова змінилась після перевірки — GitHub відмовляє, код 1, гілку не видалено' {
        $r = New-PgRepo -Name 'headmoved' -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash' } }
        # PR після злиття стає MERGED (тож злиття без прив'язки до голови пройшло б до кінця й видалило гілку);
        # а `pr merge` із закріпленою старою головою GitHub відхиляє, бо голова вже інша.
        $rules = @(
            @{ prefix = @('pr', 'view'); after = @('pr', 'merge'); stdout = (New-PrJson @{ state = 'MERGED'; mergeCommit = @{ oid = 'c' * 40 } }) }
            @{ prefix = @('pr', 'view'); stdout = (New-PrJson) }
            @{ prefix = @('pr', 'merge'); has = @('--match-head-commit', $script:OldSha); exit = 1; stderr = 'Head branch was modified. Review and try the merge again.' }
            @{ prefix = @('pr', 'merge') }
            @{ prefix = @('api') }
        )
        $c = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $rules
        $c.Code | Should -Be 1
        $c.Calls | Should -Contain "pr merge 5 --squash --match-head-commit $script:OldSha" -Because 'злиття має бути прив''язане до перевіреної голови'
        @($c.Calls | Where-Object { $_ -like 'api -X DELETE*' }) | Should -BeNullOrEmpty
    }

    It 'gh pr merge повернув 0, але PR досі OPEN — гілку не видалено, код 1; контроль: MERGED — видалення гілки є в журналі' {
        $r = New-PgRepo -Name 'notmerged' -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash' } }
        $rules = @(
            @{ prefix = @('pr', 'view'); stdout = (New-PrJson) }
            @{ prefix = @('pr', 'merge') }
            @{ prefix = @('api') }
        )
        $bad = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $rules
        $bad.Code | Should -Be 1
        $bad.Err | Should -Match 'гілку лишено'
        @($bad.Calls | Where-Object { $_ -like 'pr merge*' }).Count | Should -Be 1 -Because 'до перевірки стану злиття дійшло'
        @($bad.Calls | Where-Object { $_ -like 'api -X DELETE*' }) | Should -BeNullOrEmpty

        $okRules = @(
            @{ prefix = @('pr', 'view'); after = @('pr', 'merge'); stdout = (New-PrJson @{ state = 'MERGED'; mergeCommit = @{ oid = 'c' * 40 } }) }
            @{ prefix = @('pr', 'view'); stdout = (New-PrJson) }
            @{ prefix = @('pr', 'merge') }
            @{ prefix = @('api', 'repos/{owner}/{repo}/git/ref/heads/feat'); stdout = $script:OldSha }   # верхівка на origin = голова PR
            @{ prefix = @('api') }
        )
        $ok = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $okRules
        $ok.Code | Should -Be 0 -Because $ok.Err
        $ok.Out | Should -Match 'ЗЛИТО #5 як ccccccc'
        $ok.Calls | Should -Contain 'api -X DELETE repos/{owner}/{repo}/git/refs/heads/feat'
    }

    It 'remote-гілка з комітами після голови PR не видаляється: верхівка на origin != headRefOid — немає DELETE, є рядок пояснення' {
        $r = New-PgRepo -Name 'tipmoved' -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash' } }
        $moved = @(
            @{ prefix = @('pr', 'view'); after = @('pr', 'merge'); stdout = (New-PrJson @{ state = 'MERGED'; mergeCommit = @{ oid = 'c' * 40 } }) }
            @{ prefix = @('pr', 'view'); stdout = (New-PrJson) }
            @{ prefix = @('pr', 'merge') }
            @{ prefix = @('api', 'repos/{owner}/{repo}/git/ref/heads/feat'); stdout = ('b' * 40) }
            @{ prefix = @('api') }
        )
        $extra = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $moved
        $extra.Code | Should -Be 0 -Because $extra.Err
        $extra.Calls | Should -Contain 'api repos/{owner}/{repo}/git/ref/heads/feat --jq .object.sha' -Because 'верхівку на origin читано перед видаленням'
        @($extra.Calls | Where-Object { $_ -like 'api -X DELETE*' }) | Should -BeNullOrEmpty
        $extra.Out | Should -Match 'віддалену гілку feat лишено'
        $extra.Out | Should -Match 'gh api -X DELETE repos/\{owner\}/\{repo\}/git/refs/heads/feat'
    }

    It 'land: prune не видаляє дзеркала storage/* (локальне й з origin), хоч вони вміщені в main; контроль: звичайна злита гілка видаляється' {
        $r = New-PgRepo -Name 'mirrors' -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash' } }
        git -C $r.Dir branch 'storage/МХ_Адаптация'
        git -C $r.Dir branch 'storage/base'
        git -C $r.Dir push -q origin 'storage/base'
        git -C $r.Dir branch 'old-merged'
        $rules = @(
            @{ prefix = @('pr', 'view'); after = @('pr', 'merge'); stdout = (New-PrJson @{ state = 'MERGED'; mergeCommit = @{ oid = 'c' * 40 } }) }
            @{ prefix = @('pr', 'view'); stdout = (New-PrJson) }
            @{ prefix = @('pr', 'merge') }
            @{ prefix = @('pr', 'list'); stdout = '[]' }
            @{ prefix = @('api', 'repos/{owner}/{repo}/git/ref/heads/feat'); stdout = $script:OldSha }
            @{ prefix = @('api') }
        )
        $res = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $rules
        $res.Code | Should -Be 0 -Because $res.Err
        $left = @(git -C $r.Dir for-each-ref --format='%(refname:short)' refs/heads)
        $left | Should -Contain 'storage/МХ_Адаптация'
        $left | Should -Contain 'storage/base'
        $left | Should -Not -Contain 'old-merged' -Because 'контроль: prune дійшов до видалення злитої гілки'
        $res.Out | Should -Match 'видалено old-merged'
        $res.Out | Should -Not -Match 'storage/'
    }

    It 'open на гілці storage/* і з -Base storage/* — відмова, push не відбувся; контроль: гілка задачі пушиться' {
        $r = New-PgRepo -Name 'openmirror' -Profile @{ workspace = @{ mode = 'shared' } }
        $rules = @(@{ prefix = @('pr', 'list'); stdout = '[]' }, @{ prefix = @('pr', 'create'); stdout = 'https://github.com/acme/app/pull/7' })
        git -C $r.Dir switch -q -c 'storage/base'
        $m = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('open') -Rules $rules
        $m.Code | Should -Not -Be 0
        $m.Err | Should -Match 'storage/\*'
        git -C $r.Dir switch -q -c 'task-1'
        $b = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('open', '-Base', 'storage/base') -Rules $rules
        $b.Code | Should -Not -Be 0
        $b.Err | Should -Match 'дзеркало сховища'
        Get-PgOriginBranches $r.Origin | Should -Not -Contain 'storage/base'
        Get-PgOriginBranches $r.Origin | Should -Not -Contain 'task-1'
        $ok = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('open') -Rules $rules
        $ok.Code | Should -Be 0 -Because $ok.Err
        Get-PgOriginBranches $r.Origin | Should -Contain 'task-1'
    }

    It 'land: PR з форка, у storage/* чи зі storage/* — відмова без ready і merge; контроль: звичайний PR зливається' {
        $r = New-PgRepo -Name 'landguard' -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash' } }
        foreach ($over in @(@{ isCrossRepository = $true; isDraft = $true }, @{ baseRefName = 'storage/base' }, @{ headRefName = 'storage/base' })) {
            $res = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules @(@{ prefix = @('pr', 'view'); stdout = (New-PrJson $over) }, @{ prefix = @('pr') }, @{ prefix = @('api') })
            $res.Code | Should -Be 1 -Because ($over | ConvertTo-Json -Compress)
            $res.Err | Should -Match 'НЕ ЗЛИТО #5'
            @($res.Calls | Where-Object { $_ -like 'pr merge*' -or $_ -like 'pr ready*' }) | Should -BeNullOrEmpty
        }
        $okRules = @(
            @{ prefix = @('pr', 'view'); after = @('pr', 'merge'); stdout = (New-PrJson @{ state = 'MERGED'; mergeCommit = @{ oid = 'c' * 40 } }) }
            @{ prefix = @('pr', 'view'); stdout = (New-PrJson) }
            @{ prefix = @('pr', 'merge') }
            @{ prefix = @('pr', 'list'); stdout = '[]' }
            @{ prefix = @('api', 'repos/{owner}/{repo}/git/ref/heads/feat'); stdout = $script:OldSha }
            @{ prefix = @('api') }
        )
        $ok = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $okRules
        $ok.Code | Should -Be 0 -Because $ok.Err
        @($ok.Calls | Where-Object { $_ -like 'pr merge*' }).Count | Should -Be 1
    }

    # CI (#316). Ключ вимкнено — поведінка як до задачі: червоний rollup ігнорується, поле statusCheckRollup
    # не запитується. Контроль, що вміє впасти: той самий відгук за pr.ci.required=true зупиняє злиття.
    It 'land CI: ключ вимкнено — червоне ігнорується, поле не запитується, злито; контроль: ключ увімкнено — код 1 з іменем, без pr merge' {
        $off = New-PgRepo -Name 'ci-off' -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash' } }
        $a = Invoke-PrGateCmd -Cwd $off.Dir -Arguments @('land', '5') -Rules (New-CiRules @(New-CiView $script:CiRed))
        $a.Code | Should -Be 0 -Because $a.Err
        @($a.Calls | Where-Object { $_ -like 'pr merge*' }).Count | Should -Be 1
        @($a.Calls | Where-Object { $_ -like '*statusCheckRollup*' }) | Should -BeNullOrEmpty -Because 'ключ вимкнено: gh запитується як раніше'
        $a.Out | Should -Not -Match 'CI '

        $on = New-CiRepo -Name 'ci-on-red'
        $b = Invoke-PrGateCmd -Cwd $on.Dir -Arguments @('land', '5') -Rules (New-CiRules @(New-CiView $script:CiRed))
        $b.Code | Should -Be 1
        ($b.Out + $b.Err) | Should -Match 'CI red: build'
        ($b.Out + $b.Err) | Should -Not -Match 'CI red: build, lint' -Because 'зелена перевірка в перелік не потрапляє'
        @($b.Calls | Where-Object { $_ -like 'pr merge*' }) | Should -BeNullOrEmpty
        ($b.Out + $b.Err) | Should -Match 'next: gh pr checks 5'
    }

    It 'land CI: зелений — злито з рядком CI pass; pending, потім зелений — чекає й зливає; pending до стелі — код 3 без злиття' {
        $g = New-CiRepo -Name 'ci-green'
        $ok = Invoke-PrGateCmd -Cwd $g.Dir -Arguments @('land', '5') -Rules (New-CiRules @(New-CiView $script:CiGreen))
        $ok.Code | Should -Be 0 -Because $ok.Err
        $ok.Out | Should -Match 'merge: CI pass \(1\)'
        @($ok.Calls | Where-Object { $_ -like 'pr view 5 --json*statusCheckRollup*' }) | Should -Not -BeNullOrEmpty

        # Перші два `pr view` (читання PR і перечитування перед злиттям) — pending, далі зелений: має бути ≥ 3 читань.
        $w = New-CiRepo -Name 'ci-wait'
        $wait = Invoke-PrGateCmd -Cwd $w.Dir -Arguments @('land', '5', '-CiTimeout', '6') -Rules (New-CiRules @((New-CiView $script:CiPending 2), (New-CiView $script:CiGreen)))
        $wait.Code | Should -Be 0 -Because $wait.Err
        @($wait.Calls | Where-Object { $_ -like 'pr view 5 --json*' }).Count | Should -BeGreaterOrEqual 3 -Because 'опитування мало повторитись'

        $p = New-CiRepo -Name 'ci-ceiling'
        $stuck = Invoke-PrGateCmd -Cwd $p.Dir -Arguments @('land', '5', '-CiTimeout', '1') -Rules (New-CiRules @(New-CiView $script:CiPending))
        $stuck.Code | Should -Be 3
        ($stuck.Out + $stuck.Err) | Should -Match 'CI не завершено'
        @($stuck.Calls | Where-Object { $_ -like 'pr merge*' }) | Should -BeNullOrEmpty
        $stuck.Out | Should -Match 'next: pr-gate land 5\s*$'
    }

    It 'land CI: перевірок немає — код 3 і next з -AllowNoCi; з -AllowNoCi злито з рядком; на червоне й pending -AllowNoCi не діє' {
        $n = New-CiRepo -Name 'ci-none'
        $refused = Invoke-PrGateCmd -Cwd $n.Dir -Arguments @('land', '5', '-CiTimeout', '1') -Rules (New-CiRules @(New-CiView @()))
        $refused.Code | Should -Be 3
        $refused.Out | Should -Match 'next: pr-gate land 5 -AllowNoCi'
        @($refused.Calls | Where-Object { $_ -like 'pr merge*' }) | Should -BeNullOrEmpty

        $m = New-CiRepo -Name 'ci-none-allow'
        $waived = Invoke-PrGateCmd -Cwd $m.Dir -Arguments @('land', '5', '-CiTimeout', '1', '-AllowNoCi') -Rules (New-CiRules @(New-CiView @()))
        $waived.Code | Should -Be 0 -Because $waived.Err
        $waived.Out | Should -Match 'merge: CI none — злито з -AllowNoCi'
        @($waived.Calls | Where-Object { $_ -like 'pr merge*' }).Count | Should -Be 1

        $r = New-CiRepo -Name 'ci-allow-red'
        $red = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5', '-CiTimeout', '1', '-AllowNoCi') -Rules (New-CiRules @(New-CiView $script:CiRed))
        $red.Code | Should -Be 1
        @($red.Calls | Where-Object { $_ -like 'pr merge*' }) | Should -BeNullOrEmpty -Because '-AllowNoCi не обходить червоне'
        $pe = New-CiRepo -Name 'ci-allow-pending'
        $pend = Invoke-PrGateCmd -Cwd $pe.Dir -Arguments @('land', '5', '-CiTimeout', '1', '-AllowNoCi') -Rules (New-CiRules @(New-CiView $script:CiPending))
        $pend.Code | Should -Be 3
        @($pend.Calls | Where-Object { $_ -like 'pr merge*' }) | Should -BeNullOrEmpty -Because '-AllowNoCi не обходить незавершене'
    }

    It 'land CI: -CiTimeout і -AllowNoCi — лише для land; поза межами — помилка виклику до gh' {
        $r = New-CiRepo -Name 'ci-usage'
        foreach ($a in @(@('ready', '5', '-AllowNoCi'), @('ready', '5', '-CiTimeout', '1'), @('land', '5', '-CiTimeout', 'x'), @('land', '5', '-CiTimeout', '90000'))) {
            $res = Invoke-PrGateCmd -Cwd $r.Dir -Arguments $a -Rules @(@{ prefix = @('pr') })
            $res.Code | Should -Be 2 -Because ($a -join ' ')
            $res.Calls.Count | Should -Be 0
        }
    }

    It 'land CI: профіль на origin/main каже true — шар профілю з false його не вимикає; контроль: на origin/main false — злито' {
        $r = New-CiRepo -Name 'ci-trust'
        git -C $r.Dir add -f .agents/kit.profile.json
        git -C $r.Dir commit -q -m profile
        git -C $r.Dir push -q origin main
        # Локальний профіль (шар вище проєктного) вимикає перевірку.
        Set-PgProfile -Dir $r.Dir -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash'; ci = @{ required = $false } } }
        $res = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules (New-CiRules @(New-CiView $script:CiRed))
        $res.Code | Should -Be 1
        $res.Out | Should -Match 'pr\.ci\.required береться з \.agents/kit\.profile\.json на origin/main'
        @($res.Calls | Where-Object { $_ -like 'pr merge*' }) | Should -BeNullOrEmpty

        $c = New-CiRepo -Name 'ci-trust-ctl' -Ci @{ required = $false }
        git -C $c.Dir add -f .agents/kit.profile.json
        git -C $c.Dir commit -q -m profile
        git -C $c.Dir push -q origin main
        $ok = Invoke-PrGateCmd -Cwd $c.Dir -Arguments @('land', '5') -Rules (New-CiRules @(New-CiView $script:CiRed))
        $ok.Code | Should -Be 0 -Because $ok.Err
    }

    It 'ready CI: за ключем друкує стан перевірок і не міняє код; без ключа поле не запитується' {
        $on = New-CiRepo -Name 'ci-ready'
        $a = Invoke-PrGateCmd -Cwd $on.Dir -Arguments @('ready', '5') -Rules @(@{ prefix = @('pr', 'view'); stdout = (New-PrJson @{ statusCheckRollup = $script:CiRed }) })
        $a.Code | Should -Be 0 -Because $a.Err
        $a.Out | Should -Match 'CI #5: fail \(build\)'
        @($a.Calls | Where-Object { $_ -like '*statusCheckRollup*' }) | Should -Not -BeNullOrEmpty

        $off = New-PgRepo -Name 'ci-ready-off' -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash' } }
        $b = Invoke-PrGateCmd -Cwd $off.Dir -Arguments @('ready', '5') -Rules @(@{ prefix = @('pr', 'view'); stdout = (New-PrJson @{ statusCheckRollup = $script:CiRed }) })
        $b.Code | Should -Be 0 -Because $b.Err
        $b.Out | Should -Not -Match 'CI #5'
        @($b.Calls | Where-Object { $_ -like '*statusCheckRollup*' }) | Should -BeNullOrEmpty
    }

    It 'watch CI: за ключем колонка CI, зміна pending→pass — один новий рядок, один pr list на прохід; без ключа ні колонки, ні поля' {
        $r = New-CiRepo -Name 'ci-watch'
        $pr = { param($rollup) @([ordered]@{ number = 1; state = 'OPEN'; isDraft = $false; headRefName = 'feat-a'; headRefOid = ('1' * 40); mergeable = 'MERGEABLE'; statusCheckRollup = $rollup }) }
        $rules = @(
            @{ prefix = @('pr', 'list'); times = 1; stdout = (ConvertTo-Json -InputObject (& $pr $script:CiPending) -Compress -Depth 5) }
            @{ prefix = @('pr', 'list'); stdout = (ConvertTo-Json -InputObject (& $pr $script:CiGreen) -Compress -Depth 5) }
        )
        $w = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('watch', '-BranchRe', '^feat-', '-Interval', '1', '-Timeout', '3') -Rules $rules
        $w.Code | Should -Be 0 -Because $w.Err
        $lines = @($w.Out -split "`n" | ForEach-Object { $_.TrimEnd("`r") } | Where-Object { $_ })
        $lines[0..1] | Should -Be @('#1 open ready 1111111 pending', 'watching 1 open PR(s), 0 merged/closed not shown')
        @($lines | Where-Object { $_ -eq '#1 open ready 1111111 pass' }).Count | Should -Be 1
        @($w.Calls | Where-Object { $_ -notlike 'pr list *statusCheckRollup*' }).Count | Should -Be 0 -Because 'лише gh pr list, з полем CI'

        $off = New-PgRepo -Name 'ci-watch-off' -Profile @{ workspace = @{ mode = 'shared' } }
        $o = Invoke-PrGateCmd -Cwd $off.Dir -Arguments @('watch', '-BranchRe', '^feat-', '-Timeout', '0') -Rules $rules
        $o.Code | Should -Be 0 -Because $o.Err
        $o.Out | Should -Match '(?m)^#1 open ready 1111111\s*$'
        @($o.Calls | Where-Object { $_ -like '*statusCheckRollup*' }) | Should -BeNullOrEmpty
    }

    It 'land: pr.afterMerge з профілю робочого дерева не виконується; контроль: той самий з профілю на origin/main — виконується' {
        $am = @(@{ paths = @('**'); run = @('git', 'tag', 'am-ran') })
        $r = New-PgRepo -Name 'aftermerge' -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash'; afterMerge = $am } }
        $rules = @(
            @{ prefix = @('pr', 'view'); after = @('pr', 'merge'); stdout = (New-PrJson @{ state = 'MERGED'; mergeCommit = @{ oid = 'c' * 40 } }) }
            @{ prefix = @('pr', 'view'); stdout = (New-PrJson) }
            @{ prefix = @('pr', 'merge') }
            @{ prefix = @('pr', 'list'); stdout = '[]' }
            @{ prefix = @('api', 'repos/{owner}/{repo}/git/ref/heads/feat'); stdout = $script:OldSha }
            @{ prefix = @('api') }
        )
        $bad = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $rules
        $bad.Code | Should -Be 0 -Because $bad.Err
        @(git -C $r.Dir tag --list 'am-ran') | Should -BeNullOrEmpty
        $bad.Out | Should -Match 'pr\.afterMerge береться лише з .agents/kit\.profile\.json на origin/main'

        # Підміна локальних refs/remotes: профіль з afterMerge — на гілці задачі на origin, а локальні
        # origin/HEAD і origin/main переписано на неї. Головну гілку називає сам origin — argv не виконується.
        $other = Join-Path $TestDrive 'aftermerge-other'
        git clone -q $r.Origin $other
        New-Item -ItemType Directory -Path (Join-Path $other '.agents') -Force | Out-Null
        Copy-Item -LiteralPath (Join-Path $r.Dir '.agents/kit.profile.json') -Destination (Join-Path $other '.agents/kit.profile.json')
        git -C $other add -f .agents/kit.profile.json
        git -C $other commit -q -m 'profile on task'
        git -C $other push -q origin HEAD:task-evil
        git -C $r.Dir fetch -q origin
        git -C $r.Dir update-ref refs/remotes/origin/main refs/remotes/origin/task-evil
        git -C $r.Dir remote set-head origin task-evil
        Remove-Item -LiteralPath (Join-Path $r.Dir '.agents/out') -Recurse -Force -ErrorAction SilentlyContinue
        $spoof = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $rules
        $spoof.Code | Should -Be 0 -Because $spoof.Err
        @(git -C $r.Dir tag --list 'am-ran') | Should -BeNullOrEmpty
        git -C $r.Dir remote set-head origin main
        git -C $r.Dir fetch -q origin '+refs/heads/main:refs/remotes/origin/main'

        # Контроль: профіль закомічено й запушено в main — той самий argv виконується.
        git -C $r.Dir add -f .agents/kit.profile.json
        git -C $r.Dir commit -q -m profile
        git -C $r.Dir push -q origin main
        Remove-Item -LiteralPath (Join-Path $r.Dir '.agents/out') -Recurse -Force -ErrorAction SilentlyContinue   # позначка after-merge
        $ok = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $rules
        $ok.Code | Should -Be 0 -Because $ok.Err
        @(git -C $r.Dir tag --list 'am-ran') | Should -Be @('am-ran')
    }

    It 'land: v8storagekit.pr на головній гілці заміняє pr цілком — виконується afterMerge простору імен, не верхній (ADR-0020)' {
        $prof = [ordered]@{
            workspace = @{ mode = 'shared' }
            pr = [ordered]@{ mergeMethod = 'squash'; afterMerge = @(@{ paths = @('**'); run = @('git', 'tag', 'top-ran') }) }
            v8storagekit = [ordered]@{ pr = [ordered]@{ mergeMethod = 'squash'; afterMerge = @(@{ paths = @('**'); run = @('git', 'tag', 'ns-ran') }) } }
        }
        $r = New-PgRepo -Name 'amns' -Profile $prof
        git -C $r.Dir add -f .agents/kit.profile.json
        git -C $r.Dir commit -q -m profile
        git -C $r.Dir push -q origin main
        $rules = @(
            @{ prefix = @('pr', 'view'); after = @('pr', 'merge'); stdout = (New-PrJson @{ state = 'MERGED'; mergeCommit = @{ oid = 'c' * 40 } }) }
            @{ prefix = @('pr', 'view'); stdout = (New-PrJson) }
            @{ prefix = @('pr', 'merge') }
            @{ prefix = @('pr', 'list'); stdout = '[]' }
            @{ prefix = @('api', 'repos/{owner}/{repo}/git/ref/heads/feat'); stdout = $script:OldSha }
            @{ prefix = @('api') }
        )
        $res = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $rules
        $res.Code | Should -Be 0 -Because $res.Err
        @(git -C $r.Dir tag --list 'ns-ran') | Should -Be @('ns-ran')
        @(git -C $r.Dir tag --list 'top-ran') | Should -BeNullOrEmpty -Because 'верхній pr.afterMerge іншої зони не виконується'
    }

    It 'land у shared, головний checkout на гілці PR: next — switch на base, ff і branch -d; не «тримає worktree»' {
        $r = New-PgRepo -Name 'sharedhead' -Profile @{ workspace = @{ mode = 'shared' }; pr = @{ mergeMethod = 'squash' } }
        git -C $r.Dir switch -q -c feat
        $rules = @(
            @{ prefix = @('pr', 'view'); after = @('pr', 'merge'); stdout = (New-PrJson @{ state = 'MERGED'; mergeCommit = @{ oid = 'c' * 40 } }) }
            @{ prefix = @('pr', 'view'); stdout = (New-PrJson) }
            @{ prefix = @('pr', 'merge') }
            @{ prefix = @('pr', 'list'); stdout = '[]' }
            @{ prefix = @('api', 'repos/{owner}/{repo}/git/ref/heads/feat'); stdout = $script:OldSha }
            @{ prefix = @('api') }
        )
        $res = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $rules
        $res.Code | Should -Be 0 -Because $res.Err
        $res.Out | Should -Match 'next: .*switch main && git -C .* merge --ff-only origin/main && git -C .* branch -d feat'
        $res.Out | Should -Match 'на ній головний checkout'
        $res.Out | Should -Not -Match 'тримає worktree'
        (git -C $r.Dir branch --show-current) | Should -Be 'feat' -Because 'у shared HEAD спільного дерева не зсуваємо'
    }

    It 'start у workspace.mode = shared — код 1, жодної нової гілки чи worktree; контроль: у worktree-режимі start працює' {
        $r = New-PgRepo -Name 'shared' -Profile @{ workspace = @{ mode = 'shared' } }
        $rules = @(@{ prefix = @('issue', 'view'); stdout = '{"number":12,"title":"Fix thing","state":"OPEN"}' })
        $s = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('start', '12') -Rules $rules
        $s.Code | Should -Be 1
        $s.Err | Should -Match 'workspace\.mode = shared'
        @(git -C $r.Dir branch --list 'issue-*') | Should -BeNullOrEmpty
        @(git -C $r.Dir worktree list).Count | Should -Be 1
        Test-Path -LiteralPath (Join-Path $r.Dir '.worktrees') | Should -BeFalse
        $s.Calls | Should -BeNullOrEmpty -Because 'відмова має бути до будь-якого звернення до GitHub'

        # Контроль: той самий репо в режимі worktree — гілка й worktree є.
        Set-PgProfile -Dir $r.Dir -Profile @{ workspace = @{ mode = 'worktree' } }
        $w = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('start', '12') -Rules $rules
        $w.Code | Should -Be 0 -Because $w.Err
        @(git -C $r.Dir branch --list 'issue-12-fix-thing').Count | Should -Be 1
        Test-Path -LiteralPath (Join-Path $r.Dir '.worktrees/12-fix-thing') | Should -BeTrue
    }

    It 'start: злита гілка issue-N-a ([gone]) не блокує start N b і видаляється; контроль: незлита блокує, гілку не видалено' {
        $r = New-PgRepo -Name 'merged' -Profile @{ workspace = @{ mode = 'worktree' } }
        $rules = @(@{ prefix = @('issue', 'view'); stdout = '{"number":7,"title":"Thing","state":"OPEN"}' })
        # Незлита: коміт лише в гілці.
        git -C $r.Dir switch -q -c issue-7-a
        [System.IO.File]::WriteAllText((Join-Path $r.Dir 'a.txt'), "a`n")
        git -C $r.Dir add a.txt
        git -C $r.Dir commit -q -m a
        git -C $r.Dir push -q -u origin issue-7-a
        git -C $r.Dir switch -q main
        $blocked = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('start', '7', 'b') -Rules $rules
        $blocked.Code | Should -Be 1
        $blocked.Err | Should -Match 'уже має гілку issue-7-a'
        @(git -C $r.Dir branch --list 'issue-7-a').Count | Should -Be 1 -Because 'незлиту гілку не видаляють ніколи'

        # Злили в main, віддалену гілку прибрано: локальна [gone].
        git -C $r.Dir merge -q --no-ff issue-7-a -m merge
        git -C $r.Dir push -q origin main
        git -C $r.Dir push -q origin --delete issue-7-a
        $ok = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('start', '7', 'b') -Rules $rules
        $ok.Code | Should -Be 0 -Because $ok.Err
        $ok.Out | Should -Match 'видалено злиту локальну гілку issue-7-a'
        @(git -C $r.Dir branch --list 'issue-7-a') | Should -BeNullOrEmpty
        @(git -C $r.Dir branch --list 'issue-7-b').Count | Should -Be 1
    }

    It 'cleanup: тека зайнята дескриптором — реєстрацію й злиту гілку прибрано, є рядок про теку, код 0; контроль: без дескриптора прибирається все' {
        $r = New-PgRepo -Name 'locked' -Profile @{ workspace = @{ mode = 'worktree' } }
        $rules = @(@{ prefix = @('issue', 'view'); stdout = '{"number":8,"title":"Thing","state":"OPEN"}' }, @{ prefix = @('pr', 'list'); stdout = '[]' })
        $null = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('start', '8', 'c') -Rules $rules
        $null = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('start', '9', 'd') -Rules $rules
        $locked = Join-Path $r.Dir '.worktrees/8-c'
        $free = Join-Path $r.Dir '.worktrees/9-d'
        Test-Path -LiteralPath $locked | Should -BeTrue

        $h = [System.IO.File]::Open((Join-Path $locked 'x.txt'), 'Open', 'Read', 'Read')
        try { $a = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('cleanup', $locked) -Rules $rules }
        finally { $h.Dispose() }
        $a.Code | Should -Be 0 -Because "$($a.Out)`n$($a.Err)"
        $a.Out | Should -Match 'тримає процес'
        @(git -C $r.Dir worktree list).Count | Should -Be 2 -Because 'реєстрацію зайнятого worktree прибрано'
        @(git -C $r.Dir branch --list 'issue-8-c') | Should -BeNullOrEmpty

        $b = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('cleanup', $free) -Rules $rules
        $b.Code | Should -Be 0 -Because "$($b.Out)`n$($b.Err)"
        $b.Out | Should -Not -Match 'тримає процес'
        Test-Path -LiteralPath $free | Should -BeFalse
        @(git -C $r.Dir branch --list 'issue-9-d') | Should -BeNullOrEmpty
    }

    It 'land: bin/kit.exe головного checkout — запущений exe: старий відсунуто в bin/kit.old, новий записано, sha256 збігається (#236); контроль: запущений exe не видаляється' {
        $r = New-PgRepo -Name 'kitexe' -Profile @{ workspace = @{ mode = 'worktree' }; pr = @{ mergeMethod = 'squash' } }
        $exe = Join-Path $r.Dir 'bin/kit.exe'
        New-Item -ItemType Directory -Path (Split-Path -Parent $exe) -Force | Out-Null
        # Справжній виконуваний файл, що працює: Windows дозволяє його перейменувати, але не видалити й не перезаписати.
        Copy-Item -LiteralPath (Join-Path $env:WINDIR 'System32/ping.exe') -Destination $exe
        $v1 = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
        git -C $r.Dir add bin/kit.exe
        git -C $r.Dir commit -q -m 'kit v1'
        git -C $r.Dir push -q origin main
        # «Злитий PR» змінив bin/kit.exe: нове значення вже на origin/main.
        $other = Join-Path $TestDrive 'kitexe-other'
        git clone -q $r.Origin $other
        [System.IO.File]::WriteAllText((Join-Path $other 'bin/kit.exe'), 'v2-binary-new')
        git -C $other commit -q -am 'kit v2'
        git -C $other push -q origin main
        $want = (Get-FileHash -LiteralPath (Join-Path $other 'bin/kit.exe') -Algorithm SHA256).Hash
        $rules = @(
            @{ prefix = @('pr', 'view'); after = @('pr', 'merge'); stdout = (New-PrJson @{ state = 'MERGED'; mergeCommit = @{ oid = 'c' * 40 } }) }
            @{ prefix = @('pr', 'view'); stdout = (New-PrJson) }
            @{ prefix = @('pr', 'merge') }
            @{ prefix = @('pr', 'list'); stdout = '[]' }
            @{ prefix = @('api', 'repos/{owner}/{repo}/git/ref/heads/feat'); stdout = $script:OldSha }
            @{ prefix = @('api') }
        )
        $proc = Start-Process -FilePath $exe -ArgumentList '-n', '60', '127.0.0.1' -PassThru -WindowStyle Hidden
        try {
            Start-Sleep -Milliseconds 700
            $proc.HasExited | Should -BeFalse -Because 'контроль: exe мусить працювати'
            { Remove-Item -LiteralPath $exe -Force -ErrorAction Stop } | Should -Throw -Because 'контроль: запущений exe не видаляється, інакше тест нічого не доводить'
            $c = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('land', '5') -Rules $rules
        } finally { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
        $c.Code | Should -Be 0 -Because "$($c.Out)`n$($c.Err)"
        (git -C $r.Dir rev-parse HEAD) | Should -Be (git -C $r.Dir rev-parse origin/main)
        (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash | Should -Be $want
        (Get-FileHash -LiteralPath (Join-Path $r.Dir 'bin/kit.old') -Algorithm SHA256).Hash | Should -Be $v1
        $c.Out | Should -Match 'bin/kit\.exe: старий відсунуто в kit\.old'
        @(git -C $r.Dir status --porcelain --untracked-files=no) | Should -BeNullOrEmpty
    }

    # watch: рядок PR серії на подію для Monitor. FakeGh зі зміною на другому виклику — контроль, що
    # вміє впасти: без запам'ятаного стану незмінений PR друкувався б на кожному проході, а без
    # повторного опитування зміни не було б зовсім.
    It 'watch: перший прохід — open і підсумок; зміна (draft→ready, conflict) — рівно один новий рядок; незмінений PR — раз; один pr list на прохід' {
        $dir = Join-Path $TestDrive 'watch1'
        New-Item -ItemType Directory -Path $dir | Out-Null
        $sessions = Join-Path $dir 'sessions.json'
        [System.IO.File]::WriteAllText($sessions, '{ "a": "feat-a", "b": { "branch": "feat-b", "role": "exec" }, "c": "feat-old" }')
        $pr = { param($n, $state, $draft, $branch, $sha, $mergeable) [ordered]@{ number = $n; state = $state; isDraft = $draft; headRefName = $branch; headRefOid = $sha; mergeable = $mergeable } }
        $first = @(
            (& $pr 1 'OPEN' $false 'feat-a' ('1' * 40) 'MERGEABLE')
            (& $pr 2 'OPEN' $true 'feat-b' ('2' * 40) 'MERGEABLE')
            (& $pr 3 'MERGED' $false 'feat-old' ('3' * 40) 'UNKNOWN')
            (& $pr 4 'OPEN' $false 'other' ('4' * 40) 'MERGEABLE')
        )
        $later = @($first[0], (& $pr 2 'OPEN' $false 'feat-b' ('2' * 40) 'CONFLICTING'), $first[2], $first[3])
        $rules = @(
            @{ prefix = @('pr', 'list'); times = 1; stdout = (ConvertTo-Json -InputObject $first -Compress) }
            @{ prefix = @('pr', 'list'); stdout = (ConvertTo-Json -InputObject $later -Compress) }
        )
        $w = Invoke-PrGateCmd -Cwd $dir -Arguments @('watch', '-Sessions', $sessions, '-Interval', '1', '-Timeout', '3') -Rules $rules
        $w.Code | Should -Be 0 -Because $w.Err
        $lines = @($w.Out -split "`n" | ForEach-Object { $_.TrimEnd("`r") } | Where-Object { $_ })
        $lines[0..2] | Should -Be @('#1 open ready 1111111', '#2 open draft 2222222', 'watching 2 open PR(s), 1 merged/closed not shown')
        @($lines | Where-Object { $_ -like '#1 *' }).Count | Should -Be 1 -Because 'незмінений PR не друкується повторно'
        @($lines | Where-Object { $_ -eq '#2 open ready 2222222 conflict' }).Count | Should -Be 1 -Because 'зміна — рівно один рядок'
        $lines | Should -Not -Contain '#3 merged ready 3333333' -Because 'старий merged на першому проході мовчить'
        @($lines | Where-Object { $_ -like '#4 *' }).Count | Should -Be 0 -Because 'гілки немає у файлі сесій'
        $w.Calls.Count | Should -BeGreaterOrEqual 2 -Because 'друге опитування мало відбутись'
        @($w.Calls | Where-Object { $_ -notlike 'pr list *' }).Count | Should -Be 0 -Because 'лише gh pr list, без виклику на PR'
    }

    It 'watch: рівно один фільтр — без жодного й з обома код 2 до виклику gh' {
        $dir = Join-Path $TestDrive 'watch2'
        New-Item -ItemType Directory -Path $dir | Out-Null
        $rules = @(@{ prefix = @('pr', 'list'); stdout = '[]' })
        foreach ($a in @(@('watch', '-Timeout', '0'), @('watch', '-Sessions', 'x.json', '-BranchRe', 'x', '-Timeout', '0'))) {
            $w = Invoke-PrGateCmd -Cwd $dir -Arguments $a -Rules $rules
            $w.Code | Should -Be 2
            $w.Err | Should -Match 'рівно один із -Sessions'
            $w.Calls.Count | Should -Be 0
        }
        # Контроль: з одним фільтром — прохід і підсумок.
        $ok = Invoke-PrGateCmd -Cwd $dir -Arguments @('watch', '-BranchRe', '^feat-', '-Timeout', '0') -Rules $rules
        $ok.Code | Should -Be 0 -Because $ok.Err
        $ok.Out | Should -Match 'no matching PRs'
    }

    It 'watch: збій gh — рядок один раз на причину, цикл триває, відновлення — gh ok і підсумок' {
        $dir = Join-Path $TestDrive 'watch3'
        New-Item -ItemType Directory -Path $dir | Out-Null
        $rules = @(
            @{ prefix = @('pr', 'list'); times = 2; exit = 1; stderr = 'HTTP 502: bad gateway' }
            @{ prefix = @('pr', 'list'); stdout = '[]' }
        )
        $w = Invoke-PrGateCmd -Cwd $dir -Arguments @('watch', '-BranchRe', '^feat-', '-Interval', '1', '-Timeout', '4') -Rules $rules
        $w.Code | Should -Be 0 -Because $w.Err
        $lines = @($w.Out -split "`n" | ForEach-Object { $_.TrimEnd("`r") } | Where-Object { $_ })
        @($lines | Where-Object { $_ -like 'gh failing:*HTTP 502*' }).Count | Should -Be 1 -Because 'та сама причина вдруге не друкується'
        $lines | Should -Contain 'gh ok'
        $lines | Should -Contain 'no matching PRs'
        $w.Calls.Count | Should -BeGreaterOrEqual 3
    }


    It 'сирота злитої гілки видаляється; незлитої, не за схемою, зареєстрований worktree і .scratch лишаються' {
        $r = New-PgRepo -Name 'orphans' -Profile @{ workspace = @{ mode = 'worktree' } }
        $rules = @(@{ prefix = @('issue', 'view'); stdout = '{"number":20,"title":"Thing","state":"OPEN"}' }, @{ prefix = @('pr', 'list'); stdout = '[]' })
        $null = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('start', '20', 'live') -Rules $rules
        $wt = Join-Path $r.Dir '.worktrees'
        # Злита гілка (на верхівці main), незлита (власний коміт), без гілки.
        git -C $r.Dir branch issue-30-merged
        git -C $r.Dir switch -q -c issue-31-open
        [System.IO.File]::WriteAllText((Join-Path $r.Dir 'o.txt'), "o`n")
        git -C $r.Dir add o.txt
        git -C $r.Dir commit -q -m o
        git -C $r.Dir switch -q main
        $dirs = '30-merged', '31-open', '32-nobranch', 'notes', '.scratch/keep'
        foreach ($d in $dirs) {
            New-Item -ItemType Directory -Path (Join-Path $wt $d) -Force | Out-Null
            if ($d -in '30-merged', '32-nobranch') { [System.IO.File]::WriteAllText((Join-Path $wt "$d/x.txt"), "x`n") } else { [System.IO.File]::WriteAllText((Join-Path $wt "$d/f.txt"), 'f') }
        }
        # Збережений вміст: файл як у base + ігнорований журнал.
        New-Item -ItemType Directory -Path (Join-Path $wt '30-merged/.agents/out') -Force | Out-Null
        [System.IO.File]::WriteAllText((Join-Path $wt '30-merged/.agents/out/x.log'), 'log')

        $res = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('cleanup') -Rules $rules
        $res.Code | Should -Be 0 -Because "$($res.Out)`n$($res.Err)"
        $res.Out | Should -Match 'видалено теку-сироту .*30-merged'
        $res.Out | Should -Match 'видалено теку-сироту .*32-nobranch'
        Test-Path -LiteralPath (Join-Path $wt '30-merged') | Should -BeFalse
        Test-Path -LiteralPath (Join-Path $wt '32-nobranch') | Should -BeFalse
        # Контроль: незлита й невідома лишились.
        $res.Out | Should -Match '31-open — гілка issue-31-open не злита, лишаю'
        $res.Out | Should -Match 'notes — гілка невідома, лишаю'
        Test-Path -LiteralPath (Join-Path $wt '31-open/f.txt') | Should -BeTrue
        Test-Path -LiteralPath (Join-Path $wt 'notes/f.txt') | Should -BeTrue
        Test-Path -LiteralPath (Join-Path $wt '.scratch/keep/f.txt') | Should -BeTrue
        Test-Path -LiteralPath (Join-Path $wt '20-live/.git') | Should -BeTrue -Because 'зареєстрований worktree не чіпається'
        $res.Out | Should -Not -Match '20-live'
    }

    It 'cleanup-сироти: гілка лише на origin без remote-ref — fetch її бачить, теку лишено; недоступний origin — нічого не видалено, код 3' {
        $r = New-PgRepo -Name 'orph-fetch' -Profile @{ workspace = @{ mode = 'worktree' } }
        git -C $r.Dir switch -q -c issue-40-remote
        [System.IO.File]::WriteAllText((Join-Path $r.Dir 'r.txt'), "r`n")
        git -C $r.Dir add r.txt
        git -C $r.Dir commit -q -m r
        git -C $r.Dir push -q origin issue-40-remote
        git -C $r.Dir switch -q main
        git -C $r.Dir branch -q -D issue-40-remote
        git -C $r.Dir update-ref -d refs/remotes/origin/issue-40-remote
        git -C $r.Dir branch --list -r 'origin/issue-40-remote' | Should -BeNullOrEmpty
        $dir = Join-Path $r.Dir '.worktrees/40-remote'
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        $res = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('cleanup') -Rules @(@{ prefix = @('pr', 'list'); stdout = '[]' })
        $res.Code | Should -Be 0 -Because "$($res.Out)`n$($res.Err)"
        $res.Out | Should -Match 'гілка issue-40-remote не злита, лишаю'
        Test-Path -LiteralPath $dir | Should -BeTrue

        # Контроль: гілку злито — та сама порожня тека видаляється; origin недоступний — не видаляється нічого.
        $merged = Join-Path $r.Dir '.worktrees/41-gone'
        New-Item -ItemType Directory -Path $merged -Force | Out-Null
        git -C $r.Dir remote set-url origin (Join-Path $TestDrive 'no-such-origin.git')
        $bad = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('cleanup') -Rules @(@{ prefix = @('pr', 'list'); stdout = '[]' })
        $bad.Code | Should -Be 3 -Because "$($bad.Out)`n$($bad.Err)"
        "$($bad.Out)`n$($bad.Err)" | Should -Match 'fetch не вдався'
        Test-Path -LiteralPath $merged | Should -BeTrue
        git -C $r.Dir remote set-url origin $r.Origin
        $ok = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('cleanup') -Rules @(@{ prefix = @('pr', 'list'); stdout = '[]' })
        $ok.Code | Should -Be 0 -Because "$($ok.Out)`n$($ok.Err)"
        Test-Path -LiteralPath $merged | Should -BeFalse
    }

    It 'cleanup-сироти: файл, якого немає в base і він не ігнорований, — тека лишається з лічильником; контроль: файли як у base + ігнорований — видаляється' {
        $r = New-PgRepo -Name 'orph-files' -Profile @{ workspace = @{ mode = 'worktree' } }
        $dirty = Join-Path $r.Dir '.worktrees/50-dirty'
        New-Item -ItemType Directory -Path $dirty -Force | Out-Null
        [System.IO.File]::WriteAllText((Join-Path $dirty 'x.txt'), "x`n")
        [System.IO.File]::WriteAllText((Join-Path $dirty 'wip.txt'), 'wip')
        $res = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('cleanup') -Rules @(@{ prefix = @('pr', 'list'); stdout = '[]' })
        $res.Code | Should -Be 0 -Because "$($res.Out)`n$($res.Err)"
        $res.Out | Should -Match 'має незбережені файли \(1\), лишаю: wip\.txt'
        Test-Path -LiteralPath (Join-Path $dirty 'wip.txt') | Should -BeTrue
        # Змінений вміст файлу base теж не збережений.
        [System.IO.File]::WriteAllText((Join-Path $dirty 'wip.txt'), 'wip')
        [System.IO.File]::WriteAllText((Join-Path $dirty 'x.txt'), "changed`n")
        $res = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('cleanup') -Rules @(@{ prefix = @('pr', 'list'); stdout = '[]' })
        $res.Out | Should -Match 'має незбережені файли \(2\)'
        Remove-Item -LiteralPath (Join-Path $dirty 'wip.txt')
        [System.IO.File]::WriteAllText((Join-Path $dirty 'x.txt'), "x`n")
        New-Item -ItemType Directory -Path (Join-Path $dirty '.agents/out') -Force | Out-Null
        [System.IO.File]::WriteAllText((Join-Path $dirty '.agents/out/x.log'), 'log')
        $ok = Invoke-PrGateCmd -Cwd $r.Dir -Arguments @('cleanup') -Rules @(@{ prefix = @('pr', 'list'); stdout = '[]' })
        $ok.Code | Should -Be 0 -Because "$($ok.Out)`n$($ok.Err)"
        Test-Path -LiteralPath $dirty | Should -BeFalse
    }
}