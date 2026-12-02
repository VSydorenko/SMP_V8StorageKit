# Ported from agent-kit 0.9.1 bin/doc, modified.
#Requires -Version 7
Set-StrictMode -Version Latest

# Читання великих спек і планів за розділами. Спеки бувають 68–466 КБ; агент, що читає файл цілком
# або `sed -n` навмання, витрачає контекст і пропускає потрібне. `doc` дає зміст із розмірами, один
# розділ і пошук із шляхом заголовків (ADR-0027 п. 2: ворота посилань і хроніки прибрано).
#
# Уся логіка підкоманд — тут, без `exit` і без читання профілю: функції отримують корінь репо та
# значення профілю (хеш-таблицю) і повертають результат @{ Lines; ErrLines; Code }. Друкує,
# читає профіль і розбирає аргументи тонка обгортка tools/commands/doc.psm1; так логіку можна
# тестувати прямим Import-Module без kit.ps1.
#
# Ключі хеш-таблиці профілю (значення $null — поле відсутнє в профілі):
#   Specs Plans Docs                        — docs.specs, docs.plans, docs.docs

Import-Module "$PSScriptRoot/Markdown.psm1"

function Invoke-DocGit {
    <#
    .SYNOPSIS
        git як .NET Process: UTF-8 на виході без перекодування PowerShell (кирилиця в іменах
        файлів), stderr окремо, код виходу — у результаті. Єдиний зовнішній процес `doc`.
    .DESCRIPTION
        `core.quotepath=false` — щоб git не екранував некириличні байти в іменах (без нього
        кириличний шлях прийшов би як "\320\275..." у лапках). Обидва потоки читаються
        асинхронно: на великому виводі `ls-files` читання лише stdout до кінця зависло б на
        заповненому буфері stderr.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$RepoRoot,
        [Parameter(Mandatory)][string[]]$Arguments
    )
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = 'git'
    foreach ($a in (@('-C', $RepoRoot, '-c', 'core.quotepath=false') + $Arguments)) { $psi.ArgumentList.Add($a) }
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false)
    $psi.StandardErrorEncoding = [System.Text.UTF8Encoding]::new($false)
    $proc = [System.Diagnostics.Process]::Start($psi)
    try {
        $errTask = $proc.StandardError.ReadToEndAsync()
        $stdout = $proc.StandardOutput.ReadToEnd()
        $proc.WaitForExit()
        [pscustomobject]@{ ExitCode = $proc.ExitCode; Stdout = $stdout; Stderr = $errTask.GetAwaiter().GetResult() }
    } finally {
        $proc.Dispose()
    }
}

function Test-DocPathExists {
    # Файл або тека існують. Виняток (недопустимі символи в шляху) — «не існує», не збій.
    [CmdletBinding()]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Path)
    if (-not $Path) { return $false }
    try { return ([System.IO.File]::Exists($Path) -or [System.IO.Directory]::Exists($Path)) } catch { return $false }
}
$script:DocExit = @{ Ok = 0; Failed = 1; Usage = 2; NotChecked = 3 }

$script:ProfilePaths = @{
    Specs = 'docs.specs'; Plans = 'docs.plans'; Docs = 'docs.docs'
}

$script:Ic = [System.Text.RegularExpressions.RegexOptions]::IgnoreCase -bor [System.Text.RegularExpressions.RegexOptions]::CultureInvariant
$script:Ci = [System.Text.RegularExpressions.RegexOptions]::CultureInvariant
$script:Sl = [System.Text.RegularExpressions.RegexOptions]::Singleline -bor [System.Text.RegularExpressions.RegexOptions]::CultureInvariant

# --- довідка ----------------------------------------------------------------------------------

$script:Usage = @'
doc <файл>                       зміст: заголовки, діапазони рядків, КБ (великий файл: 2 рівні)
doc <файл> <§N | слова заголовка>  один розділ разом з підрозділами
doc <файл> <A-B>                 рядки A..B (замість sed -n)
doc find <regex> [-In specs|plans|docs] [-CaseSensitive] [-Max <n>=20]

Кожне читання завершується рядком "next:". Деталі: doc -Help <команда>; поля профілю: doc -Help profile.
Коди виходу: 0 ок, 1 збій/немає збігів, 2 помилка виклику, 3 не перевірено (немає поля профілю).
'@

