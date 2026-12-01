#Requires -Version 7
Describe 'kit check — інваріанти репозиторію-споживача' {
    BeforeAll { . (Join-Path $PSScriptRoot 'fixtures/CheckSetup.ps1') }

    It 'truth: vendor без правила в .gitignore — код 1 (git check-ignore)' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'no-ignore') -WithHooks -WithGitattributes
        $r = Invoke-Check -Repo $repo
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*Alpha_SMB/cf/src*.gitignore*'
    }

    It 'дерево платформи без -text — код 1 (git check-attr)' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'no-text') -WithHooks -WithGitignore
        $r = Invoke-Check -Repo $repo
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*Alpha_SMB/cfe/src*-text*'
    }

    It 'дерево, яке має бути в git, помилково гітігноровано — код 1' {
        $repo = New-GoodRepo 'over-ignored'
        Add-Content -LiteralPath (Join-Path $repo '.gitignore') -Encoding UTF8 -Value 'Alpha_SMB/cfe/src/**'
        $r = Invoke-Check -Repo $repo
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*Alpha_SMB/cfe/src*.gitignore*'
    }

    It 'vendor-дерево закомічене всупереч .gitignore (git add -f) — код 1, факт відстеження' {
        # Правило в .gitignore є (WithGitignore), тому питання "правил" мовчить — тут
        # інша перевірка: факт. Файл додано силою (git add -f), так само, як хтось міг би
        # це зробити руками попри правило.
        $repo = New-GoodRepo 'vendor-tracked'
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cf/src/Configuration.xml') -Encoding UTF8 -NoNewline `
            -Value (New-KitFakeConfigurationXml -Name 'base')
        git -C $repo add -f -- Alpha_SMB/cf/src/Configuration.xml
        git -C $repo commit -qm 'фікстура: vendor закомічено силою попри .gitignore'
        $r = Invoke-Check -Repo $repo
        $r.ExitCode | Should -Be 1
        # '*Alpha_SMB/cf/src*' сам собою не діагностичний: цей шлях є і в повідомленні
        # перевірки "правил" (не гітігноровано), і в повідомленні перевірки "факту"
        # (відстежується). '*git rm -r --cached*' звужує саме до другої — тієї, яку цей
        # тест і має перевіряти.
        $r.Output | Should -BeLike '*git rm -r --cached*'
    }

    # Артефакти збірки (*.epf/*.erf/*.cfe/*.cf) у git не лежать — рішення
    # користувача 2026-09-10. Живий приклад, який фіксує цей інваріант: SMP_BankExchange мав
    # epf/dist/*.epf ЗАКОМІЧЕНИМ під воркспейсом, а templates/gitignore слова dist не знав.
    It 'закомічений .epf під воркспейсом (поза workPath) — warn build-artifacts, код 0' {
        $repo = New-GoodRepo 'build-artifacts-committed'
        New-Item -ItemType Directory -Force -Path (Join-Path $repo 'Alpha_SMB/epf/dist') | Out-Null
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/epf/dist/Foo.epf') -Value 'fake epf' -Encoding UTF8
        # -f: dist/ у templates/gitignore є саме тому, що в СТАРІЙ формі
        # цього правила не було — фікстура тут відтворює вже закомічений спадок, а не нове
        # порушення; без -f git мовчки пропустив би файл, і тест нічого не перевіряв би.
        git -C $repo add -f -- Alpha_SMB/epf/dist/Foo.epf
        git -C $repo commit -qm 'фікстура: .epf закомічено поза workPath (спадок форми до 1.0)'
        $r = Invoke-Check -Repo $repo
        # warn, НЕ error: error завалив би перехід репозиторію за законний стан
        # форми 0.6.0 — код лишається 0.
        $r.ExitCode | Should -Be 0
        $r.Output | Should -BeLike '*[!]*артефакти збірки*Foo.epf*'
        $r.Output | Should -BeLike '*git rm --cached*'
        $r.Output | Should -BeLike '*тека Alpha_SMB/build/ воркспейсу*'
    }

    # Другий тест не декоративний: він відрізняє інваріант «артефакт НЕ В GIT» від
    # «файла з таким розширенням НІДЕ немає» — це різні речі. Файл тут ТАКОЖ закомічений (git
    # ls-files його бачить), просто лежить під <воркспейс>/workPath/ (аудит приймає всю цю теку), куди пише make Уніки.
    It 'той самий файл, закомічений УСЕРЕДИНІ build/artifacts/ — check мовчить про build-artifacts' {
        $repo = New-GoodRepo 'build-artifacts-in-place'
        New-Item -ItemType Directory -Force -Path (Join-Path $repo 'Alpha_SMB/build/artifacts') | Out-Null
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/build/artifacts/Foo.epf') -Value 'fake epf' -Encoding UTF8
        # -f: build/ гітігноровано шаблоном (templates/gitignore) — тут навмисно закомічений
        # виняток, щоб довести, що саме ФАКТ перебування під workPath/artifacts, а не сама
        # відсутність файлу, гасить попередження.
        git -C $repo add -f -- Alpha_SMB/build/artifacts/Foo.epf
        git -C $repo commit -qm 'фікстура: .epf закомічено під workPath/artifacts'
        $r = Invoke-Check -Repo $repo
        $r.ExitCode | Should -Be 0
        # '*артефакти збірки*' — текст самого повідомлення (людський вивід); тег знахідки
        # 'build-artifacts' у Write-Host не друкується (лише Message), і збігся б із назвою
        # теки фікстури нижче — тому саме ця фраза, а не тег.
        $r.Output | Should -Not -BeLike '*артефакти збірки*'
    }

    # #134: workPath в «іншій» формі запису (`./build`) — той самий префікс, що `build`; порівняння без побуквеної
    # звірки сирих рядків.
    It 'workPath: ./build — .epf під build/ мовчить, .epf поза build/ дає warn' {
        $repo = New-GoodRepo 'build-artifacts-dotslash'
        $yaml = Join-Path $repo 'Alpha_SMB/v8project.yaml'
        (Get-Content -LiteralPath $yaml -Raw).Replace("workPath: 'build'", "workPath: './build'") |
            Set-Content -LiteralPath $yaml -Encoding UTF8 -NoNewline
        New-Item -ItemType Directory -Force -Path (Join-Path $repo 'Alpha_SMB/build/artifacts') | Out-Null
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/build/artifacts/Foo.epf') -Value 'fake epf' -Encoding UTF8
        git -C $repo add -f -- Alpha_SMB/build/artifacts/Foo.epf Alpha_SMB/v8project.yaml
        git -C $repo commit -qm 'фікстура: workPath ./build, .epf під ним'
        (Invoke-Check -Repo $repo).Output | Should -Not -BeLike '*артефакти збірки*'

        New-Item -ItemType Directory -Force -Path (Join-Path $repo 'Alpha_SMB/epf/dist') | Out-Null
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/epf/dist/Bar.epf') -Value 'fake epf' -Encoding UTF8
        git -C $repo add -f -- Alpha_SMB/epf/dist/Bar.epf
        git -C $repo commit -qm 'фікстура: .epf поза workPath'
        (Invoke-Check -Repo $repo).Output | Should -BeLike '*[!]*артефакти збірки*Bar.epf*'
    }

    It 'workPath: .. — build-artifacts «не перевірено», не прийняти все' {
        $repo = New-GoodRepo 'build-artifacts-workpath-up'
        $yaml = Join-Path $repo 'Alpha_SMB/v8project.yaml'
        (Get-Content -LiteralPath $yaml -Raw).Replace("workPath: 'build'", "workPath: '..'") |
            Set-Content -LiteralPath $yaml -Encoding UTF8 -NoNewline
        New-Item -ItemType Directory -Force -Path (Join-Path $repo 'Alpha_SMB/epf/dist') | Out-Null
        Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/epf/dist/Bar.epf') -Value 'fake epf' -Encoding UTF8
        git -C $repo add -f -- Alpha_SMB/epf/dist/Bar.epf Alpha_SMB/v8project.yaml
        git -C $repo commit -qm 'фікстура: workPath ..'
        $r = Invoke-Check -Repo $repo
        $r.Output | Should -BeLike '*не перевірено*артефакти збірки в git*workPath*'
    }

    # #134 п. 2: vendor `path: ..` — дерево це корінь репозиторію; страж відстеження мовчав, бо порожній
    # нормалізований шлях не збігався ні з чим.
    It 'vendor path: .. — відстежуваний файл кореня дає знахідку відстеження' {
        $ws = [ordered]@{ 'Alpha_SMB' = @{
            Infobase = 'File=build/ib'
            Sets     = @(
                @{ Name = 'base';      Type = 'CONFIGURATION'; Path = '..' }
                @{ Name = 'Alpha_SMB'; Type = 'EXTENSION';     Path = 'cfe/src' }
            ) } }
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'vendor-up') -WithHooks -WithGitattributes -WithGitignore -Workspaces $ws
        Add-Content -LiteralPath (Join-Path $repo '.gitignore') -Encoding UTF8 -Value "`n/Configuration.xml"
        Set-Content -LiteralPath (Join-Path $repo 'Configuration.xml') -Encoding UTF8 -NoNewline `
            -Value (New-KitFakeConfigurationXml -Name 'base')
        git -C $repo add -f -- Configuration.xml
        git -C $repo commit -qm 'фікстура: файл кореня закомічено силою'
        $r = Invoke-Check -Repo $repo
        $r.Output | Should -BeLike '*git rm -r --cached*'
    }

    It 'немонотонна гілка storage/X — код 1; лінійна з кореневим комітом — 0' {
        $repo = New-GoodRepo 'branch'
        foreach ($v in 5, 9) {
            Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' -FileName "v$v.xml" `
                -Trailers @('Storage-Source: Alpha_SMB', "Storage-Version: $v")
        }
        (Invoke-Check -Repo $repo).ExitCode | Should -Be 0

        Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' -FileName 'v7.xml' `
            -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 7')
        $r = Invoke-Check -Repo $repo
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*storage/Alpha_SMB*9*7*'
    }

    It 'core.hooksPath не встановлено — код 1' {
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'no-hooks') -WithGitattributes -WithGitignore
        $r = Invoke-Check -Repo $repo
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*core.hooksPath*'
    }

    It 'старий проєктний хук старту сесії (1.6.0 переніс хук у плагін): без нього check мовчить; із ним — [!] із обома шляхами, код 0' {
        $repo = New-GoodRepo 'session-hook'
        $r = Invoke-Check -Repo $repo
        $r.ExitCode | Should -Be 0
        $r.Output | Should -Not -BeLike '*session-start.ps1*'    # контроль: без старого хука знахідки немає

        New-Item -ItemType Directory -Path (Join-Path $repo '.claude/hooks') -Force | Out-Null
        Set-Content -LiteralPath (Join-Path $repo '.claude/hooks/session-start.ps1') -Value '# старий шим'
        Set-Content -LiteralPath (Join-Path $repo '.claude/settings.json') -Encoding UTF8 `
            -Value '{ "hooks": { "SessionStart": [ { "hooks": [ { "type": "command", "command": "pwsh -NoProfile -File .claude/hooks/session-start.ps1" } ] } ] } }'
        $r = Invoke-Check -Repo $repo
        $r.ExitCode | Should -Be 0
        $r.Output | Should -BeLike '*[!]*хук старту сесії: .claude/settings.json (hooks.SessionStart*); .claude/hooks/session-start.ps1. Тепер*'
    }

    # План B1, інваріант 4: похідний набір (truth: derived) іде гілкою стража vendor, а не стражів дерев у git.
    Context 'похідний набір (truth: derived)' {
        BeforeAll {
            function script:New-DerivedRepo([string]$Name) {
                $repo = New-GoodRepo $Name
                Add-Content -LiteralPath (Join-Path $repo 'v8storagekit.yaml') -Encoding UTF8 -Value '      Gen: { truth: derived }'
                Add-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/v8project.yaml') -Encoding UTF8 `
                    -Value (@('  - name: Gen', '    type: EXTENSION', "    path: 'cfe/gen'") -join "`n")
                # Дерево будує проєкт: на диску, не в git.
                New-Item -ItemType Directory -Force -Path (Join-Path $repo 'Alpha_SMB/cfe/gen') | Out-Null
                Set-Content -LiteralPath (Join-Path $repo 'Alpha_SMB/cfe/gen/Configuration.xml') -Encoding UTF8 -NoNewline -Value (New-KitFakeConfigurationXml -Name 'Інше')
                $repo
            }
        }

        It 'дерево з рядком .gitignore — жодної знахідки gitignore/gitattributes, без «має потрапляти в git» і -text; набір заявлений' {
            $repo = New-DerivedRepo 'derived-ignored'
            Add-Content -LiteralPath (Join-Path $repo '.gitignore') -Encoding UTF8 -Value 'Alpha_SMB/cfe/gen/**'
            $r = Invoke-Check -Repo $repo
            # Ствердне: маніфест із truth: derived розібрано, похідний набір у зведенні.
            $r.Output | Should -Match 'джерел у перевірці \d+ \([^)]*derived: 1'
            $r.ExitCode | Should -Be 0 -Because $r.Output
            $r.Output | Should -Not -BeLike '*Alpha_SMB/Gen:*'
            $r.Output | Should -Not -BeLike '*cfe/gen/** -text*'
            $r.Output | Should -Not -BeLike '*має потрапляти в git*'
            $r.Output | Should -Not -BeLike "*source-set 'Gen'*немає в маніфесті*"
        }

        It 'дерево без рядка .gitignore — текст стража vendor з truth: derived, код 1' {
            $repo = New-DerivedRepo 'derived-not-ignored'
            $r = Invoke-Check -Repo $repo
            $r.ExitCode | Should -Be 1 -Because $r.Output
            $r.Output | Should -Match ([regex]::Escape("[-] Alpha_SMB/Gen: 'Alpha_SMB/cfe/gen' не гітігноровано (truth: derived) — похідне дерево (його будує проєкт) потрапило б у git."))
            $r.Output | Should -Not -BeLike '*має потрапляти в git*'
        }
    }

    It 'той самий ключ truth: storage у двох воркспейсах — код 1' {
        $two = [ordered]@{
            'A' = @{ Infobase = 'File=build/ib'; Sets = @(@{ Name = 'Shared'; Type = 'EXTENSION'; Path = 'cfe/src' }) }
            'B' = @{ Infobase = 'File=build/ib'; Sets = @(@{ Name = 'Shared'; Type = 'EXTENSION'; Path = 'cfe/src' }) }
        }
        $repo = New-KitFakeRepo -Root (Join-Path $TestDrive 'dup-keys') -Workspaces $two -WithHooks -WithGitattributes -WithGitignore
        $r = Invoke-Check -Repo $repo
        $r.ExitCode | Should -Be 1
        $r.Output | Should -BeLike '*Shared*A*B*'
    }
}
