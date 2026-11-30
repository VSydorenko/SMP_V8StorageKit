#Requires -Version 7
Set-StrictMode -Version Latest

Import-Module "$PSScriptRoot/Yaml.psm1"

# Словник truth і типові значення. Це єдине місце, де вони оголошені.
$script:TruthValues         = @('storage', 'dump', 'vendor', 'git', 'derived')
$script:DefaultStorageUser  = 'gitbot'
$script:DefaultMainBranch   = 'main'

function Assert-KitMapKeys {
    <#
    .SYNOPSIS
        Мапа має рівно дозволені ключі й усі обов'язкові. Невідомий ключ — зупинка з
        переліком дозволених: помилка в маніфесті не має проходити мовчки.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][AllowNull()]$Map,
        [Parameter(Mandatory)][string[]]$Allowed,
        [string[]]$Required = @(),
        [Parameter(Mandatory)][string]$Where
    )

    if ($Map -isnot [System.Collections.IDictionary]) {
        throw "$Where має бути мапою (ключ: значення)."
    }
    foreach ($r in $Required) {
        if (-not $Map.Contains($r)) { throw "$Where — бракує обов'язкового ключа '$r'." }
    }
    foreach ($k in @($Map.Keys)) {
        if ($Allowed -notcontains [string]$k) {
            # Ім'я невідомого ключа не друкується ніколи — у flow-мапі запис без ':' стає ключем цілком, і секрет
            # опиняється в ньому (password=X, password X, X). Друкуємо шлях до мапи, дозволені ключі й підказку.
            throw "$Where — містить невідомий ключ (ім'я не друкується). Дозволені: $($Allowed -join ', '). Перевірте пробіл після ':' і форму 'ключ: значення'."
        }
    }
}

function Assert-KitEntryHasValue {
    <#
    .SYNOPSIS
        Запис мапи накладки має значення; запис без значення (null) називається номером, а не іменем.
    .DESCRIPTION
        Ознака структурна, не текстова: у flow-мапі `{ dev: {…}, Secret123 }`, у `password=X` і в рядку `X:` блочної
        форми YAML робить ключем текст, який ключем не був, а значення в запису немає. Такий запис імені не
        друкує; запис зі значенням друкується іменем.
    #>
    [CmdletBinding()]
    param([AllowNull()]$Value, [Parameter(Mandatory)][int]$Index, [Parameter(Mandatory)][string]$Where)
    if ($null -eq $Value) {
        throw "$Where — запис №$Index без значення (ім'я не друкується). Перевірте пробіл після ':' і форму 'ключ: значення'."
    }
}

function Assert-KitStoragePathForm {
    <#
    .SYNOPSIS
        Шлях сховища має форму шляху сховища: X:\…, \…, tcp://…, http://…, https://….
    .DESCRIPTION
        Правило-властивість, а не пошук «поганого» тексту: пароль, що потрапив у поле шляху через
        друкарську помилку (password :X, password=X, password X, X), формі шляху не відповідає і
        відхиляється без друку значення. Відносний шлях сховища не приймається.
    #>
    [CmdletBinding()]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Path, [Parameter(Mandatory)][string]$Where)
    if ($Path -notmatch '^(?i:[A-Z]:\\|\\\\|tcp://|http://|https://)') {
        throw "$Where — шлях сховища має форму абсолютного шляху з диском (X:\…), UNC (\\сервер\…) або адреси tcp://…, http://…, https://… (значення не друкується). Перевірте пробіл після ':' і форму 'ключ: значення'."
    }
}

function ConvertTo-KitSafeReason {
    <#
    .SYNOPSIS
        Причина вимкнення джерела (reason маніфесту), придатна до виводу: один рядок, без сирих < > ", не довша за
        стелю, у лапках.
    .DESCRIPTION
        reason — вільний текст із репозиторію, а вивід kit і контекст хука агент читає як настанову kit. Керівні
        символи (Cc) і U+2028/U+2029 — пробіл, пробіли зливаються й обрізаються по краях; < > " — &lt; &gt; &quot;;
        стеля 200 символів після екранування (руни, не UTF-16: довший текст — 199 символів і «…»); результат у
        подвійних лапках. Копія rust/src/config/reason.rs (sanitize_reason); паритет — ConfigParity (disabledSources).
    #>
    [CmdletBinding()]
    param([Parameter(Mandatory)][AllowEmptyString()][string]$Reason)
    $flat = [regex]::Replace($Reason, '[\p{Cc}\u2028\u2029]', ' ')
    $flat = [regex]::Replace($flat, ' {2,}', ' ').Trim(' ')
    $escaped = $flat.Replace('<', '&lt;').Replace('>', '&gt;').Replace('"', '&quot;')
    $runes = @($escaped.EnumerateRunes())
    if ($runes.Count -gt 200) {
        $escaped = (-join @($runes[0..198] | ForEach-Object { $_.ToString() })) + [string][char]0x2026
    }
    '"' + $escaped + '"'
}