# Подробиці — за підкомандою: повний usage був 3.6 КБ, і агент читав його цілком.
$script:HelpTopics = @{
    read    = @'
doc <файл>                       зміст: заголовки з діапазонами рядків і КБ на розділ.
                                 До 3 рівнів заголовків; якщо виходить довше за ~1.5 КБ — 2 рівні
                                 і підказка "-Level 3" (doc <файл> -Level <n> — обрати рівень).
doc <файл> <§N | слова заголовка>  один розділ разом з підрозділами. Запит збігається із заголовком
                                 точно, потім як унікальна підстрока, потім за всіма його словами
                                 (будь-який порядок, без регістру); §6.4 або 6.4 збігається із
                                 заголовком з номером 6.4; кілька збігів — список точних команд.
doc <файл> <A-B>                 рядки A..B.
Кожне читання завершується "next:" — сусідні розділи як готові команди.
'@
    find    = @'
doc find <regex> [-In specs|plans|docs] [-CaseSensitive] [-Max <n>=20]
  Пошук у теках документації профілю (docs.specs, docs.plans, docs.docs). Без регістру, якщо немає
  -CaseSensitive. Вивід: групи за файлом, потім за найближчим заголовком; кожен збіг — "рядок: текст"
  із вікном навколо збігу. next: перший збіг як діапазон рядків.
'@
    profile = @'
Профіль (.agents/kit.profile.json), розділ "docs":
  specs, plans, docs        тека або список тек (find -In, пошук документа за ім'ям)
'@
}

function Get-DocUsage {
    [CmdletBinding()]
    param()
    $script:Usage.TrimEnd()
}

function Get-DocHelp {
    # Довідка за підкомандою або $null, якщо такої теми немає.
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$Topic)
    if ($script:HelpTopics.ContainsKey($Topic)) { return $script:HelpTopics[$Topic].TrimEnd() }
    return $null
}

# --- спільні дрібниці -------------------------------------------------------------------------

function New-DocException {
    # Kind: usage (код 2) | profile (код 3). Тип виняткового об'єкта в PowerShell не розрізняє
    # причин, тож причина — у Data: так диспетчер відрізняє «помилка виклику» від «не перевірено».
    param([Parameter(Mandatory)][string]$Kind, [Parameter(Mandatory)][string]$Message)
    $e = [System.InvalidOperationException]::new($Message)
    $e.Data['DocKind'] = $Kind
    $e
}

function New-DocResult {
    param([string[]]$Lines = @(), [string[]]$ErrLines = @(), [int]$Code = 0)
    [pscustomobject]@{ Lines = @($Lines); ErrLines = @($ErrLines); Code = $Code }
}

function Format-DocError {
    param([Parameter(Mandatory)][string]$Message)
    "doc: ERROR $Message"
}

function ConvertTo-DocList {
    # Поле профілю — скаляр, список або нічого. Елементи йдуть у конвеєр; викликач завжди обгортає в @().
    param($Value)
    if ($null -eq $Value) { return }
    $Value
}

