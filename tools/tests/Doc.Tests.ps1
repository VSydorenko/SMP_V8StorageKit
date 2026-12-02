#Requires -Version 7
# doc (перенесено з agent-kit 0.9.1, урізано за ADR-0027 п. 2): запобіжники читання за розділом на lib-модулі
# прямим Import-Module; прибрані підкоманди відхиляються.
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

    It 'прибрані підкоманди (anchors, refs, history, debt, lint) — помилка виклику, код 2' {
        $root = Join-Path $TestDrive 'doc-gone'
        New-Item -ItemType Directory -Path $root -Force | Out-Null
        foreach ($sub in 'anchors', 'refs', 'history', 'debt', 'lint') {
            $r = Invoke-DocCommand -Positional @($sub) -RepoRoot $root -WorkDir $root
            $r.Code | Should -Be 2 -Because $sub
        }
    }
}
