#Requires -Version 7
# doc (перенесено з agent-kit 0.9.1, урізано за ADR-0027 п. 2, на Rust за п. 3): запобіжники читання за розділом
# чорною скринькою через bin/kit.exe копії kit (фальшивий pwsh у PATH); прибрані підкоманди відхиляються.
Describe 'doc — запобіжники' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')
        # doc читає профіль checkout-а: тека мусить бути git-репозиторієм.
        $script:Repo = Join-Path $TestDrive 'repo'
        New-Item -ItemType Directory -Path $script:Repo -Force | Out-Null
        git -C $script:Repo init -q 2>$null
        function script:Invoke-Doc {
            param([string[]]$Arguments)
            Invoke-KitExeProcess -Kit $script:Kit -WorkDir $script:Repo -Command 'doc' -Arguments $Arguments
        }
    }

    It '§6.4 і 6.4 знаходять розділ «6.4 …», але не «6.40 …» і не «6.4.1 …»' {
        $file = Join-Path $script:Repo 'spec.md'
        [System.IO.File]::WriteAllText($file, "# Спека`n## 6.4 Перший`nтекст`n## 6.40 Другий`nтекст`n### 6.4.1 Третій`nтекст`n")
        foreach ($query in '§6.4', '6.4') {
            $r = Invoke-Doc @('spec.md', $query)
            $r.ExitCode | Should -Be 0 -Because "запит $query має мати єдиний збіг"
            # Розділ 6.4 — рядки 2–3; 6.40 починається з 4-го і до тіла не входить.
            $r.Out[0] | Should -BeLike 'spec.md:2-3 *'
            # Без рядка next: — той легально називає 6.40 як наступний розділ.
            (($r.Out | Select-Object -SkipLast 1) -join "`n") | Should -Not -Match '6\.40'
        }
    }

    It '`# коментар` усередині фенса ``` і ~~~ (з ``` усередині) не є заголовком' {
        $file = Join-Path $script:Repo 'fence.md'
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
        $r = Invoke-Doc @('fence.md')
        $r.ExitCode | Should -Be 0
        $toc = $r.Out -join "`n"
        $toc | Should -Not -Match 'коментар'
        $toc | Should -Match 'Справжній'
        $toc | Should -Match 'Після'
    }

    It 'прибрані підкоманди (anchors, refs, history, debt, lint) — помилка виклику, код 2' {
        foreach ($sub in 'anchors', 'refs', 'history', 'debt', 'lint') {
            $r = Invoke-Doc @($sub)
            $r.ExitCode | Should -Be 2 -Because $sub
            $r.Err[0] | Should -BeLike 'doc: ERROR *'
        }
    }
}
