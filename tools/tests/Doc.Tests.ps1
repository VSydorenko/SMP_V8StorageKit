#Requires -Version 7
# doc (перенесено з agent-kit 0.9.1): три запобіжники, чия поломка мовчки дає хибний результат.
# Перші два — на lib-модулі прямим Import-Module; третій — справжня команда `doc` підпроцесом.
Describe 'doc — запобіжники' {
    BeforeAll {
        [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
        Import-Module (Resolve-Path "$PSScriptRoot/../lib/KitDoc.psm1").Path -Force
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
    }

    It '§6.4 і 6.4 знаходять розділ «6.4 …», але не «6.40 …» і не «6.4.1 …»' {
        $file = Join-Path $TestDrive 'spec.md'
        [System.IO.File]::WriteAllText($file, "# Спека`n## 6.4 Перший`nтекст`n## 6.40 Другий`nтекст`n### 6.4.1 Третій`nтекст`n")
        foreach ($query in '§6.4', '6.4') {
            $r = Invoke-DocCommand -Positional @('spec.md', $query) -RepoRoot $TestDrive -WorkDir $TestDrive
            $r.Code | Should -Be 0 -Because "запит $query має мати єдиний збіг"
            # Розділ 6.4 — рядки 2–3; 6.40 починається з 4-го і до тіла не входить.
            $r.Lines[0] | Should -BeLike 'spec.md:2-3 *'
            # Без рядка next: — той легально називає 6.40 як наступний розділ.
            (($r.Lines | Select-Object -SkipLast 1) -join "`n") | Should -Not -Match '6\.40'
        }
    }

    It '`# коментар` усередині фенса ``` і ~~~ (з ``` усередині) не є заголовком' {
        $file = Join-Path $TestDrive 'fence.md'
        $text = @'
# Справжній

```bash
# коментар один
```

~~~
```
# коментар два
~~~

````
```
# коментар три
````

```
```bash
# коментар чотири
```

## Після
'@
        [System.IO.File]::WriteAllText($file, $text)
        $r = Invoke-DocCommand -Positional @('fence.md') -RepoRoot $TestDrive -WorkDir $TestDrive
        $r.Code | Should -Be 0
        $toc = $r.Lines -join "`n"
        $toc | Should -Not -Match 'коментар'
        $toc | Should -Match 'Справжній'
        $toc | Should -Match 'Після'
    }

    It 'anchors на справжній команді: кириличний шлях 1С без файла — код 1, коли файл є — код 0' {
        $kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        $kitRoot = Split-Path (Split-Path $kit -Parent) -Parent
        $repo = Join-Path $TestDrive 'repo'
        New-Item -ItemType Directory -Path (Join-Path $repo 'docs'), (Join-Path $repo '.agents') -Force | Out-Null
        git -C $repo init -q 2>$null
        [System.IO.File]::WriteAllText((Join-Path $repo '.agents/kit.profile.json'), '{ "docs": { "docs": "docs", "anchors": { "roots": ["src"] } } }')
        $inTicks = 'src/cf/Catalogs/Номенклатура/Ext/ObjectModule.bsl'
        $bare = 'src/cf/Catalogs/Номенклатура/Forms/Форма/Ext/Form/Module.bsl'
        # Шлях у зворотних лапках перевіряється як токен, голий — регулярним виразом шляху: саме він
        # мусить приймати кирилицю, інакше такі шляхи мовчки пропускались би.
        [System.IO.File]::WriteAllText((Join-Path $repo 'docs/a.md'), "# A`n`n``$inTicks`` і голий $bare далі.`n")

        function Invoke-DocAnchors {
            Push-Location $repo
            try {
                $out = & pwsh -NoProfile -File (Join-Path $kitRoot 'tools/kit.ps1') doc anchors 2>&1 | ForEach-Object { [string]$_ }
                [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
            } finally { Pop-Location }
        }

        $missing = Invoke-DocAnchors
        $missing.Code | Should -Be 1
        $missing.Out | Should -Match ([regex]::Escape($inTicks))
        $missing.Out | Should -Match ([regex]::Escape($bare))

        foreach ($p in $inTicks, $bare) {
            $full = Join-Path $repo $p
            New-Item -ItemType Directory -Path (Split-Path $full -Parent) -Force | Out-Null
            [System.IO.File]::WriteAllText($full, '')
        }
        $present = Invoke-DocAnchors
        $present.Code | Should -Be 0 -Because $present.Out
    }

    It 'anchors: токен лише з суфікса рядка (`:228-255`, `:57`) не валить перевірку, справжній битий якір знайдено' {
        $kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit-suffix')
        $kitRoot = Split-Path (Split-Path $kit -Parent) -Parent
        $repo = Join-Path $TestDrive 'repo-suffix'
        New-Item -ItemType Directory -Path (Join-Path $repo 'docs'), (Join-Path $repo '.agents') -Force | Out-Null
        git -C $repo init -q 2>$null
        [System.IO.File]::WriteAllText((Join-Path $repo '.agents/kit.profile.json'), '{ "docs": { "docs": "docs", "anchors": { "roots": ["src"] } } }')
        [System.IO.File]::WriteAllText((Join-Path $repo 'docs/a.md'), "# A`n`nРядки ``:228-255`` і ``:57``, а ``src/no/such.bsl`` бите.`n")
        Push-Location $repo
        try {
            $out = & pwsh -NoProfile -File (Join-Path $kitRoot 'tools/kit.ps1') doc anchors 2>&1 | ForEach-Object { [string]$_ }
            $code = $LASTEXITCODE
        } finally { Pop-Location }
        $text = $out -join "`n"
        $code | Should -Be 1 -Because $text
        $text | Should -Match ([regex]::Escape('src/no/such.bsl'))
        $text | Should -Not -Match 'Cannot bind|не може бути порожн|empty string'
    }

    Context 'anchors: «не перевірено» не відкриває хибного зеленого воріт (#115)' {
        # Синтетичне дерево з tracked-файлами в docs/, tools/, skills/, bin/ — їхні перші сегменти стають
        # коренями перевірки за замовчуванням. `bin/gone` був tracked і видалений комітом (контроль К7).
        BeforeAll {
            $kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit-unchecked')
            $script:kitRootU = Split-Path (Split-Path $kit -Parent) -Parent
            $script:repoU = Join-Path $TestDrive 'repo-unchecked'
            foreach ($d in 'docs', 'tools', 'skills/s', 'bin', '.agents') { New-Item -ItemType Directory -Path (Join-Path $repoU $d) -Force | Out-Null }
            git -C $repoU init -q 2>$null
            [System.IO.File]::WriteAllText((Join-Path $repoU '.agents/kit.profile.json'), '{ "docs": { "docs": "docs" } }')
            foreach ($f in 'docs/a.md', 'tools/x.ps1', 'skills/s/SKILL.md', 'bin/keep', 'bin/gone') { [System.IO.File]::WriteAllText((Join-Path $repoU $f), "# x`n") }
            git -C $repoU add -A 2>$null
            git -C $repoU -c user.name=t -c user.email=t@t commit -q -m init 2>$null
            git -C $repoU rm -q bin/gone 2>$null
            git -C $repoU -c user.name=t -c user.email=t@t commit -q -m gone 2>$null
            # Файли під ігнорованим шаблоном, додані `add -f` і видалені комітом: колись tracked, тож битий
            # навіть під правилом .gitignore — з розширенням і без.
            [System.IO.File]::WriteAllText((Join-Path $repoU '.gitignore'), "docs/old*`n")
            foreach ($f in 'docs/old.log', 'docs/oldnoext') { [System.IO.File]::WriteAllText((Join-Path $repoU $f), "x`n") }
            git -C $repoU add -f docs/old.log docs/oldnoext 2>$null
            git -C $repoU -c user.name=t -c user.email=t@t commit -q -m old 2>$null
            git -C $repoU rm -q docs/old.log docs/oldnoext 2>$null
            git -C $repoU -c user.name=t -c user.email=t@t commit -q -m old-gone 2>$null

            function script:Invoke-AnchorsOn {
                param([string]$Doc, [string]$Ignore = '')
                [System.IO.File]::WriteAllText((Join-Path $repoU 'docs/a.md'), $Doc)
                [System.IO.File]::WriteAllText((Join-Path $repoU '.gitignore'), $Ignore)
                Push-Location $repoU
                try {
                    $out = & pwsh -NoProfile -File (Join-Path $kitRootU 'tools/kit.ps1') doc anchors 2>&1 | ForEach-Object { [string]$_ }
                    [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
                } finally { Pop-Location }
            }
        }

        It 'К1, К2, К5, К6, К7 — кожен свій рядок «немає шляху»; К3, К4 — у списку «не перевірено» з ліком' {
            $doc = "# A`n`n" + (@(
                    '`docs/nope.md` К1'
                    '`tools/nope.ps1` К2'
                    '`tools/list` К3'
                    '`docs/203-spec-fixes` К4'
                    '[x](docs/nope) К5'
                    '`skills/nope/` К6'
                    '`bin/gone` К7'
                ) -join "`n") + "`n"
            $r = Invoke-AnchorsOn -Doc $doc
            $r.Code | Should -Be 1 -Because $r.Out
            # Інваріанти 1, 2, 5: код зведений на весь прогін, тож рядок звіту — для кожного контролю окремо.
            foreach ($c in @(@(3, 'docs/nope.md'), @(4, 'tools/nope.ps1'), @(7, 'docs/nope'), @(8, 'skills/nope/'), @(9, 'bin/gone'))) {
                $r.Out | Should -Match ('(?m)^- docs/a\.md:' + $c[0] + ': немає шляху `' + [regex]::Escape($c[1]) + '`$') -Because $r.Out
            }
            foreach ($c in @(@(5, 'tools/list'), @(6, 'docs/203-spec-fixes'))) {
                $r.Out | Should -Match ('(?m)^  \? docs/a\.md:' + $c[0] + ': `' + [regex]::Escape($c[1]) + '`$') -Because $r.Out
                $r.Out | Should -Not -Match ('(?m)^- .*' + [regex]::Escape($c[1]))
            }
            $r.Out | Should -Match 'не перевірено: 2' -Because $r.Out
        }

        It 'К3 сам — код 0, але рядок «не перевірено» з токеном і ненульовий лік (не зникає мовчки)' {
            $r = Invoke-AnchorsOn -Doc "# A`n`n``tools/list`` К3`n"
            $r.Code | Should -Be 0 -Because $r.Out
            $r.Out | Should -Match '(?m)^  \? docs/a\.md:3: `tools/list`$' -Because $r.Out
            $r.Out | Should -Match 'не схоже на шлях файла — не перевірено: 1'
            $r.Out | Should -Match 'doc anchors: ok \(.*не перевірено 1\)'
        }

        It 'ігнорований шлях — пропуск лише за правилом .gitignore; той самий шлях без правила — битий' {
            $doc = "# A`n`n``docs/local.md`` і [l](docs/local.md)`n"
            $ignored = Invoke-AnchorsOn -Doc $doc -Ignore "docs/local.md`n"
            $ignored.Code | Should -Be 0 -Because $ignored.Out
            $plain = Invoke-AnchorsOn -Doc $doc
            $plain.Code | Should -Be 1 -Because $plain.Out
            $plain.Out | Should -Match '(?m)^- docs/a\.md:3: немає шляху `docs/local\.md`$'
        }

        It 'відносний лінк не на .md: ігнорована ціль — пропуск лише за правилом .gitignore, без правила — битий' {
            $doc = "# A`n`n[i](../local.png)`n"
            $ignored = Invoke-AnchorsOn -Doc $doc -Ignore "local.png`n"
            $ignored.Code | Should -Be 0 -Because $ignored.Out
            $plain = Invoke-AnchorsOn -Doc $doc
            $plain.Code | Should -Be 1 -Because $plain.Out
            $plain.Out | Should -Match '(?m)^- docs/a\.md:3: немає цілі посилання `\.\./local\.png`$'
        }

        It 'колись tracked під ігнорованим шаблоном і видалений — битий попри .gitignore (беквоти з розширенням і без, відносний лінк)' {
            $doc = "# A`n`n``docs/old.log```n``docs/oldnoext```n[o](old.log)`n"
            $r = Invoke-AnchorsOn -Doc $doc -Ignore "docs/old*`n"
            $r.Code | Should -Be 1 -Because $r.Out
            $r.Out | Should -Match '(?m)^- docs/a\.md:3: немає шляху `docs/old\.log`$' -Because $r.Out
            $r.Out | Should -Match '(?m)^- docs/a\.md:4: немає шляху `docs/oldnoext`$' -Because $r.Out
            $r.Out | Should -Match '(?m)^- docs/a\.md:5: немає цілі посилання `old\.log`$' -Because $r.Out
        }

        It 'колись tracked і видалений шлях із суфіксом :N — так само битий, як без суфікса' {
            $dir = Join-Path $repoU 'docs/olddir'
            New-Item -ItemType Directory -Path $dir -Force | Out-Null
            [System.IO.File]::WriteAllText((Join-Path $dir 'f.txt'), "x`n")
            [System.IO.File]::WriteAllText((Join-Path $repoU 'bin/gone'), "x`n")
            git -C $repoU add -f bin/gone docs/olddir/f.txt 2>$null
            git -C $repoU -c user.name=t -c user.email=t@t commit -q -m olddir 2>$null
            git -C $repoU rm -q bin/gone docs/olddir/f.txt 2>$null
            git -C $repoU -c user.name=t -c user.email=t@t commit -q -m olddir-gone 2>$null
            $doc = "# A`n`n``bin/gone:12```n``docs/olddir/f.txt:3```n"
            $r = Invoke-AnchorsOn -Doc $doc -Ignore "docs/olddir/`n"
            $r.Code | Should -Be 1 -Because $r.Out
            $r.Out | Should -Match '(?m)^- docs/a\.md:3: немає шляху `bin/gone:12`$' -Because $r.Out
            $r.Out | Should -Match '(?m)^- docs/a\.md:4: немає шляху `docs/olddir/f\.txt:3`$' -Because $r.Out
        }
    }

    Context 'refs і history: мітки спеки й блоку (#70)' {
        BeforeAll {
            $kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit-labels')
            $script:kitRootL = Split-Path (Split-Path $kit -Parent) -Parent
            $script:repoL = Join-Path $TestDrive 'repo-labels'
            foreach ($d in 'docs/specs', 'src', '.agents') { New-Item -ItemType Directory -Path (Join-Path $repoL $d) -Force | Out-Null }
            git -C $repoL init -q 2>$null
            [System.IO.File]::WriteAllText((Join-Path $repoL '.agents/kit.profile.json'), '{ "docs": { "docs": "docs" } }')
            [System.IO.File]::WriteAllText((Join-Path $repoL 'docs/specs/2026-09-17-x.md'), "# Спека`n")
            # Файл із міткою дати — без `](`: інакше префільтр refs пропустив би його не через мітку.
            [System.IO.File]::WriteAllText((Join-Path $repoL 'docs/notes.md'), "# N`n`nдив. спека 2026-09-17 §4`nа також спека kit 2026-09-17 §4.4`nчужа спека 2026-10-01 §4`nспека a b 2026-09-17`nСпека 2026-09-17 §4`n")
            [System.IO.File]::WriteAllText((Join-Path $repoL 'src/a.ps1'), (@(
                        '# B3 Task 1 тут'
                        '# див. блок B5'
                        '# рішення 3 плану B3'
                        '# сесії C2'
                        '// KD-4: тимчасово'
                        '# B3: обхід'
                        '# нічого цікавого'
                    ) -join "`n") + "`n")

            function script:Invoke-KitDocL {
                param([string[]]$DocArgs)
                Push-Location $repoL
                try {
                    $out = & pwsh -NoProfile -File (Join-Path $kitRootL 'tools/kit.ps1') doc @DocArgs 2>&1 | ForEach-Object { [string]$_ }
                    [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($out -join "`n") }
                } finally { Pop-Location }
            }
        }

        It 'refs: «спека ДАТА» і «спека kit ДАТА» дають label; чужа дата й два слова між — ні' {
            $r = Invoke-KitDocL -DocArgs @('refs', 'docs/specs/2026-09-17-x.md')
            $r.Out | Should -Match '(?m)^  docs/notes\.md:3 \[doc, label\] ' -Because $r.Out
            $r.Out | Should -Match '(?m)^  docs/notes\.md:4 \[doc, label\] ' -Because $r.Out
            $r.Out | Should -Not -Match 'notes\.md:5' -Because $r.Out
            $r.Out | Should -Not -Match 'notes\.md:6' -Because $r.Out
            $r.Out | Should -Match '(?m)^  docs/notes\.md:7 \[doc, label\] ' -Because $r.Out
            $r.Out | Should -Match 'посилань: 3' -Because $r.Out
        }

        It 'history -Code: блок, рішення, сесія й «БЛОК Task N» ловляться без -Only' {
            $r = Invoke-KitDocL -DocArgs @('history', '-Code')
            foreach ($n in 1, 2, 3, 4) { $r.Out | Should -Match "(?m)^src/a\.ps1:$n \[" -Because $r.Out }
            $r.Out | Should -Match '(?m)^src/a\.ps1:2 \[block\]' -Because $r.Out
            $r.Out | Should -Match '(?m)^src/a\.ps1:3 \[.*decision' -Because $r.Out
            $r.Out | Should -Match '(?m)^src/a\.ps1:4 \[session\]' -Because $r.Out
            $r.Out | Should -Not -Match 'a\.ps1:7' -Because $r.Out
        }

        It 'history -Code -Only ''B3,KD-'': кома — альтернатива, збіг -Only сам мітка (KD-4 і голий B3)' {
            $r = Invoke-KitDocL -DocArgs @('history', '-Code', '-Only', 'B3,KD-')
            $r.Out | Should -Match '(?m)^src/a\.ps1:1 \[task\]' -Because $r.Out
            $r.Out | Should -Match '(?m)^src/a\.ps1:5 \[only\]' -Because $r.Out
            $r.Out | Should -Match '(?m)^src/a\.ps1:6 \[only\]' -Because $r.Out
            $r.Out | Should -Not -Match 'a\.ps1:2 ' -Because $r.Out
            $q = Invoke-KitDocL -DocArgs @('history', '-Code', '-Only', 'B{1,2}3')
            $q.Out | Should -Match '(?m)^src/a.ps1:6 ' -Because 'кома всередині {…} лишається квантифікатором'
        }

        It 'порожні елементи переліку не збігаються з усім: -Only ''B3,'' ≡ ''B3'', -Ignore ''B3,'' не ховає все' {
            $base = Invoke-KitDocL -DocArgs @('history', '-Code', '-Only', 'B3')
            $trail = Invoke-KitDocL -DocArgs @('history', '-Code', '-Only', 'B3,')
            $trail.Out | Should -BeExactly $base.Out
            $trail.Out | Should -Not -Match 'a\.ps1:7' -Because $trail.Out
            $ign = Invoke-KitDocL -DocArgs @('history', '-Code', '-Ignore', 'B3,')
            $ign.Out | Should -Match '(?m)^src/a\.ps1:2 ' -Because $ign.Out
            $ign.Out | Should -Not -Match '(?m)^src/a\.ps1:1 ' -Because $ign.Out
            $ign2 = Invoke-KitDocL -DocArgs @('history', '-Code', '-Ignore', 'B5,KD-')
            $ign2.Out | Should -Not -Match '(?m)^src/a\.ps1:2 ' -Because $ign2.Out
            $ign2.Out | Should -Match '(?m)^src/a\.ps1:1 ' -Because $ign2.Out
            $none = Invoke-KitDocL -DocArgs @('history', '-Code', '-Only', ',,')
            $none.Code | Should -Be 2 -Because $none.Out
        }

        It 'розбір переліку: клас [a,b] і \, лишаються, a,,b — дві альтернативи' {
            $m = {
                param($pat, $text)
                & (Get-Module KitDoc) { param($p, $t) (New-DocUserRegex -Pattern $p -Flag '-Only').IsMatch($t) } $pat $text
            }
            & $m 'Z9[,;]Q1' 'Z9,Q1' | Should -BeTrue -Because 'кома в класі — літерал'
            & $m 'Z9[,;]Q1' 'Z9Q1' | Should -BeFalse
            & $m 'Z9\,Q1' 'Z9,Q1' | Should -BeTrue -Because 'екранована кома — літерал'
            & $m 'Z9\,Q1' 'Z9Q1' | Should -BeFalse
            & $m 'B5,,KD-' 'KD-4' | Should -BeTrue
            & $m 'B5,,KD-' 'нічого' | Should -BeFalse -Because 'порожня альтернатива не збігається з усім'
        }

        It 'пробіли навколо елементів: ''B3, KD-'' знаходить KD-4 на початку рядка, ''B3, '' і '' , '' — без хибних збігів, шаблон без коми дослівний' {
            $m = {
                param($pat, $text)
                & (Get-Module KitDoc) { param($p, $t) (New-DocUserRegex -Pattern $p -Flag '-Only').IsMatch($t) } $pat $text
            }
            & $m 'B3, KD-' 'KD-4: x' | Should -BeTrue -Because 'провідний пробіл елемента обрізається'
            & $m 'B3, ' 'без збігу' | Should -BeFalse -Because 'елемент із самих пробілів відкидається'
            & $m 'B3 Task' 'B3 Task 1' | Should -BeTrue
            & $m 'B3 Task' 'B3Task' | Should -BeFalse -Because 'без коми пробіл у шаблоні значущий'
            $r = Invoke-KitDocL -DocArgs @('history', '-Code', '-Only', 'B3, KD-')
            $r.Out | Should -Match '(?m)^src/a\.ps1:5 \[only\]' -Because $r.Out
            $ign = Invoke-KitDocL -DocArgs @('history', '-Code', '-Ignore', 'B3, ')
            $ign.Out | Should -Match '(?m)^src/a\.ps1:2 ' -Because 'пробіл-елемент не ховає рядки з пробілом'
            $none = Invoke-KitDocL -DocArgs @('history', '-Code', '-Only', ' , ')
            $none.Code | Should -Be 2 -Because $none.Out
        }
    }

    It 'anchors: збій git (репозиторій без жодного коміту) — шлях без розширення битий, а не «не перевірено»' {
        $kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit-nocommit')
        $kitRoot = Split-Path (Split-Path $kit -Parent) -Parent
        $repo = Join-Path $TestDrive 'repo-nocommit'
        foreach ($d in 'docs', 'tools', '.agents') { New-Item -ItemType Directory -Path (Join-Path $repo $d) -Force | Out-Null }
        git -C $repo init -q 2>$null
        [System.IO.File]::WriteAllText((Join-Path $repo '.agents/kit.profile.json'), '{ "docs": { "docs": "docs" } }')
        [System.IO.File]::WriteAllText((Join-Path $repo 'tools/x.ps1'), "x`n")
        [System.IO.File]::WriteAllText((Join-Path $repo 'docs/a.md'), "# A`n`n``tools/list```n")
        # Контроль умови: у репо без комітів `git log` справді завершується кодом ≠ 0.
        git -C $repo log -1 --format=%H 2>$null | Out-Null
        $LASTEXITCODE | Should -Not -Be 0
        Push-Location $repo
        try {
            $out = & pwsh -NoProfile -File (Join-Path $kitRoot 'tools/kit.ps1') doc anchors 2>&1 | ForEach-Object { [string]$_ }
            $code = $LASTEXITCODE
        } finally { Pop-Location }
        $text = $out -join "`n"
        $code | Should -Be 1 -Because $text
        $text | Should -Match '(?m)^- docs/a\.md:3: немає шляху `tools/list`$'
    }
}
