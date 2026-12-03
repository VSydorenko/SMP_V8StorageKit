#Requires -Version 7
# codex-audit — чорна скринька: `bin/kit.exe codex-audit` підпроцесом, Codex — фальшивий codex.exe (поле профілю
# codex.bin). Фальшивий Codex друкує події JSONL із файла сценарію й пише звіт у шлях після -o; запис своїх
# аргументів, stdin, теки запуску й pid — для перевірки того, що саме команда йому передала.
#
# Головний контракт: аудит зелений лише з доказом читання репозиторію в подіях. Codex виходить кодом 0 і тоді,
# коли пісочниця не дала прочитати жодного файла (виміряно на Windows без windows.sandbox: «blocked by policy»,
# exit 0, звіт за схемою з вигаданою знахідкою). Кожен клас коду 3 з usage команди має свій тест.
Describe 'codex-audit — зелений лише з доказом читання' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $kit = Copy-KitTools -Root (Join-Path $TestDrive 'plugin')
        $script:Exe = Get-KitExe -Kit $kit
        # Фальшивий pwsh.exe першим у PATH лишає маркер: команда, що запустила PowerShell, валить виклик.
        $script:FakePwsh = Get-KitFakePwsh -Kit $kit
        $script:Repo = Join-Path $TestDrive 'repo'
        $script:Scn = Join-Path $TestDrive 'scn'
        $script:Tmp = Join-Path $TestDrive 'tmp'
        New-Item -ItemType Directory -Path (Join-Path $script:Repo '.agents'), $script:Scn, $script:Tmp -Force | Out-Null
        & git -C $script:Repo init -q -b main 2>&1 | Out-Null
        & git -C $script:Repo config user.email 'test@example.invalid'
        & git -C $script:Repo config user.name 'Test Bot'
        & git -C $script:Repo config commit.gpgsign false
        Set-Content -LiteralPath (Join-Path $script:Repo 'note.txt') -Value 'MARKER' -Encoding utf8NoBOM
        & git -C $script:Repo add note.txt
        & git -C $script:Repo commit -q -m 'seed' 2>&1 | Out-Null
        # Незакомічений файл: у замороженій копії HEAD його немає.
        Set-Content -LiteralPath (Join-Path $script:Repo 'draft.txt') -Value 'UNCOMMITTED' -Encoding utf8NoBOM
        Set-Content -LiteralPath (Join-Path $script:Repo 'q.md') -Value 'Read note.txt.' -Encoding utf8NoBOM
        Set-Content -LiteralPath (Join-Path $script:Repo 'doc.md') -Value 'EMBED-BODY ```inner``` end' -Encoding utf8NoBOM

        # Фальшивий codex.exe — саме .exe: його запускають напряму, як справжній. Керується змінними оточення.
        $fakeDir = Join-Path $TestDrive 'fake-codex'
        New-Item -ItemType Directory -Path $fakeDir -Force | Out-Null
        $script:FakeCodex = Join-Path $fakeDir 'codex.exe'
        $src = Join-Path $fakeDir 'fake-codex.cs'
        Set-Content -LiteralPath $src -Encoding UTF8 -Value @'