function New-DocContext {
    param(
        [Parameter(Mandatory)][string]$RepoRoot,
        [hashtable]$Profile = @{},
        [string]$WorkDir
    )
    if (-not $WorkDir) { $WorkDir = (Get-Location).ProviderPath }
    @{
        Root     = [System.IO.Path]::GetFullPath($RepoRoot).TrimEnd('\', '/')
        Profile  = $Profile
        WorkDir  = $WorkDir
        GitFiles = $null
    }
}

function Get-DocField {
    # Значення поля профілю; з -Required відсутнє поле — «не перевірено» (код 3) з назвою поля.
    param([Parameter(Mandatory)]$Ctx, [Parameter(Mandatory)][string]$Key, [switch]$Required)
    $v = $null
    if ($Ctx.Profile.ContainsKey($Key)) { $v = $Ctx.Profile[$Key] }
    if ($null -eq $v -and $Required) {
        throw (New-DocException 'profile' ('поле профілю "{0}" відсутнє (додайте його в .agents/kit.profile.json у {1})' -f $script:ProfilePaths[$Key], $Ctx.Root))
    }
    return $v
}

function Get-DocFieldList {
    param([Parameter(Mandatory)]$Ctx, [Parameter(Mandatory)][string]$Key)
    $v = Get-DocField -Ctx $Ctx -Key $Key
    ConvertTo-DocList -Value $v
}

function Format-DocKb {
    param([Parameter(Mandatory)][double]$Bytes)
    ($Bytes / 1024).ToString('0.0', [System.Globalization.CultureInfo]::InvariantCulture) + ' КБ'
}

function ConvertTo-DocNumber {
    # Як JS Number(): нечисло -> NaN, а `-not (NaN -gt 0)` — істина.
    param($Value)
    [double]$r = 0
    if ([double]::TryParse(([string]$Value).Trim(), [System.Globalization.NumberStyles]::Float, [System.Globalization.CultureInfo]::InvariantCulture, [ref]$r)) { return $r }
    return [double]::NaN
}

function Read-DocText {
    # UTF-8, CRLF нормалізується в LF (CRLF у файлах 1С — норма).
    param([Parameter(Mandatory)][string]$Path)
    try {
        $t = [System.IO.File]::ReadAllText($Path, [System.Text.UTF8Encoding]::new($false))
    } catch {
        throw (New-DocException 'usage' ("не вдалося прочитати ${Path}: " + $_.Exception.Message))
    }
    $t.Replace("`r`n", "`n")
}

function Resolve-DocPath {
    # Відносні шляхи розв'язуються від робочої теки викликача, а не від кореня репо.
    param([Parameter(Mandatory)][string]$Path, [Parameter(Mandatory)][string]$WorkDir)
    [System.IO.Path]::GetFullPath($Path, $WorkDir)
}

function Join-DocPath {
    # Корінь + відносний шлях. Не Path.Combine: той, побачивши «/x», відкидає корінь.
    param([Parameter(Mandatory)][string]$Root, [Parameter(Mandatory)][string]$Rel)
    $Root.TrimEnd('\', '/') + '/' + $Rel.TrimStart('/', '\')
}

$script:RxSafeArg = [regex]::new('^[\p{L}\p{N}_.§/+-]+$')
function Format-DocQuote {
    # Аргумент для shell: одинарні лапки, якщо є щось крім безпечних символів.
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Text)
    if ($script:RxSafeArg.IsMatch($Text)) { return $Text }
    # Апостроф усередині: одинарні лапки з `'\''` розбирає лише bash, тож за відсутності `"`, `$` і
    # зворотної лапки беремо подвійні — вони однаково діють у bash і PowerShell.
    if ($Text.Contains("'") -and $Text -notmatch '["$`]') { return '"' + $Text + '"' }
    "'" + $Text.Replace("'", "'\''") + "'"
}

$script:Sep = '   ·   '

function Sort-DocOrdinal {
    param([Parameter(Mandatory)][AllowEmptyCollection()][string[]]$Items)
    $arr = [string[]]@($Items)
    [System.Array]::Sort($arr, [System.StringComparer]::Ordinal)
    return , $arr
}

function Get-DocGitFiles {
    # Відстежувані й не ігноровані нові файли репо: відсортовано ординально, без дублів. Кеш — у
    # контексті одного виклику, а не в модулі: між викликами файли з'являються й зникають.
    param([Parameter(Mandatory)]$Ctx)
    if ($null -eq $Ctx.GitFiles) {
        $r = Invoke-DocGit -RepoRoot $Ctx.Root -Arguments @('ls-files', '-z', '--cached', '--others', '--exclude-standard')
        if ($r.ExitCode -ne 0) {
            throw (New-DocException 'profile' ("не вдалося перелічити файли репозиторію через git у $($Ctx.Root): " + $r.Stderr.Trim()))
        }
        $set = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
        foreach ($f in $r.Stdout.Split([char]0)) { if ($f) { [void]$set.Add($f) } }
        $Ctx.GitFiles = Sort-DocOrdinal -Items @($set)
    }
    return , $Ctx.GitFiles
}

# --- toc / section ----------------------------------------------------------------------------

# Великий документ (спека на 100+ заголовків) давав 2 КБ змісту: за замовчуванням показуємо 3
# рівні, а коли це довше за ~1.5 КБ — 2 рівні й підказку.
$script:TocBudget = 1500

$script:RxRefNum = [regex]::new('^§?\s*([0-9]+[a-z]?(?:\.[0-9]+[a-z]?)*)(?:[.)]|\s|$)', $script:Ic)
$script:RxSecNum = [regex]::new('^§?\s*([0-9]+[a-z]?(?:\.[0-9]+[a-z]?)*)\.?$', $script:Ic)
$script:RxRange = [regex]::new('^L?([0-9]+)\s*-\s*L?([0-9]+)$', $script:Ic)
$script:RxNotWord = [regex]::new('[^\p{L}\p{N}.]+')

function ConvertTo-DocWords {
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Text)
    $script:RxNotWord.Replace($Text.ToLowerInvariant(), ' ').Trim()
}

