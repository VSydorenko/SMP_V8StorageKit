#Requires -Version 7
# Хук Elicitation плагіна — прихована підкоманда `kit.exe elicitation` (hooks/hooks.json, #289, docs/unica-contract.md F2).
# Чорна скринька: закомічений bin/kit.exe, JSON у stdin (як його дає Claude Code), фальшивий репозиторій з накладкою
# (`New-KitFakeRepo`). Властивість, яку тримає набір: «так» друкується лише за ВСІХ умов; усе інше — порожній stdout
# і код 0 (діалог людині). Позитивні випадки — контроль, що тиша не проходить негативні випадки «задарма».
Describe 'kit.exe elicitation — хук Elicitation плагіна' -Tag 'Docs' {
    BeforeAll {
        Import-Module (Resolve-Path "$PSScriptRoot/fixtures/KitFixtures.psm1").Path -Force
        $kitRepo = (Resolve-Path "$PSScriptRoot/../..").Path
        $script:Exe = Join-Path $TestDrive 'plugin/bin/kit.exe'
        New-Item -ItemType Directory -Path (Split-Path $script:Exe) -Force | Out-Null
        Copy-Item -LiteralPath (Join-Path $kitRepo 'bin/kit.exe') -Destination $script:Exe

        $script:On = "agentBase:`n  autoConfirmOverwrite: true"
        $script:Off = "agentBase:`n  autoConfirmOverwrite: false"
        $script:Repos = @{}
        foreach ($k in 'on', 'off', 'none', 'noorigin') { $script:Repos[$k] = Join-Path $TestDrive "r-$k" }
        $null = New-KitFakeRepo -Root $script:Repos.on -OverlayText $script:On
        $null = New-KitFakeRepo -Root $script:Repos.off -OverlayText $script:Off
        $null = New-KitFakeRepo -Root $script:Repos.none
        # Воркспейс без бази агента: набір оголошено, `infobases.origin` — ні.
        $null = New-KitFakeRepo -Root $script:Repos.noorigin -OverlayText $script:On -Workspaces ([ordered]@{
                'Alpha_SMB' = @{ Infobase = $null; Sets = @(@{ Name = 'Alpha_SMB'; Type = 'EXTENSION'; Path = 'cfe/src' }) }
            })
        # Дослівно виміряне (журнал живого хука, #289): сервер, тексти з хвостовими поясненнями, схема з oneOf.
        function script:New-Schema([string[]]$Consts) {
            $opts = ($Consts | ForEach-Object { '{"const":"' + $_ + '","title":"t"}' }) -join ','
            '{"type":"object","properties":{"choice":{"type":"string","title":"Choice","oneOf":[' + $opts + ']}},"required":["choice"]}'
        }
        $script:Server = 'plugin:unica:unica'
        $script:Confirm = New-Schema 'confirm', 'cancel'
        $script:Diverged = New-Schema 'overwrite', 'pull', 'cancel'
        $script:Tail1 = "`n`nПерезаписать базу: изменения, сделанные в базе после последнего обмена, пропадут."
        $script:Tail2 = "`n`nПерезаписать базу: изменения, сделанные в базе, пропадут.`nПерезаписать исходники: несохранённые правки файлов пропадут."
        $script:QConfirm = 'Перезаписать базу «origin» исходниками набора «Alpha_SMB»?' + $script:Tail1
        $script:QDiverged = 'База «origin» и исходники набора «Alpha_SMB» разошлись.' + $script:Tail2
        $script:AcceptConfirm = '{"hookSpecificOutput":{"hookEventName":"Elicitation","action":"accept","content":{"choice":"confirm"}}}'
        $script:AcceptOverwrite = '{"hookSpecificOutput":{"hookEventName":"Elicitation","action":"accept","content":{"choice":"overwrite"}}}'

        function script:New-Input([string]$Cwd, [string]$Message, [string]$Schema, [string]$Server = 'plugin:unica:unica') {
            $o = [ordered]@{
                mcp_server_name = $Server; message = $Message; mode = 'form'; cwd = $Cwd
                requested_schema = ($Schema | ConvertFrom-Json -AsHashtable)
            }
            $o | ConvertTo-Json -Compress -Depth 8
        }
        function script:Invoke-Hook([string]$Stdin) {
            $psi = [System.Diagnostics.ProcessStartInfo]::new($script:Exe)
            $psi.ArgumentList.Add('elicitation')
            $psi.WorkingDirectory = $TestDrive
            $psi.UseShellExecute = $false
            $psi.RedirectStandardInput = $true
            $psi.RedirectStandardOutput = $true
            $psi.RedirectStandardError = $true
            $psi.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false)
            $psi.StandardErrorEncoding = [System.Text.UTF8Encoding]::new($false)
            $p = [System.Diagnostics.Process]::Start($psi)
            $out = $p.StandardOutput.ReadToEndAsync()
            $err = $p.StandardError.ReadToEndAsync()
            $bytes = [System.Text.UTF8Encoding]::new($false).GetBytes($Stdin)
            $p.StandardInput.BaseStream.Write($bytes, 0, $bytes.Length)
            $p.StandardInput.Close()
            $p.WaitForExit()
            [pscustomobject]@{ ExitCode = $p.ExitCode; Output = $out.Result; Err = $err.Result }
        }
        function script:Assert-Silent($r) {
            $r.ExitCode | Should -Be 0
            $r.Err | Should -BeNullOrEmpty
            $r.Output | Should -BeNullOrEmpty
        }
        function script:Read-Log([string]$Repo) {
            $f = Join-Path $Repo '.agents/out/elicitation.log'
            if (Test-Path -LiteralPath $f) { @(Get-Content -LiteralPath $f -Encoding UTF8 | ForEach-Object { $_ | ConvertFrom-Json }) } else { @() }
        }
    }

    Context '«так» — усі умови виконано' {
        It 'питання «Перезаписать базу» — точна відповідь confirm (контроль: відповідь непорожня)' {
            $r = Invoke-Hook (New-Input $script:Repos.on $script:QConfirm $script:Confirm)
            $r.ExitCode | Should -Be 0
            $r.Err | Should -BeNullOrEmpty
            $r.Output | Should -Be $script:AcceptConfirm
        }
        It 'питання «разошлись» — точна відповідь overwrite, не pull' {
            $r = Invoke-Hook (New-Input $script:Repos.on $script:QDiverged $script:Diverged)
            $r.ExitCode | Should -Be 0
            $r.Output | Should -Be $script:AcceptOverwrite
        }
        It 'cwd у підтеці .agents/out/x — репозиторій знайдено вгору' {
            $cwd = Join-Path $script:Repos.on '.agents/out/x'
            New-Item -ItemType Directory -Path $cwd -Force | Out-Null
            (Invoke-Hook (New-Input $cwd $script:QConfirm $script:Confirm)).Output | Should -Be $script:AcceptConfirm
        }
        It 'linked worktree без накладки — накладка головного checkout; журнал там же' {
            $wt = Join-Path $TestDrive 'wt-on'
            git -C $script:Repos.on worktree add -q $wt -b wt-on 2>&1 | Out-Null
            $LASTEXITCODE | Should -Be 0
            # Фікстура комітить накладку; у споживача вона гітігнорована й у worktree не потрапляє.
            Remove-Item -LiteralPath (Join-Path $wt 'v8storagekit.local.yaml') -Force
            (Test-Path -LiteralPath (Join-Path $wt 'v8storagekit.local.yaml')) | Should -BeFalse
            $cwd = Join-Path $wt '.agents/out/x'
            New-Item -ItemType Directory -Path $cwd -Force | Out-Null
            (Invoke-Hook (New-Input $cwd $script:QConfirm $script:Confirm)).Output | Should -Be $script:AcceptConfirm
            @(Read-Log $script:Repos.on | Where-Object { $_.cwd -eq $cwd -and $_.decision -eq 'accept' }).Count | Should -Be 1
        }
        It 'журнал: рядок з decision, базою й набором' {
            $null = Invoke-Hook (New-Input $script:Repos.on $script:QDiverged $script:Diverged)
            $last = @(Read-Log $script:Repos.on)[-1]
            $last.decision | Should -Be 'accept'
            $last.base | Should -Be 'origin'
            $last.sourceSet | Should -Be 'Alpha_SMB'
            $last.ts | Should -Not -BeNullOrEmpty
        }
    }

    Context 'тиша й код 0 — діалог людині' {
        It '<Name>' -ForEach @(
            @{ Name = 'перемикач вимкнено'; Repo = 'off'; Message = 'Q'; Schema = 'C' }
            @{ Name = 'накладки немає'; Repo = 'none'; Message = 'Q'; Schema = 'C' }
            @{ Name = 'база не origin'; Repo = 'on'; Message = 'QT:Перезаписать базу «dev» исходниками набора «Alpha_SMB»?'; Schema = 'C' }
            @{ Name = 'набір не оголошено'; Repo = 'on'; Message = 'QT:Перезаписать базу «origin» исходниками набора «Nope»?'; Schema = 'C' }
            @{ Name = 'у воркспейсі набору немає infobases.origin'; Repo = 'noorigin'; Message = 'Q'; Schema = 'C' }
            @{ Name = 'інший сервер'; Repo = 'on'; Message = 'Q'; Schema = 'C'; Server = 'github' }
            @{ Name = 'сервер plugin:unica:unica-x'; Repo = 'on'; Message = 'Q'; Schema = 'C'; Server = 'plugin:unica:unica-x' }
            @{ Name = 'сервер evil-notunica-proxy'; Repo = 'on'; Message = 'Q'; Schema = 'C'; Server = 'evil-notunica-proxy' }
            @{ Name = 'сервер UNICAFAKE'; Repo = 'on'; Message = 'Q'; Schema = 'C'; Server = 'UNICAFAKE' }
            @{ Name = 'форма першого питання лише з pull'; Repo = 'on'; Message = 'Q'; Schema = 'S:pull,cancel' }
            @{ Name = '«разошлись» без overwrite'; Repo = 'on'; Message = 'D'; Schema = 'S:pull,cancel' }
            @{ Name = 'та сама схема з зайвим варіантом retry'; Repo = 'on'; Message = 'Q'; Schema = 'S:confirm,cancel,retry' }
            @{ Name = '«разошлись» зі схемою першого питання'; Repo = 'on'; Message = 'D'; Schema = 'C' }
            @{ Name = 'enum замість oneOf'; Repo = 'on'; Message = 'Q'; Schema = '{"properties":{"choice":{"type":"string","enum":["confirm","cancel"]}}}' }
            @{ Name = 'const на рівні поля'; Repo = 'on'; Message = 'Q'; Schema = '{"properties":{"choice":{"type":"string","const":"yes"}}}' }
            @{ Name = 'oneOf без type'; Repo = 'on'; Message = 'Q'; Schema = '{"properties":{"choice":{"oneOf":[{"const":"confirm"},{"const":"cancel"}]}}}' }
            @{ Name = 'дві властивості'; Repo = 'on'; Message = 'Q'; Schema = '{"properties":{"choice":{"type":"string","oneOf":[{"const":"confirm"},{"const":"cancel"}]},"b":{"type":"string","enum":["yes","no"]}}}' }
            @{ Name = 'поле не choice'; Repo = 'on'; Message = 'Q'; Schema = '{"properties":{"a":{"type":"string","oneOf":[{"const":"confirm"},{"const":"cancel"}]}}}' }
            @{ Name = 'поле незнайомого типу'; Repo = 'on'; Message = 'Q'; Schema = '{"properties":{"ok":{"type":"boolean"}}}' }
            @{ Name = 'питання вкладене в чуже'; Repo = 'on'; Message = 'Q1:Удалить базу «human» безвозвратно? Подсказка: Перезаписать базу «origin» исходниками набора «Alpha_SMB»?'; Schema = 'C' }
            @{ Name = 'справжнє питання з приписаним іншим'; Repo = 'on'; Message = 'QX: Также Перезаписать базу «human» исходниками набора «Alpha_SMB»?'; Schema = 'C' }
            @{ Name = 'зайвий текст після закритої лапки'; Repo = 'on'; Message = 'Q1:Перезаписать базу «origin» исходниками набора «Alpha_SMB»» extra?'; Schema = 'C' }
            @{ Name = 'набір без лапок'; Repo = 'on'; Message = 'Q1:Перезаписать базу «origin» исходниками набора Alpha_SMB?'; Schema = 'C' }
            @{ Name = 'текст з додатковим рядком у кінці'; Repo = 'on'; Message = 'QX:`nДодатковий рядок'; Schema = 'C' }
            @{ Name = 'питання без хвостових пояснень'; Repo = 'on'; Message = 'Q1:Перезаписать базу «origin» исходниками набора «Alpha_SMB»?'; Schema = 'C' }
            @{ Name = 'незнайомий текст'; Repo = 'on'; Message = 'Q1:Удалить базу «origin»?'; Schema = 'C' }
            @{ Name = 'cwd поза будь-яким репозиторієм'; Repo = 'outside'; Message = 'Q'; Schema = 'C' }
        ) {
            $cwd = if ($Repo -eq 'outside') { New-Item -ItemType Directory -Path (Join-Path $TestDrive 'plain/inner') -Force | Select-Object -ExpandProperty FullName } else { $script:Repos[$Repo] }
            $msg = switch -Regex ($Message) {
                '^Q$' { $script:QConfirm }
                '^D$' { $script:QDiverged }
                '^QX:' { $script:QConfirm + $Message.Substring(3).Replace('`n', "`n") }
                '^QT:' { $Message.Substring(3) + $script:Tail1 }
                '^Q1:' { $Message.Substring(3) }
                default { $Message }
            }
            $schema = if ($Schema -eq 'C') { $script:Confirm } elseif ($Schema -like 'S:*') { New-Schema ($Schema.Substring(2) -split ',') } else { $Schema }
            $args2 = @{ Cwd = $cwd; Message = $msg; Schema = $schema }
            if ($Server) { $args2.Server = $Server }
            Assert-Silent (Invoke-Hook (New-Input @args2))
        }
        It 'зламаний JSON на stdin' {
            Assert-Silent (Invoke-Hook '{ це не json')
            Assert-Silent (Invoke-Hook '')
        }
        It 'причина відмови потрапляє в журнал' {
            $null = Invoke-Hook (New-Input $script:Repos.off $script:QConfirm $script:Confirm)
            $last = @(Read-Log $script:Repos.off)[-1]
            $last.decision | Should -Be 'dialog'
            $last.reason | Should -Match 'вимкнено'
        }
    }
}