using System; using System.IO; using System.Text; using System.Threading; using System.Diagnostics;
class FakeCodex { static int Main(string[] a) {
    var utf8 = new UTF8Encoding(false);
    string stdin = new StreamReader(Console.OpenStandardInput(), utf8).ReadToEnd();
    string v;
    v = Environment.GetEnvironmentVariable("FAKE_CODEX_ARGS");
    if (!string.IsNullOrEmpty(v)) File.WriteAllText(v, string.Join("\n", a) + "\n", utf8);
    v = Environment.GetEnvironmentVariable("FAKE_CODEX_STDIN");
    if (!string.IsNullOrEmpty(v)) File.WriteAllText(v, stdin, utf8);
    v = Environment.GetEnvironmentVariable("FAKE_CODEX_CWD");
    if (!string.IsNullOrEmpty(v)) {
        var cwd = Directory.GetCurrentDirectory();
        var names = new StringBuilder();
        foreach (var f in Directory.GetFileSystemEntries(cwd)) names.Append(Path.GetFileName(f)).Append("\n");
        File.WriteAllText(v, cwd + "\n" + names, utf8);
    }
    v = Environment.GetEnvironmentVariable("FAKE_CODEX_PID");
    if (!string.IsNullOrEmpty(v)) File.WriteAllText(v, Process.GetCurrentProcess().Id.ToString(), utf8);
    if (Environment.GetEnvironmentVariable("FAKE_CODEX_HANG") == "1") Thread.Sleep(600000);
    string report = Environment.GetEnvironmentVariable("FAKE_CODEX_REPORT");
    int o = Array.IndexOf(a, "-o");
    if (!string.IsNullOrEmpty(report) && o >= 0 && o + 1 < a.Length) File.WriteAllBytes(a[o + 1], File.ReadAllBytes(report));
    string events = Environment.GetEnvironmentVariable("FAKE_CODEX_EVENTS");
    if (!string.IsNullOrEmpty(events)) { var b = File.ReadAllBytes(events); var so = Console.OpenStandardOutput(); so.Write(b, 0, b.Length); so.Flush(); }
    string exit = Environment.GetEnvironmentVariable("FAKE_CODEX_EXIT");
    return string.IsNullOrEmpty(exit) ? 0 : int.Parse(exit);
} }
'@
        $csc = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
        $built = & $csc /nologo "/out:$($script:FakeCodex)" $src 2>&1
        if ($LASTEXITCODE -ne 0) { throw "не зібрано фальшивий codex.exe: $($built -join ' ')" }

        $script:ReadCmd = '"C:\Program Files\PowerShell\7\pwsh.exe" -Command ''Get-Content -LiteralPath note.txt'''
        $script:EchoCmd = '"C:\Program Files\PowerShell\7\pwsh.exe" -Command ''Write-Output hello'''
        $script:GoodReport = '{"files_read":["note.txt"],"findings":[]}'

        function script:Invoke-Audit {
            <# Один запуск kit.exe codex-audit у репозиторії-фікстурі; сценарій Codex — параметри. #>
            param(
                [string[]]$Cli = @('-Prompt', 'q.md'),
                [string[]]$Commands = @($script:ReadCmd),
                [AllowNull()][string]$Report = $script:GoodReport,
                [string]$Events,
                [int]$CodexExit = 0,
                [hashtable]$Codex = @{},
                [hashtable]$Env = @{},
                [switch]$NoCodexKey
            )
            $cx = @{ model = 'm'; reasoningEffort = 'low'; bin = $script:FakeCodex }
            foreach ($k in $Codex.Keys) { $cx[$k] = $Codex[$k] }
            $prof = @{ codex = $cx }
            if ($NoCodexKey) { $prof.codex.Remove('model') }
            Set-Content -LiteralPath (Join-Path $script:Repo '.agents/kit.profile.local.json') -Value ($prof | ConvertTo-Json -Depth 4) -Encoding utf8NoBOM
            $evFile = Join-Path $script:Scn 'events.jsonl'
            if ($PSBoundParameters.ContainsKey('Events')) { [System.IO.File]::WriteAllText($evFile, $Events) }
            else {
                $lines = @('{"type":"thread.started"}')
                foreach ($c in $Commands) { $lines += ('{"type":"item.completed","item":{"type":"command_execution","command":' + (ConvertTo-Json $c) + ',"exit_code":0,"status":"completed"}}') }
                $lines += '{"type":"turn.completed"}'
                [System.IO.File]::WriteAllText($evFile, ($lines -join "`n") + "`n")
            }
            $repFile = Join-Path $script:Scn 'report.txt'
            if ($null -ne $Report) { [System.IO.File]::WriteAllText($repFile, $Report) }
            $envNew = @{
                FAKE_CODEX_EVENTS = $evFile; FAKE_CODEX_REPORT = $(if ($null -ne $Report) { $repFile } else { '' })
                FAKE_CODEX_EXIT = "$CodexExit"; XDG_CONFIG_HOME = (Join-Path $TestDrive 'xdg'); TEMP = $script:Tmp; TMP = $script:Tmp
                FAKE_CODEX_ARGS = (Join-Path $script:Scn 'args.txt'); FAKE_CODEX_STDIN = (Join-Path $script:Scn 'stdin.txt')
                FAKE_CODEX_CWD = (Join-Path $script:Scn 'cwd.txt'); FAKE_CODEX_PID = (Join-Path $script:Scn 'pid.txt')
            } + $Env
            $envNew.PATH = "$($script:FakePwsh.Bin)$([IO.Path]::PathSeparator)$env:PATH"
            $envNew.FAKE_PWSH_MARKER = $script:FakePwsh.Marker
            Remove-Item -LiteralPath $script:FakePwsh.Marker -Force -ErrorAction SilentlyContinue
            $saved = @{}
            foreach ($k in $envNew.Keys) { $saved[$k] = [Environment]::GetEnvironmentVariable($k); [Environment]::SetEnvironmentVariable($k, $envNew[$k]) }
            $errFile = Join-Path $script:Scn 'stderr.txt'
            Push-Location $script:Repo
            try {
                [Console]::OutputEncoding = [System.Text.Encoding]::UTF8
                $sw = [Diagnostics.Stopwatch]::StartNew()
                $out = & $script:Exe codex-audit @Cli 2>$errFile
                $code = $LASTEXITCODE
                $sw.Stop()
            } finally {
                Pop-Location
                foreach ($k in $envNew.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
            }
            if (Test-Path -LiteralPath $script:FakePwsh.Marker) { throw "kit.exe codex-audit запустив pwsh: $(Get-Content -LiteralPath $script:FakePwsh.Marker -Raw)" }
            $runRoot = Join-Path $script:Repo '.agents/private/codex'
            $run = if (Test-Path -LiteralPath $runRoot) { Get-ChildItem -LiteralPath $runRoot -Directory | Sort-Object LastWriteTime -Descending | Select-Object -First 1 } else { $null }
            [pscustomobject]@{
                Code = $code; Out = (@($out) -join "`n"); Err = ((Get-Content -LiteralPath $errFile -Raw -Encoding UTF8) ?? '')
                Run = $run; Seconds = $sw.Elapsed.TotalSeconds
                Args = $(if (Test-Path -LiteralPath $envNew.FAKE_CODEX_ARGS) { @(Get-Content -LiteralPath $envNew.FAKE_CODEX_ARGS -Encoding UTF8) } else { @() })
            }
        }
        function script:Get-Status($r) { Get-Content -LiteralPath (Join-Path $r.Run.FullName 'status.json') -Raw | ConvertFrom-Json }
    }

    BeforeEach {
        Remove-Item -LiteralPath (Join-Path $script:Repo '.agents/private') -Recurse -Force -ErrorAction SilentlyContinue
        Remove-Item -Path (Join-Path $script:Scn '*') -Force -ErrorAction SilentlyContinue
        Remove-Item -Path (Join-Path $script:Tmp '*') -Force -ErrorAction SilentlyContinue
    }

    Context 'зелений шлях' {
        It 'команда читає файл дерева (обгортка pwsh) — код 0, підсумок, next, status.json і файли запуску' {
            $r = Invoke-Audit
            $r.Code | Should -Be 0 -Because "$($r.Out)`n$($r.Err)"
            $r.Out | Should -Match 'codex-audit: 0 finding\(s\) \(0 blocker\(s\), 0 major\(s\), 0 minor\(s\)\), 1 file\(s\) read'
            ($r.Out -split "`n")[-1] | Should -Match '^next: '
            $r.Run.Name | Should -Match '^\d{8}-\d{6}-q$'
            foreach ($f in 'prompt.md', 'events.jsonl', 'codex.log', 'report.json', 'status.json') { Join-Path $r.Run.FullName $f | Should -Exist }
            $s = Get-Status $r
            $s.mode | Should -Be 'audit'
            $s.exit | Should -Be 0
            $s.verdict | Should -Match '^0 finding\(s\)'
            $s.report | Should -Be (Join-Path $r.Run.FullName 'report.json')
            (Get-Content -LiteralPath (Join-Path $r.Run.FullName 'codex.log') -TotalCount 1) | Should -Match '^\$ .*codex\.exe exec '
        }

        It 'знахідки рахуються за важкістю' {
            $rep = '{"files_read":["note.txt"],"findings":[{"severity":"BLOCKER","location":"a","defect":"d","evidence":"note.txt:1"},{"severity":"MINOR","location":"b","defect":"d","evidence":"e"},{"severity":"MINOR","location":"c","defect":"d","evidence":"e"}]}'
            $r = Invoke-Audit -Report $rep
            $r.Code | Should -Be 0 -Because $r.Out
            $r.Out | Should -Match '3 finding\(s\) \(1 blocker\(s\), 0 major\(s\), 2 minor\(s\)\), 1 file\(s\) read'
        }

        It 'аргументи Codex: тека запуску, схема, пісочниця, модель, ефорт, windows.sandbox, extraArgs; промпт — через stdin' {
            $r = Invoke-Audit -Codex @{ extraArgs = @('--x', 'y') }
            $r.Code | Should -Be 0 -Because $r.Out
            $a = $r.Args
            $a[0] | Should -Be 'exec'
            foreach ($t in '--ignore-user-config', '--ephemeral', '--json') { $a | Should -Contain $t }
            $a[($a.IndexOf('-m') + 1)] | Should -Be 'm'
            $a | Should -Contain 'model_reasoning_effort="low"'
            $a | Should -Contain 'windows.sandbox="unelevated"'
            $a[($a.IndexOf('-s') + 1)] | Should -Be 'read-only'
            $a | Should -Contain '--x'
            $a[($a.IndexOf('--output-schema') + 1)] | Should -Match 'codex-findings\.schema\.json$'
            $a[($a.IndexOf('-C') + 1)] | Should -Be (Get-Item -LiteralPath $script:Repo).FullName
            $a[($a.IndexOf('-o') + 1)] | Should -Be (Join-Path $r.Run.FullName 'report.json')
            $a | Should -Not -Contain '--skip-git-repo-check'
            $a[-1] | Should -Be '-'
            $stdin = Get-Content -LiteralPath (Join-Path $script:Scn 'stdin.txt') -Raw
            $stdin | Should -Match '^Read note\.txt\.'
            $stdin | Should -Match 'NEVER use web search'
            $stdin | Should -Match 'files_read'
        }

        It '-Embed дописує документ у промпт під огорожею, довшою за огорожі всередині; ім''я запуску — з імені промпту' {
            $r = Invoke-Audit -Cli @('-Prompt', 'q.md', '-Embed', 'doc.md')
            $r.Code | Should -Be 0 -Because $r.Out
            $stdin = Get-Content -LiteralPath (Join-Path $script:Scn 'stdin.txt') -Raw
            $stdin | Should -Match '## Embedded document: doc\.md'
            $stdin | Should -Match '(?m)^````\r?\nEMBED-BODY ```inner``` end\r?\n````'
            $stdin.IndexOf('Embedded document') | Should -BeLessThan $stdin.IndexOf('Audit rules')
        }

        It '-NoRepo з -Embed: читати дерево не треба, порожній files_read — код 0' {
            $r = Invoke-Audit -Cli @('-Prompt', 'q.md', '-Embed', 'doc.md', '-NoRepo') -Commands @($script:EchoCmd) -Report '{"files_read":[],"findings":[]}'
            $r.Code | Should -Be 0 -Because "$($r.Out)`n$($r.Err)"
            $r.Out | Should -Match '0 finding\(s\).*0 file\(s\) read'
        }

        It '-Out задає шлях звіту; status.json і рядок report: називають його' {
            $out = Join-Path $TestDrive 'elsewhere/sub/rep.json'
            $r = Invoke-Audit -Cli @('-Prompt', 'q.md', '-Out', $out)
            $r.Code | Should -Be 0 -Because $r.Out
            $out | Should -Exist
            $r.Out | Should -Match ([regex]::Escape("report: $out"))
            (Get-Status $r).report | Should -Be $out
        }

        It '-Freeze: Codex працює в копії HEAD (без незакоміченого), копія зникає після запуску, доказ читання — у ній' {
            $r = Invoke-Audit -Cli @('-Prompt', 'q.md', '-Freeze')
            $r.Code | Should -Be 0 -Because "$($r.Out)`n$($r.Err)"
            $cwd = @(Get-Content -LiteralPath (Join-Path $script:Scn 'cwd.txt'))
            $cwd[0] | Should -Be (Join-Path $r.Run.FullName 'tree')
            $cwd | Should -Contain 'note.txt'
            $cwd | Should -Not -Contain 'draft.txt'
            $r.Args | Should -Contain '--skip-git-repo-check'
            $r.Args[($r.Args.IndexOf('-C') + 1)] | Should -Be (Join-Path $r.Run.FullName 'tree')
            Join-Path $r.Run.FullName 'tree' | Should -Not -Exist
            Join-Path $r.Run.FullName 'head.zip' | Should -Not -Exist
            Join-Path $script:Repo 'draft.txt' | Should -Exist
        }

        It 'review -Base: події + звіт із [P1] — код 0, підсумок коментарів, аргументи exec review' {
            $r = Invoke-Audit -Cli @('review', '-Base', 'main') -Commands @('git diff main') -Report '[P1] defect at note.txt:1'
            $r.Code | Should -Be 0 -Because "$($r.Out)`n$($r.Err)"
            $r.Out | Should -Match 'codex-audit: review done — P1: 1'
            $r.Run.Name | Should -Match '-review$'
            Join-Path $r.Run.FullName 'report.md' | Should -Exist
            $a = $r.Args
            $a[0] | Should -Be 'exec'; $a[1] | Should -Be 'review'
            $a[($a.IndexOf('--base') + 1)] | Should -Be 'main'
            $a | Should -Contain 'sandbox_mode="read-only"'
            $a | Should -Not -Contain '--output-schema'
            ($a -ccontains '-C') | Should -BeFalse -Because 'у exec review немає -C (регістр значущий: -c — це конфіг)'
            $a[($a.IndexOf('-o') + 1)] | Should -Be (Join-Path $r.Run.FullName 'report.md')
            $a[-1] | Should -Not -Be '-'
            (Get-Status $r).mode | Should -Be 'review'
        }

        It 'review -Commit і -Uncommitted передають свою ціль; без [P] — «no [P] comments»' {
            $c = Invoke-Audit -Cli @('review', '-Commit', 'abc1234') -Commands @('git show abc1234') -Report 'looks fine'
            $c.Code | Should -Be 0 -Because $c.Out
            $c.Out | Should -Match 'review done — no \[P\] comments'
            $c.Args[($c.Args.IndexOf('--commit') + 1)] | Should -Be 'abc1234'
            $u = Invoke-Audit -Cli @('review', '-Uncommitted') -Commands @('git diff') -Report '[P2] a [P2] b [P0] c'
            $u.Code | Should -Be 0 -Because $u.Out
            $u.Args | Should -Contain '--uncommitted'
            $u.Out | Should -Match 'review done — P0: 1, P2: 2'
        }
    }

    Context 'код 3 — не перевірено' {
        It 'turn.completed і звіт за схемою, але жодна команда не читала дерево — не зелений' {
            $r = Invoke-Audit -Commands @($script:EchoCmd)
            $r.Code | Should -Be 3 -Because $r.Out
            $r.Out | Should -Match 'codex-audit: not checked — no completed command_execution with exit code 0 that reads a path under .*: Codex did not read the repository'
            $r.Err | Should -Match '^codex-audit: ERROR not checked — '
            $r.Out | Should -Match '(?m)^log: '
            $r.Out | Should -Match '(?m)^events: '
            $s = Get-Status $r
            $s.exit | Should -Be 3
            $s.verdict | Should -Match '^not checked — '
        }

        It 'читання з ненульовим кодом виходу — теж не доказ' {
            $ev = '{"type":"item.completed","item":{"type":"command_execution","command":"Get-Content note.txt","exit_code":1}}' + "`n" + '{"type":"turn.completed"}' + "`n"
            $r = Invoke-Audit -Events $ev
            $r.Code | Should -Be 3 -Because $r.Out
            $r.Out | Should -Match 'Codex did not read the repository'
        }

        It 'команда читає шлях поза деревом — не доказ' {
            $r = Invoke-Audit -Commands @('Get-Content C:\Windows\win.ini')
            $r.Code | Should -Be 3 -Because $r.Out
            $r.Out | Should -Match 'Codex did not read the repository'
        }

        It 'події без turn.completed — прогін не завершився' {
            $ev = '{"type":"thread.started"}' + "`n" + '{"type":"item.completed","item":{"type":"command_execution","command":"Get-Content note.txt","exit_code":0}}' + "`n"
            $r = Invoke-Audit -Events $ev
            $r.Code | Should -Be 3 -Because $r.Out
            $r.Out | Should -Match 'no turn\.completed event: the run did not finish'
        }

        It 'подія помилки (error) при коді виходу 0 — не зелений' {
            $ev = '{"type":"error","message":"model not available"}' + "`n" + '{"type":"turn.completed"}' + "`n"
            $r = Invoke-Audit -Events $ev
            $r.Code | Should -Be 3 -Because $r.Out
            $r.Out | Should -Match 'codex error event \(error\): .*model not available'
        }

        It 'turn.failed і item типу error — теж помилка' {
            $f = Invoke-Audit -Events ('{"type":"turn.failed","error":{"message":"boom"}}' + "`n")
            $f.Code | Should -Be 3 -Because $f.Out
            $f.Out | Should -Match 'codex error event \(turn\.failed\)'
            $i = Invoke-Audit -Events ('{"type":"item.completed","item":{"type":"error","message":"x"}}' + "`n" + '{"type":"turn.completed"}' + "`n")
            $i.Code | Should -Be 3 -Because $i.Out
            $i.Out | Should -Match 'codex error event \(item\.completed\)'
        }

        It 'Codex вийшов з ненульовим кодом — не зелений' {
            $r = Invoke-Audit -CodexExit 7
            $r.Code | Should -Be 3 -Because $r.Out
            $r.Out | Should -Match 'codex exited 7'
        }

        It 'Codex не запускається (codex.bin не існує) — код 3, а не збій' {
            $r = Invoke-Audit -Codex @{ bin = (Join-Path $TestDrive 'nope/codex.exe') }
            $r.Code | Should -Be 3 -Because "$($r.Out)`n$($r.Err)"
            $r.Out | Should -Match 'cannot start .*nope.*codex\.exe'
        }

        It 'files_read називає файл, якого немає в дереві' {
            $r = Invoke-Audit -Report '{"files_read":["nope.txt"],"findings":[]}'
            $r.Code | Should -Be 3 -Because $r.Out
            $r.Out | Should -Match 'files_read names file\(s\) not in the tree: nope\.txt'
        }

        It 'files_read: шлях поза деревом, теку й порожній список не приймає' {
            $outside = Invoke-Audit -Report '{"files_read":["C:\\Windows\\win.ini"],"findings":[]}'
            $outside.Code | Should -Be 3 -Because $outside.Out
            $outside.Out | Should -Match 'files_read names file\(s\) not in the tree'
            $dir = Invoke-Audit -Report '{"files_read":["."],"findings":[]}'
            $dir.Code | Should -Be 3 -Because $dir.Out
            $dir.Out | Should -Match 'files_read names file\(s\) not in the tree'
            $empty = Invoke-Audit -Report '{"files_read":[],"findings":[]}'
            $empty.Code | Should -Be 3 -Because $empty.Out
            $empty.Out | Should -Match 'files_read is empty'
        }

        It 'звіт не за схемою — кожна форма порушення дає код 3' {
            $bad = @(
                @{ Json = '{"files_read":["note.txt"]}'; Match = 'report keys must be files_read, findings' }
                @{ Json = '{"files_read":["note.txt"],"findings":[],"extra":1}'; Match = 'report keys must be files_read, findings' }
                @{ Json = '{"files_read":"note.txt","findings":[]}'; Match = 'files_read must be an array of strings' }
                @{ Json = '{"files_read":["note.txt"],"findings":{}}'; Match = 'findings must be an array' }
                @{ Json = '{"files_read":["note.txt"],"findings":[{"severity":"BLOCKER"}]}'; Match = 'findings\[0\] must have exactly severity, location, defect, evidence' }
                @{ Json = '{"files_read":["note.txt"],"findings":[{"severity":"FATAL","location":"a","defect":"d","evidence":"e"}]}'; Match = 'findings\[0\]\.severity must be one of BLOCKER, MAJOR, MINOR' }
                @{ Json = '{"files_read":["note.txt"],"findings":[{"severity":"MAJOR","location":1,"defect":"d","evidence":"e"}]}'; Match = 'findings\[0\]\.location must be a string' }
                @{ Json = '[1]'; Match = 'report is not a JSON object' }
            )
            foreach ($b in $bad) {
                $r = Invoke-Audit -Report $b.Json
                $r.Code | Should -Be 3 -Because "$($b.Json): $($r.Out)"
                $r.Out | Should -Match "report does not match the schema: $($b.Match)" -Because $b.Json
            }
        }

        It 'звіт не JSON, порожній чи відсутній — код 3' {
            $notJson = Invoke-Audit -Report 'not json'
            $notJson.Code | Should -Be 3 -Because $notJson.Out
            $notJson.Out | Should -Match 'report is not JSON: '
            $empty = Invoke-Audit -Report '  '
            $empty.Code | Should -Be 3 -Because $empty.Out
            $empty.Out | Should -Match 'report is missing or empty'
            $none = Invoke-Audit -Report $null
            $none.Code | Should -Be 3 -Because $none.Out
            $none.Out | Should -Match 'report is missing or empty'
        }

        It 'review: звіт відсутній — код 3' {
            $r = Invoke-Audit -Cli @('review', '-Base', 'main') -Commands @('git diff main') -Report $null
            $r.Code | Should -Be 3 -Because $r.Out
            $r.Out | Should -Match 'review report is missing or empty'
        }

        It 'review без жодної команди читання (пісочниця все заблокувала) — не зелений' {
            $r = Invoke-Audit -Cli @('review', '-Base', 'main') -Commands @($script:EchoCmd) -Report '[P1] x'
            $r.Code | Should -Be 3 -Because $r.Out
            $r.Out | Should -Match 'Codex did not read the repository'
        }

        It 'тайм-аут: завислий Codex убито, код 3, процес зник' {
            $r = Invoke-Audit -Codex @{ timeoutMinutes = 0.03 } -Env @{ FAKE_CODEX_HANG = '1' }
            $r.Code | Should -Be 3 -Because "$($r.Out)`n$($r.Err)"
            $r.Out | Should -Match 'codex timed out and was killed'
            $r.Seconds | Should -BeLessThan 30
            $pidFile = Join-Path $script:Scn 'pid.txt'
            $pidFile | Should -Exist
            Get-Process -Id ([int](Get-Content -LiteralPath $pidFile -Raw)) -ErrorAction SilentlyContinue | Should -BeNullOrEmpty
        }

        It 'промпт більший за codex.maxPromptBytes — код 3, Codex не запущено' {
            $r = Invoke-Audit -Codex @{ maxPromptBytes = 10 }
            $r.Code | Should -Be 3 -Because $r.Out
            $r.Out | Should -Match 'prompt is \d+ bytes > codex\.maxPromptBytes 10'
            Join-Path $script:Scn 'args.txt' | Should -Not -Exist
        }

        It 'поле профілю codex.model відсутнє — код 3 з назвою поля' {
            $r = Invoke-Audit -NoCodexKey
            $r.Code | Should -Be 3 -Because "$($r.Out)`n$($r.Err)"
            $r.Err | Should -Match 'codex-audit: ERROR поле профілю "codex\.model" відсутнє'
            Join-Path $script:Scn 'args.txt' | Should -Not -Exist
        }

        It 'замок зайнятий живим процесом — код 3, Codex не запущено, чужий замок лишається' {
            $lock = Join-Path $script:Tmp 'v8storagekit-codex-audit.lock'
            $self = Get-Process -Id $PID
            [System.IO.File]::WriteAllText($lock, "$PID $($self.StartTime.ToFileTimeUtc())")
            $r = Invoke-Audit
            $r.Code | Should -Be 3 -Because "$($r.Out)`n$($r.Err)"
            $r.Out | Should -Match "another codex-audit is running \(pid $PID, lock "
            Join-Path $script:Scn 'args.txt' | Should -Not -Exist
            $lock | Should -Exist
        }

        It 'замок мертвого власника не тримає; після запуску замок знято' {
            $lock = Join-Path $script:Tmp 'v8storagekit-codex-audit.lock'
            [System.IO.File]::WriteAllText($lock, "$PID 1")
            $r = Invoke-Audit
            $r.Code | Should -Be 0 -Because "$($r.Out)`n$($r.Err)"
            $lock | Should -Not -Exist
            $r2 = Invoke-Audit
            $r2.Code | Should -Be 0 -Because $r2.Out
            $lock | Should -Not -Exist
        }
    }

    Context 'код 2 — помилка виклику' {
        It '<name>' -ForEach @(
            @{ name = 'аудит без -Prompt'; cli = @(); match = '-Prompt <файл> обов.язковий' }
            @{ name = '-Prompt вказує не на файл'; cli = @('-Prompt', 'nope.md'); match = 'не файл: nope\.md' }
            @{ name = '-Embed вказує не на файл'; cli = @('-Prompt', 'q.md', '-Embed', 'nope.md'); match = 'не файл: nope\.md' }
            @{ name = '-NoRepo без -Embed'; cli = @('-Prompt', 'q.md', '-NoRepo'); match = '-NoRepo потребує хоча б одного -Embed' }
            @{ name = '-Commit в аудиті'; cli = @('-Prompt', 'q.md', '-Commit', 'abc'); match = '-Commit, -Base, -Uncommitted — параметри review' }
            @{ name = 'невідомий режим'; cli = @('audit2', '-Prompt', 'q.md'); match = 'невідомий режим: audit2' }
            @{ name = 'review без цілі'; cli = @('review'); match = 'review потребує рівно одного з -Commit <sha>, -Base <гілка>, -Uncommitted' }
            @{ name = 'review з двома цілями'; cli = @('review', '-Base', 'main', '-Uncommitted'); match = 'review потребує рівно одного' }
            @{ name = 'review з -Prompt'; cli = @('review', '-Base', 'main', '-Prompt', 'q.md'); match = 'review не приймає -Prompt' }
            @{ name = 'review з -Freeze'; cli = @('review', '-Base', 'main', '-Freeze'); match = '-Embed, -NoRepo і -Freeze — параметри аудиту, не review' }
            @{ name = 'невідомий параметр'; cli = @('-Prompt', 'q.md', '-Bogus', 'x'); match = 'невідомий параметр -Bogus' }
            @{ name = 'форма --prompt'; cli = @('--prompt', 'q.md'); match = "форма '--prompt' не підтримується" }
        ) {
            $r = Invoke-Audit -Cli $cli
            $r.Code | Should -Be 2 -Because "$($r.Out)`n$($r.Err)"
            $r.Err | Should -Match "^codex-audit: ERROR .*$match"
            $r.Err | Should -Match 'usage: codex-audit -Help'
            Join-Path $script:Scn 'args.txt' | Should -Not -Exist
            $r.Run | Should -BeNullOrEmpty
        }

        It '-Help друкує usage і виходить кодом 0, нічого не запускаючи' {
            $r = Invoke-Audit -Cli @('-Help')
            $r.Code | Should -Be 0 -Because "$($r.Out)`n$($r.Err)"
            $r.Out | Should -Match 'codex-audit -Prompt <file>'
            $r.Out | Should -Match 'codex-audit review'
            Join-Path $script:Scn 'args.txt' | Should -Not -Exist
        }
    }
}