function Read-KitManifest {
    <#
    .SYNOPSIS
        Читає й валідує v8storagekit.yaml.
    .DESCRIPTION
        Маніфест не дублює структури — шляхи й типи описує v8project.yaml; тут лише truth
        кожного джерела й те, чого Unica не знає (сховище, дев-база). Звірка ключів sources
        з name: source-set-ів — робота Invoke-KitPreflight, не цього модуля.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Path,
        # Режим check: kitVersion не кидає, а лише виставляє HasKitVersion (за тією самою умовою — наявністю
        # ключа, незалежно від значення); решту маніфесту розбирає як завжди.
        [switch]$AllowKitVersion
    )

    $m = Read-KitYaml -Path $Path
    $where = "Маніфест $Path"
    $hasKitVersion = $false
    if ($m -is [System.Collections.IDictionary] -and $m.Contains('kitVersion')) {
        if (-not $AllowKitVersion) {
            throw ("$where — поле kitVersion прибрано: версію проєкту тримає .agents/kit.profile.json (v8storagekit.version); " +
                   'видаліть рядок і запустіть /v8storagekit:onboarding.')
        }
        $hasKitVersion = $true
        $rest = [ordered]@{}
        foreach ($k in @($m.Keys)) { if ([string]$k -cne 'kitVersion') { $rest[$k] = $m[$k] } }
        $m = $rest
    }
    Assert-KitMapKeys -Map $m -Allowed @('version', 'product', 'client', 'mainBranch', 'workspaces') `
        -Required @('version', 'workspaces') -Where $where

    if ([string]$m['version'] -ne '1') {
        throw "$where — version: $($m['version']) не підтримується; kit знає лише version: 1."
    }

    $hasProduct = $m.Contains('product')
    $hasClient  = $m.Contains('client')
    if ($hasProduct -eq $hasClient) {
        $state = if ($hasProduct) { 'вказано обидва' } else { 'не вказано жодного' }
        throw "$where — має бути рівно один із ключів product: або client: ($state)."
    }
    $label = if ($hasProduct) { [string]$m['product'] } else { [string]$m['client'] }
    if ([string]::IsNullOrWhiteSpace($label)) { throw "$where — значення product:/client: порожнє." }

    $mainBranch = $script:DefaultMainBranch
    if ($m.Contains('mainBranch')) {
        $mainBranch = [string]$m['mainBranch']
        if ([string]::IsNullOrWhiteSpace($mainBranch) -or $mainBranch -match '\s' -or $mainBranch.StartsWith('storage/')) {
            throw "$where — mainBranch: '$mainBranch' не схоже на ім'я гілки або лежить у просторі storage/, зарезервованому для дзеркал сховищ."
        }
    }

    $wsRaw = $m['workspaces']
    if ($wsRaw -isnot [System.Collections.IList] -or $wsRaw.Count -eq 0) {
        throw "$where — workspaces: має бути непорожнім списком."
    }

    $workspaces = [System.Collections.Generic.List[object]]::new()
    $seenPaths  = @{}
    foreach ($ws in $wsRaw) {
        Assert-KitMapKeys -Map $ws -Allowed @('path', 'sources') -Required @('path', 'sources') -Where "$where, елемент workspaces"
        $wsPath = ([string]$ws['path']).Trim()
        if (-not $wsPath -or $wsPath -match '[\\/]' -or $wsPath -eq '.' -or $wsPath -eq '..') {
            throw "$where — workspaces[].path '$wsPath' має бути ім'ям теки безпосередньо в корені репозиторію (без роздільників)."
        }
        if ($seenPaths.ContainsKey($wsPath)) { throw "$where — воркспейс '$wsPath' оголошено двічі." }
        $seenPaths[$wsPath] = $true

        $srcRaw = $ws['sources']
        if ($srcRaw -isnot [System.Collections.IDictionary] -or $srcRaw.Count -eq 0) {
            throw "$where, воркспейс '$wsPath' — sources: має бути непорожньою мапою «ключ джерела → опис»."
        }

        $sources = [System.Collections.Generic.List[object]]::new()
        foreach ($key in @($srcRaw.Keys)) {
            $src    = $srcRaw[$key]
            $swhere = "$where, воркспейс '$wsPath', джерело '$key'"
            Assert-KitMapKeys -Map $src -Allowed @('truth', 'storage', 'dump', 'enabled', 'reason') -Required @('truth') -Where $swhere

            $truth = [string]$src['truth']
            if ($script:TruthValues -notcontains $truth) {
                throw "$swhere — truth: '$truth' невідомий. Дозволені: $($script:TruthValues -join ', ')."
            }

            $storagePath = $null; $storageUser = $null; $dumpFrom = $null
            switch ($truth) {
                'storage' {
                    if (-not $src.Contains('storage')) { throw "$swhere — truth: storage потребує блоку storage: { path: … }." }
                    if ($src.Contains('dump'))         { throw "$swhere — truth: storage не поєднується з dump:." }
                    Assert-KitMapKeys -Map $src['storage'] -Allowed @('path', 'user') -Required @('path') -Where "$swhere, storage"
                    $storagePath = [string]$src['storage']['path']
                    if ([string]::IsNullOrWhiteSpace($storagePath)) { throw "$swhere — storage.path порожній." }
                    Assert-KitStoragePathForm -Path $storagePath -Where "$swhere, storage.path"
                    $storageUser = $script:DefaultStorageUser
                    if ($src['storage'].Contains('user') -and -not [string]::IsNullOrWhiteSpace([string]$src['storage']['user'])) {
                        $storageUser = [string]$src['storage']['user']
                    }
                }
                { $_ -in @('dump', 'vendor') } {
                    if (-not $src.Contains('dump')) { throw "$swhere — truth: $truth потребує блоку dump: { from: <ключ у infobases: накладки> }." }
                    if ($src.Contains('storage'))   { throw "$swhere — truth: $truth не поєднується зі storage:." }
                    Assert-KitMapKeys -Map $src['dump'] -Allowed @('from') -Required @('from') -Where "$swhere, dump"
                    $dumpFrom = [string]$src['dump']['from']
                    if ([string]::IsNullOrWhiteSpace($dumpFrom)) { throw "$swhere — dump.from порожній." }
                }
                'git' {
                    if ($src.Contains('storage') -or $src.Contains('dump')) {
                        throw "$swhere — truth: git означає, що зовнішнього джерела немає: ні storage:, ні dump: тут не буває."
                    }
                }
                'derived' {
                    if ($src.Contains('storage') -or $src.Contains('dump')) {
                        throw "$swhere — truth: derived означає похідний набір без зовнішнього джерела: ні storage:, ні dump: тут не буває."
                    }
                }
            }

            # enabled/reason: правила truth вище діють і для вимкненого джерела — зняти позначку можна без іншої правки.
            # enabled — лише YAML-булеве (рядок 'false' — помилка); enabled: false вимагає непорожнього reason, reason без
            # enabled: false — помилка. Значення в текст не потрапляють. Те саме правило — rust/src/config/manifest.rs.
            $enabled = $true
            if ($src.Contains('enabled')) {
                if ($src['enabled'] -isnot [bool]) {
                    throw "$swhere — enabled: має бути булевим значенням true або false без лапок (значення не друкується)."
                }
                $enabled = $src['enabled']
            }
            $reason = $null
            if ($src.Contains('reason')) { $reason = [string]$src['reason'] }
            if ($enabled -and $null -ne $reason) { throw "$swhere — reason: буває лише разом з enabled: false." }
            if (-not $enabled -and [string]::IsNullOrWhiteSpace($reason)) {
                throw "$swhere — enabled: false потребує непорожнього reason: — чому джерело вимкнене."
            }

            $sources.Add([pscustomobject]@{
                Key         = [string]$key
                Truth       = $truth
                StoragePath = $storagePath
                StorageUser = $storageUser
                DumpFrom    = $dumpFrom
                Enabled     = $enabled
                Reason      = $reason
            })
        }
        $workspaces.Add([pscustomobject]@{ Path = $wsPath; Sources = $sources.ToArray() })
    }

    [pscustomobject]@{
        Path       = (Resolve-Path -LiteralPath $Path).Path
        Version    = 1
        Kind       = $(if ($hasProduct) { 'product' } else { 'client' })
        Label      = $label
        MainBranch = $mainBranch
        Workspaces = $workspaces.ToArray()
        HasKitVersion = $hasKitVersion
    }
}

function Read-KitLocalOverlay {
    <#
    .SYNOPSIS
        Читає v8storagekit.local.yaml — гітігноровану накладку цієї машини.
    .DESCRIPTION
        Тут живуть усі локальні сутності kit: дев-бази, з яких лише читаємо; перевизначення
        шляхів сховищ; шаблон .dt для бази агента. Файл порожній або відсутній — законно:
        повертаються порожні таблиці. Дубльований ключ (дві бази під одним ім'ям) відхиляє
        сам парсер — це наступник запобіжника Read-V8LocalConnection.
    #>
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$Path)

    $result = [pscustomobject]@{ Path = $Path; Infobases = @{}; Storages = @{}; Workspaces = @{} }
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $result }

    $o = Read-KitYaml -Path $Path -AllowEmpty
    if ($null -eq $o) { return $result }
    $where = "Накладка $Path"
    Assert-KitMapKeys -Map $o -Allowed @('infobases', 'storages', 'workspaces') -Where $where

    if ($o.Contains('infobases')) {
        if ($o['infobases'] -isnot [System.Collections.IDictionary]) { throw "$where — infobases: має бути мапою «ім'я → { connection, user }»." }
        $idx = 0
        foreach ($name in @($o['infobases'].Keys)) {
            $idx++; $label = [string]$name
            $ib = $o['infobases'][$name]
            Assert-KitEntryHasValue -Value $ib -Index $idx -Where "$where, infobases"
            Assert-KitMapKeys -Map $ib -Allowed @('connection', 'user') -Required @('connection') -Where "$where, infobases.$label"
            $conn = [string]$ib['connection']
            if ([string]::IsNullOrWhiteSpace($conn)) { throw "$where — infobases.$label.connection порожній." }
            $user = ''
            if ($ib.Contains('user')) { $user = [string]$ib['user'] }
            $result.Infobases[[string]$name] = [pscustomobject]@{ Name = [string]$name; Connection = $conn; User = $user }
        }
    }

    if ($o.Contains('storages')) {
        if ($o['storages'] -isnot [System.Collections.IDictionary]) { throw "$where — storages: має бути мапою «ключ джерела → шлях або { path, user, password }»." }
        $idx = 0
        foreach ($key in @($o['storages'].Keys)) {
            $idx++; $label = [string]$key
            $v = $o['storages'][$key]
            Assert-KitEntryHasValue -Value $v -Index $idx -Where "$where, storages"
            $entry = [pscustomobject]@{ Path = $null; User = $null; Password = $null }
            if ($v -is [System.Collections.IDictionary]) {
                Assert-KitMapKeys -Map $v -Allowed @('path', 'user', 'password') -Where "$where, storages.$label"
                if ($v.Count -eq 0) { throw "$where — storages.$label порожній: вкажіть path, user або password." }
                foreach ($k in 'path', 'user', 'password') {
                    if ($k -eq 'path' -and $v.Contains($k) -and -not [string]::IsNullOrWhiteSpace([string]$v[$k])) {
                        Assert-KitStoragePathForm -Path ([string]$v[$k]) -Where "$where, storages.$label.path"
                    }
                    if ($v.Contains($k) -and -not [string]::IsNullOrWhiteSpace([string]$v[$k])) { $entry.($k.Substring(0,1).ToUpper() + $k.Substring(1)) = [string]$v[$k] }
                }
            } else {
                $p = [string]$v
                if ([string]::IsNullOrWhiteSpace($p)) { throw "$where — storages.$label порожній." }
                Assert-KitStoragePathForm -Path $p -Where "$where, storages.$label"
                $entry.Path = $p
            }
            $result.Storages[[string]$key] = $entry
        }
    }

    if ($o.Contains('workspaces')) {
        if ($o['workspaces'] -isnot [System.Collections.IDictionary]) { throw "$where — workspaces: має бути мапою «тека воркспейсу → { agentBase }»." }
        $idx = 0
        foreach ($wsPath in @($o['workspaces'].Keys)) {
            $idx++; $label = [string]$wsPath
            $ws = $o['workspaces'][$wsPath]
            Assert-KitEntryHasValue -Value $ws -Index $idx -Where "$where, workspaces"
            Assert-KitMapKeys -Map $ws -Allowed @('agentBase') -Where "$where, workspaces.$label"
            $template = $null
            if ($ws.Contains('agentBase')) {
                Assert-KitMapKeys -Map $ws['agentBase'] -Allowed @('template') -Where "$where, workspaces.$label.agentBase"
                if ($ws['agentBase'].Contains('template')) {
                    $template = [string]$ws['agentBase']['template']
                    # Порожній шаблон — помилка конфігу, а не «шаблону немає»: тихе читання як відсутнього створило б
                    # порожню базу замість відновлення з .dt. Значення в текст не потрапляє.
                    if ([string]::IsNullOrWhiteSpace($template)) { throw "$where — workspaces.$label.agentBase.template порожній: вкажіть правильний шлях до .dt; рішення прибрати шаблон — за людиною." }
                }
            }
            $result.Workspaces[[string]$wsPath] = [pscustomobject]@{ Path = [string]$wsPath; AgentBaseTemplate = $template }
        }
    }

    $result
}

function Save-KitOverlayAgentBase {
    <#
    .SYNOPSIS
        Записує workspaces.<ws>.agentBase.template у v8storagekit.local.yaml (створює файл, якщо його немає).
    .DESCRIPTION
        Коментарі накладки при перезаписі губляться — це файл машини, не спільний
        (той самий компроміс, що й у решти запису YAML у kit). Серіалізує через
        ConvertTo-KitYaml (Yaml.psm1), не голий ConvertTo-Yaml — див. коментар там:
        останній не гарантовано видимий із чужого модуля.
    #>
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$OverlayPath, [Parameter(Mandatory)][string]$WorkspacePath, [Parameter(Mandatory)][string]$Template)
    Import-KitYamlModule
    $doc = $null
    if (Test-Path -LiteralPath $OverlayPath -PathType Leaf) { $doc = Read-KitYaml -Path $OverlayPath -AllowEmpty }
    if ($null -eq $doc) { $doc = [ordered]@{} }
    if (-not $doc.Contains('workspaces') -or $doc['workspaces'] -isnot [System.Collections.IDictionary]) { $doc['workspaces'] = [ordered]@{} }
    if (-not $doc['workspaces'].Contains($WorkspacePath) -or $doc['workspaces'][$WorkspacePath] -isnot [System.Collections.IDictionary]) { $doc['workspaces'][$WorkspacePath] = [ordered]@{} }
    $ws = $doc['workspaces'][$WorkspacePath]
    if (-not $ws.Contains('agentBase') -or $ws['agentBase'] -isnot [System.Collections.IDictionary]) { $ws['agentBase'] = [ordered]@{} }
    $ws['agentBase']['template'] = $Template
    $yaml = ConvertTo-KitYaml -Data $doc
    Set-Content -LiteralPath $OverlayPath -Value $yaml -Encoding UTF8 -NoNewline
    Read-KitLocalOverlay -Path $OverlayPath | Out-Null   # перечитати — файл мусить проходити власну схему
}

function Resolve-KitInfobase {
    <#
    .SYNOPSIS
        Дев-база за ключем dump.from — з накладки, або зупинка з готовим блоком для вставки.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][AllowNull()]$Overlay,
        [Parameter(Mandatory)][string]$Name,
        [string]$OverlayPath = 'v8storagekit.local.yaml'
    )

    if ($null -eq $Overlay -or -not $Overlay.Infobases.ContainsKey($Name)) {
        throw ("Дев-базу '$Name' не описано в $OverlayPath під infobases: — додайте блок`n" +
               "infobases:`n  ${Name}:`n    connection: 'Srvr=<сервер>;Ref=<база>;'   # або File=<шлях>`n    user: '<користувач>'")
    }
    $Overlay.Infobases[$Name]
}

Export-ModuleMember -Function Assert-KitMapKeys, ConvertTo-KitSafeReason, Read-KitManifest, Read-KitLocalOverlay, Resolve-KitInfobase, Save-KitOverlayAgentBase