function Find-DocSection {
    <#
    .SYNOPSIS
        Знаходить заголовок за `§N`/`N` або текстом. Результат: { Head; Message; Hits }; Head = $null,
        якщо збіг не єдиний (Message каже чому, Hits — кандидати).
    #>
    param([Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Heads, [Parameter(Mandatory)][string]$Query)
    $q = $Query.Trim()
    $hits = [System.Collections.Generic.List[object]]::new()
    # Номер може мати літеру в сегменті: `§10a`, `§3.2b` (розділ, вставлений між сусідами).
    $num = $script:RxSecNum.Match($q)
    if ($num.Success) {
        foreach ($h in $Heads) { if (Test-MdNumberMatch -Text $h.Text -Number $num.Groups[1].Value) { $hits.Add($h) } }
    } else {
        $needle = $q.ToLowerInvariant()
        foreach ($h in $Heads) { if ($h.Text.ToLowerInvariant() -ceq $needle) { $hits.Add($h) } }
        if ($hits.Count -eq 0) {
            foreach ($h in $Heads) { if ($h.Text.ToLowerInvariant().Contains($needle)) { $hits.Add($h) } }
        }
        # Нечіткий збіг: усі слова запиту є в заголовку, у будь-якому порядку, без розмітки й
        # розділових знаків («приймання 6.4» -> «6.4. Приймання блоку»).
        if ($hits.Count -eq 0) {
            $qw = @((ConvertTo-DocWords -Text $q).Split(' ', [System.StringSplitOptions]::RemoveEmptyEntries))
            if ($qw.Count -gt 0) {
                foreach ($h in $Heads) {
                    $hw = ConvertTo-DocWords -Text $h.Text
                    $all = $true
                    foreach ($w in $qw) { if (-not $hw.Contains($w)) { $all = $false; break } }
                    if ($all) { $hits.Add($h) }
                }
            }
        }
    }
    if ($hits.Count -eq 1) { return [pscustomobject]@{ Head = $hits[0]; Message = ''; Hits = @() } }
    if ($hits.Count -eq 0) { return [pscustomobject]@{ Head = $null; Message = "немає розділу, що збігається з ""$q"""; Hits = @() } }
    [pscustomobject]@{ Head = $null; Message = """$q"" збігається з $($hits.Count) розділами; уточніть запит"; Hits = $hits.ToArray() }
}

function Get-DocRef {
    # Найкоротший аргумент, що однозначно веде до розділу: §N, текст, або рядки.
    param([Parameter(Mandatory)][AllowEmptyCollection()][object[]]$Heads, [Parameter(Mandatory)]$Head)
    $num = $script:RxRefNum.Match($Head.Text)
    if ($num.Success) {
        $r = Find-DocSection -Heads $Heads -Query ('§' + $num.Groups[1].Value)
        if ($null -ne $r.Head -and $r.Head.Line -eq $Head.Line) { return '§' + $num.Groups[1].Value }
    }
    $r = Find-DocSection -Heads $Heads -Query $Head.Text
    if ($null -ne $r.Head -and $r.Head.Line -eq $Head.Line) { return Format-DocQuote -Text $Head.Text }
    "$($Head.Start)-$($Head.End)"
}

function Get-DocNextAfterSection {
    # Сусіди розділу: попередній (брат або батько) і наступний після його кінця. Агент, що прочитав
    # розділ, найчастіше йде саме туди — без toc і sed.
    param([string]$File, [object[]]$Heads, $Head)
    $prev = $null
    foreach ($x in $Heads) { if ($x.Line -lt $Head.Line -and $x.Level -le $Head.Level) { $prev = $x } }
    $after = $null
    foreach ($x in $Heads) { if ($x.Line -gt $Head.End) { $after = $x; break } }
    # Кожна частина — готова команда; що це за сусід — у дужках після неї.
    $parts = [System.Collections.Generic.List[string]]::new()
    $f = Format-DocQuote -Text $File
    if ($after) { $parts.Add("doc $f $(Get-DocRef -Heads $Heads -Head $after)  (наступний розділ)") }
    if ($prev) { $parts.Add("doc $f $(Get-DocRef -Heads $Heads -Head $prev)  (попередній)") }
    if ($parts.Count -eq 0) { $parts.Add("doc $f  (зміст)") }
    'next: ' + ($parts -join $script:Sep)
}

function Format-DocTocLines {
    param([string]$Display, [string]$Text, [object[]]$Heads, [int]$Lv, [int]$Width, [int]$Lines)
    $out = [System.Collections.Generic.List[string]]::new()
    $out.Add(('{0}  {1}, рядків: {2}, заголовків: {3}' -f $Display, (Format-DocKb -Bytes ([System.Text.Encoding]::UTF8.GetByteCount($Text))), $Lines, $Heads.Count))
    $hidden = 0
    foreach ($h in $Heads) {
        if ($h.Level -gt $Lv) { $hidden++; continue }
        $range = 'L' + "$($h.Start)".PadLeft($Width) + '-' + "$($h.End)".PadRight($Width)
        $out.Add("$range $((Format-DocKb -Bytes $h.Bytes).PadLeft(9))  $('  ' * ($h.Level - 1))$('#' * $h.Level) $($h.Text)")
    }
    if ($hidden -gt 0) { $out.Add("(глибших заголовків приховано: $hidden; -Level $($Lv + 1), щоб показати)") }
    return , $out.ToArray()
}

function Get-DocToc {
    [CmdletBinding()]
    param([Parameter(Mandatory)]$Ctx, [Parameter(Mandatory)][string]$File, $Level)
    $display = $File.Replace('\', '/')
    $text = Read-DocText -Path (Resolve-DocPath -Path $File -WorkDir $Ctx.WorkDir)
    $heads = Get-MdHeadings -Text $text
    $lines = $text.Split([char]10).Length
    if ($text.EndsWith("`n", [System.StringComparison]::Ordinal)) { $lines-- }
    $width = "$lines".Length
    $lv = if ($null -eq $Level) { 3 } else { [int]$Level }
    $out = Format-DocTocLines -Display $display -Text $text -Heads $heads -Lv $lv -Width $width -Lines $lines
    if ($null -eq $Level -and ([string]::Join("`n", $out)).Length -gt $script:TocBudget) {
        $out = Format-DocTocLines -Display $display -Text $text -Heads $heads -Lv 2 -Width $width -Lines $lines
    }
    $first = $null
    foreach ($h in $heads) { if ($h.Level -gt 1) { $first = $h; break } }
    if ($null -eq $first -and $heads.Count -gt 0) { $first = $heads[0] }
    $arg = if ($first) { Get-DocRef -Heads $heads -Head $first } else { '1-40' }
    $all = [System.Collections.Generic.List[string]]::new($out)
    $all.Add("next: doc $(Format-DocQuote -Text $display) $arg  (розділ: §N, слова заголовка або діапазон рядків A-B)")
    New-DocResult -Lines $all.ToArray() -Code $script:DocExit.Ok
}

function Get-DocLinesRange {
    # Рядки A..B — щоб агент, який уже знає рядки, не йшов у `sed -n`.
    param([string]$Display, [string]$Text, [object[]]$Heads, [long]$A, [long]$B)
    $all = $Text.Split([char]10)
    $total = $all.Length
    if ($Text.EndsWith("`n", [System.StringComparison]::Ordinal)) { $total-- }
    if ($A -lt 1 -or $B -lt $A) { throw (New-DocException 'usage' "некоректний діапазон рядків $A-$B") }
    if ($A -gt $total) { throw (New-DocException 'usage' "у $Display рядків: $total") }
    $end = [Math]::Min($B, $total)
    $body = $all[($A - 1)..($end - 1)]
    $inside = $null
    foreach ($h in $Heads) { if ($h.Start -le $A -and $A -le $h.End) { $inside = $h } }
    $f = Format-DocQuote -Text $Display
    $parts = [System.Collections.Generic.List[string]]::new()
    if ($end -lt $total) { $parts.Add("doc $f $($end + 1)-$([Math]::Min($total, $end + 1 + ($end - $A)))  (ще рядки)") }
    if ($inside) { $parts.Add("doc $f $(Get-DocRef -Heads $Heads -Head $inside)  (розділ повністю)") }
    else { $parts.Add("doc $f  (зміст)") }
    $bytes = [System.Text.Encoding]::UTF8.GetByteCount([string]::Join("`n", $body)) + 1
    $out = [System.Collections.Generic.List[string]]::new()
    $out.Add("${Display}:${A}-${end} ($(Format-DocKb -Bytes $bytes))")
    $out.AddRange([string[]]$body)
    $out.Add('next: ' + ($parts -join $script:Sep))
    New-DocResult -Lines $out.ToArray() -Code $script:DocExit.Ok
}

function Get-DocSection {
    [CmdletBinding()]
    param([Parameter(Mandatory)]$Ctx, [Parameter(Mandatory)][string]$File, [Parameter(Mandatory)][string]$Query)
    $display = $File.Replace('\', '/')
    $text = Read-DocText -Path (Resolve-DocPath -Path $File -WorkDir $Ctx.WorkDir)
    $heads = Get-MdHeadings -Text $text
    $range = $script:RxRange.Match($Query.Trim())
    if ($range.Success) {
        $a = 0L; $b = 0L
        if (-not ([long]::TryParse($range.Groups[1].Value, [ref]$a) -and [long]::TryParse($range.Groups[2].Value, [ref]$b))) {
            throw (New-DocException 'usage' "некоректний діапазон рядків $($Query.Trim())")
        }
        return Get-DocLinesRange -Display $display -Text $text -Heads $heads -A $a -B $b
    }
    $r = Find-DocSection -Heads $heads -Query $Query
    if ($null -eq $r.Head) {
        $err = [System.Collections.Generic.List[string]]::new()
        $err.Add((Format-DocError -Message $r.Message))
        if (@($r.Hits).Count -gt 0) {
            foreach ($x in $r.Hits) {
                $err.Add("  L$($x.Line) $('#' * $x.Level) $($x.Text) -> doc $(Format-DocQuote -Text $display) $(Get-DocRef -Heads $heads -Head $x)")
            }
        } else {
            $err.Add("next: doc $(Format-DocQuote -Text $display)")
        }
        return New-DocResult -ErrLines $err.ToArray() -Code $script:DocExit.Failed
    }
    $h = $r.Head
    $all = $text.Split([char]10)
    $out = [System.Collections.Generic.List[string]]::new()
    $out.Add("${display}:$($h.Start)-$($h.End) ($(Format-DocKb -Bytes $h.Bytes))")
    $out.AddRange([string[]]$all[($h.Start - 1)..($h.End - 1)])
    $out.Add((Get-DocNextAfterSection -File $display -Heads $heads -Head $h))
    New-DocResult -Lines $out.ToArray() -Code $script:DocExit.Ok
}

# --- допоміжне для профілю: glob-и, теки, файли -----------------------------------------------

# --- find -------------------------------------------------------------------------------------

$script:RxFindHead = [regex]::new('^ {0,3}(#{1,6})[ \t]+(.*?)[ \t#]*$')
$script:SnippetWidth = 56

function Get-DocSnippet {
    # Вікно рядка навколо першого збігу: довгі рядки таблиць інакше займали по 160 символів.
    param([string]$Text, [regex]$Re, [int]$Width)
    if ($Text.Length -le $Width) { return $Text }
    $m = $Re.Match($Text)
    $at = if ($m.Success) { $m.Index } else { 0 }
    $start = [Math]::Max(0, [Math]::Min($at - [Math]::Floor($Width / 3), $Text.Length - $Width))
    $lead = if ($start -gt 0) { '…' } else { '' }
    $tail = if ($start + $Width -lt $Text.Length) { '…' } else { '' }
    $lead + $Text.Substring($start, [Math]::Min($Width, $Text.Length - $start)).Trim() + $tail
}

function Find-DocText {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)]$Ctx,
        [Parameter(Mandatory)][string]$Pattern,
        [string]$In,
        [bool]$CaseSensitive = $false,
        $Max
    )
    $kinds = if ($In) { @($In) } else { @('specs', 'plans', 'docs') }
    foreach ($k in $kinds) {
        if ($k -notin @('specs', 'plans', 'docs')) { throw (New-DocException 'usage' "-In має бути specs, plans або docs, отримано ""$k""") }
    }
    $keyOf = @{ specs = 'Specs'; plans = 'Plans'; docs = 'Docs' }
    $dirs = [System.Collections.Generic.List[string]]::new()
    if ($In) {
        # `-In X` без поля X — «не перевірено»; без `-In` достатньо будь-якого поля.
        $null = Get-DocField -Ctx $Ctx -Key $keyOf[$In] -Required
        foreach ($d in (Get-DocFieldList -Ctx $Ctx -Key $keyOf[$In])) { $dirs.Add([string]$d) }
    } else {
        foreach ($k in $kinds) { foreach ($d in (Get-DocFieldList -Ctx $Ctx -Key $keyOf[$k])) { $dirs.Add([string]$d) } }
    }
    if ($dirs.Count -eq 0) { $null = Get-DocField -Ctx $Ctx -Key 'Docs' -Required }
    $opts = if ($CaseSensitive) { $script:Ci } else { $script:Ic }
    try {
        $re = [regex]::new($Pattern, $opts)
    } catch {
        throw (New-DocException 'usage' ('некоректний regex: ' + $_.Exception.Message))
    }
    $prefixes = @($dirs | ForEach-Object { $_.TrimEnd('/') + '/' })
    $files = [System.Collections.Generic.List[string]]::new()
    foreach ($f in (Get-DocGitFiles -Ctx $Ctx)) {
        if (-not $f.EndsWith('.md', [System.StringComparison]::Ordinal)) { continue }
        foreach ($p in $prefixes) { if ($f.StartsWith($p, [System.StringComparison]::Ordinal)) { $files.Add($f); break } }
    }
    $max = if ($null -ne $Max) { ConvertTo-DocNumber -Value $Max } else { 20.0 }
    # Компактно (у полі 15 збігів давали 4 КБ): група за файлом, під нею — за найближчим
    # заголовком, рядок збігу — вікно навколо збігу.
    $groups = [System.Collections.Generic.List[object]]::new()
    $groupByRel = [System.Collections.Generic.Dictionary[string, object]]::new([System.StringComparer]::Ordinal)
    $shown = 0
    $total = 0
    $first = $null
    foreach ($rel in $files) {
        $path = Join-DocPath -Root $Ctx.Root -Rel $rel
        if (-not (Test-DocPathExists -Path $path)) { continue }
        $scanned = Get-MdScannedLines -Text (Read-DocText -Path $path)
        $heading = $null
        for ($i = 0; $i -lt $scanned.Count; $i++) {
            $line = $scanned[$i].Line
            if (-not $scanned[$i].Code) {
                $hm = $script:RxFindHead.Match($line)
                if ($hm.Success) { $heading = $hm.Groups[2].Value }
            }
            if (-not $re.IsMatch($line)) { continue }
            $total++
            if ($shown -ge $max) { continue }
            $shown++
            if ($null -eq $first) { $first = @{ Rel = $rel; Line = $i + 1 } }
            if (-not $groupByRel.ContainsKey($rel)) {
                $g = [pscustomobject]@{
                    Rel   = $rel
                    Order = [System.Collections.Generic.List[string]]::new()
                    Map   = [System.Collections.Generic.Dictionary[string, object]]::new([System.StringComparer]::Ordinal)
                    Count = 0
                }
                $groupByRel[$rel] = $g
                $groups.Add($g)
            }
            $g = $groupByRel[$rel]
            $key = if ($null -ne $heading) { $heading } else { '' }
            if (-not $g.Map.ContainsKey($key)) {
                $g.Map[$key] = [System.Collections.Generic.List[string]]::new()
                $g.Order.Add($key)
            }
            $g.Map[$key].Add("    $($i + 1): $(Get-DocSnippet -Text $line.Trim() -Re $re -Width $script:SnippetWidth)")
            $g.Count++
        }
    }
    if ($files.Count -eq 0) {
        return New-DocResult -ErrLines @(Format-DocError -Message "немає markdown-файлів у $($dirs -join ', ')") -Code $script:DocExit.NotChecked
    }
    if ($total -eq 0) {
        $flag = if ($CaseSensitive) { '' } else { 'i' }
        $other = if ($In -eq 'docs') { 'specs' } else { 'docs' }
        return New-DocResult -Lines @(
            "немає збігів для /$Pattern/$flag у файлів: $($files.Count)",
            ('next: doc find {0} -In {1}' -f (Format-DocQuote -Text $Pattern), $other)
        ) -Code $script:DocExit.Failed
    }
    $out = [System.Collections.Generic.List[string]]::new()
    foreach ($g in $groups) {
        $out.Add("$($g.Rel) ($($g.Count))")
        foreach ($h in $g.Order) {
            if ($h) { $out.Add("  § $(if ($h.Length -gt 48) { $h.Substring(0, 47) + '…' } else { $h })") }
            $out.AddRange([string[]]$g.Map[$h].ToArray())
        }
    }
    if ($total -gt $shown) { $out.Add("(ще збігів: $($total - $shown); -Max $total, щоб показати всі)") }
    $more = if ($total -gt $shown) { "$($script:Sep)doc find $(Format-DocQuote -Text $Pattern) -Max $total" } else { '' }
    $out.Add("next: doc $(Format-DocQuote -Text $first.Rel) $($first.Line)-$($first.Line + 20)$more")
    New-DocResult -Lines $out.ToArray() -Code $script:DocExit.Ok
}

# --- диспетчер --------------------------------------------------------------------------------

function Get-DocOpt {
    param($Options, [string]$Name)
    if ($null -ne $Options -and $Options.ContainsKey($Name)) { return $Options[$Name] }
    return $null
}

function Invoke-DocCommand {
    <#
    .SYNOPSIS
        Диспетчер підкоманд `doc`: розібрані аргументи -> результат @{ Lines; ErrLines; Code }.
    .DESCRIPTION
        Positional — слова після імені команди (підкоманда або файл і запит). Options — хеш-таблиця
        з ключами Level, In, CaseSensitive, Max (відсутній
        ключ = не задано). Помилка виклику -> код 2, поле профілю відсутнє / порожній корпус -> код 3.
    #>
    [CmdletBinding()]
    param(
        [AllowEmptyCollection()][string[]]$Positional = @(),
        [hashtable]$Options = @{},
        [Parameter(Mandatory)][string]$RepoRoot,
        [hashtable]$Profile = @{},
        [string]$WorkDir
    )
    $ctx = New-DocContext -RepoRoot $RepoRoot -Profile $Profile -WorkDir $WorkDir
    $cmd = if ($Positional.Count -gt 0) { $Positional[0] } else { $null }
    $rest = [string[]]@(if ($Positional.Count -gt 1) { $Positional[1..($Positional.Count - 1)] })
    $maxOpt = Get-DocOpt $Options 'Max'
    $checkMax = {
        if ($null -ne $maxOpt -and -not ((ConvertTo-DocNumber -Value $maxOpt) -gt 0)) { throw (New-DocException 'usage' '-Max має бути додатним числом') }
    }
    $level = {
        $v = Get-DocOpt $Options 'Level'
        if ($null -eq $v) { return $null }
        $n = ConvertTo-DocNumber -Value $v
        if ([double]::IsNaN($n) -or [Math]::Floor($n) -ne $n -or $n -lt 1 -or $n -gt 6) { throw (New-DocException 'usage' '-Level має бути 1..6') }
        return [int]$n
    }
    try {
        switch ($cmd) {
            'find' {
                if ($rest.Count -ne 1) { throw (New-DocException 'usage' 'doc find <regex>') }
                & $checkMax
                return Find-DocText -Ctx $ctx -Pattern $rest[0] -In ([string](Get-DocOpt $Options 'In')) -CaseSensitive ([bool](Get-DocOpt $Options 'CaseSensitive')) -Max $maxOpt
            }
            default {
                # `doc <файл> [запит]`: зміст, розділ, рядки замість sed -n.
                if ($cmd -and [System.IO.File]::Exists((Resolve-DocPath -Path $cmd -WorkDir $ctx.WorkDir))) {
                    if ($rest.Count -eq 0) { return Get-DocToc -Ctx $ctx -File $cmd -Level (& $level) }
                    return Get-DocSection -Ctx $ctx -File $cmd -Query ($rest -join ' ')
                }
                throw (New-DocException 'usage' $(if ($cmd) { "невідома команда або немає файла ""$cmd""" } else { 'потрібна команда або файл' }))
            }
        }
    } catch {
        $kind = $null
        if ($_.Exception -is [System.InvalidOperationException]) { $kind = $_.Exception.Data['DocKind'] }
        if ($kind -eq 'usage') {
            return New-DocResult -ErrLines @((Format-DocError -Message $_.Exception.Message), 'usage: doc -Help') -Code $script:DocExit.Usage
        }
        if ($kind -eq 'profile') {
            return New-DocResult -ErrLines @(Format-DocError -Message $_.Exception.Message) -Code $script:DocExit.NotChecked
        }
        throw
    }
}

Export-ModuleMember -Function Invoke-DocCommand, Get-DocUsage, Get-DocHelp, `
    Get-DocToc, Get-DocSection, Find-DocText, `
    New-DocContext, Format-DocError, New-DocResult
