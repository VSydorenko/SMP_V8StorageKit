# Спільна підготовка для розрізаних файлів SessionCheck.*.Tests.ps1 —
# спільне тіло BeforeAll цих файлів.
# Підключається DOT-SOURCE із BeforeAll кожного файлу, не Import-Module: перенесені
# хелпери користуються $TestDrive (Pester-змінна поточного тестового прогону) і
# function script:, а New-Repo кличе Merge-KitBranchInto, оголошений нижче
# у цій самій області — усередині модуля не видно ні того, ні того. Та сама пастка вкладеного
# Import-Module, яку описує великий коментар у KitFixtures.psm1 і docs/follow-ups.md §5.
#
# $PSScriptRoot тут — власна тека ЦЬОГО файлу (tools/tests/fixtures/), А НЕ виклика (як і в
# CheckSetup.ps1) — звідси подвійний "..": з tools/tests/ шлях до lib був би
# "$PSScriptRoot/../lib", а звідси, з fixtures/, треба на рівень глибше:
# "$PSScriptRoot/../../lib".
Import-Module (Resolve-Path "$PSScriptRoot/KitFixtures.psm1").Path -Force
# Злиття гілки дзеркала в main для фікстури: звичайний git merge у робочій копії (main вибрана), без хуків —
# фікстура зображає стан після `kit sync`, а не перевіряє його. Імена й параметри — ті, що мала PowerShell-функція.
function script:Merge-KitBranchInto {
    param([string]$RepoRoot, [string]$Branch, [string]$Into, [string]$Message, [switch]$AllowUnrelated)
    $mergeArgs = @('-C', $RepoRoot, 'merge', '--no-ff', '--no-verify', '-q', '-m', $Message)
    if ($AllowUnrelated) { $mergeArgs += '--allow-unrelated-histories' }
    $out = & git @mergeArgs $Branch 2>&1
    if ($LASTEXITCODE -ne 0) { throw "git merge $Branch у $Into завершився з кодом ${LASTEXITCODE}: $out" }
}
# Відбиток сховища (build/session-check/<Key>.json) пишемо напряму в тестах, без реального kit sync, щоб перевірити
# ГІЛКУ ВІДБИТКА session-check ізольовано від платформи. Форма — як у Rust (`rust/src/session_check/`): схема 1,
# дати у форматі 'o' (з таймзоною), pack-файли відсортовані за іменем.
function script:Write-KitStorageImprint {
    param([string]$RepoRoot, [string]$Key, [string]$StoragePath, [int]$Version)
    # Недоступний каталог (серверна адреса tcp://…) — порожній стан диска, як і в sync.
    $objFiles = @(); $packFiles = @()
    if (Test-Path -LiteralPath $StoragePath -PathType Container) {
        $objFiles = @(Get-ChildItem -LiteralPath (Join-Path $StoragePath 'data/objects') -Recurse -File -ErrorAction SilentlyContinue)
        $packFiles = @(Get-ChildItem -LiteralPath (Join-Path $StoragePath 'data/pack') -Recurse -File -ErrorAction SilentlyContinue)
    }
    $doc = [ordered]@{
        schema               = 1
        key                  = $Key
        storagePath          = $StoragePath
        version              = $Version
        readAtUtc            = (Get-Date).ToUniversalTime().ToString('o')
        latestObjectWriteUtc = if ($objFiles.Count) { ([datetime]($objFiles | Measure-Object -Property LastWriteTimeUtc -Maximum).Maximum).ToUniversalTime().ToString('o') } else { $null }
        packFiles            = @($packFiles | Sort-Object -Property Name | ForEach-Object {
                [ordered]@{ name = $_.Name; length = [int64]$_.Length; lastWriteUtc = $_.LastWriteTimeUtc.ToUniversalTime().ToString('o') }
            })
    }
    $path = Join-Path $RepoRoot "build/session-check/$Key.json"
    New-Item -ItemType Directory -Path (Split-Path -Parent $path) -Force | Out-Null
    ($doc | ConvertTo-Json -Depth 4) | Set-Content -LiteralPath $path -Encoding UTF8
}
$script:Kit = Copy-KitTools -Root (Join-Path $TestDrive 'kit')

# Фейкове сховище: 1cv8ddb.1CD + data/objects/* (типово) і опційно data/pack/* (-PackWrite).
# -NoObjectFile — сховище, де всю історію вже запаковано: data/objects лишається без
# жодного файла (запаковане сховище). Шлях підставляється
# накладкою (storages:).
function script:New-FakeStorage {
    param([string]$Name, [datetime]$ObjectsWrite, [datetime]$DbWrite, [datetime]$PackWrite, [switch]$NoObjectFile)
    $s = Join-Path $TestDrive "storage-$Name"
    if (-not $NoObjectFile) {
        New-Item -ItemType Directory -Path (Join-Path $s 'data/objects/ab') -Force | Out-Null
        $obj = Join-Path $s 'data/objects/ab/cdef.bin'; Set-Content -LiteralPath $obj -Value 'obj'
        (Get-Item $obj).LastWriteTimeUtc = $ObjectsWrite.ToUniversalTime()
    } else {
        New-Item -ItemType Directory -Path $s -Force | Out-Null
    }
    $db  = Join-Path $s '1cv8ddb.1CD'; Set-Content -LiteralPath $db -Value 'db'
    (Get-Item $db).LastWriteTimeUtc = $DbWrite.ToUniversalTime()
    # $PSBoundParameters.ContainsKey, не "$PackWrite -ne $null": [datetime] непорожній за
    # замовчуванням (DateTime.MinValue, не $null), а Nullable[datetime]-параметр, який
    # реально отримав значення, боксується як гола System.DateTime (правило CLR для
    # Nullable<T>), тож .Value на ньому впав би "cannot call a method on a null-valued
    # expression" — той самий зразок, що New-KitFakeRepo (-ManifestText) у KitFixtures.psm1.
    if ($PSBoundParameters.ContainsKey('PackWrite')) {
        New-Item -ItemType Directory -Path (Join-Path $s 'data/pack') -Force | Out-Null
        $pack = Join-Path $s 'data/pack/1.pack'; Set-Content -LiteralPath $pack -Value 'pack'
        (Get-Item $pack).LastWriteTimeUtc = $PackWrite.ToUniversalTime()
    }
    $s
}
function script:New-Repo {
    param([string]$Name, [string]$StoragePath, [datetime]$MirrorDate, [switch]$NoMirror, [switch]$Merge)
    $repo = New-KitFakeRepo -Root (Join-Path $TestDrive $Name) -OverlayText "storages:`n  Alpha_SMB: '$StoragePath'" -WithHooks -WithGitattributes -WithGitignore
    if (-not $NoMirror) {
        $stamp = $MirrorDate.ToString('yyyy-MM-ddTHH:mm:ss')
        $env:GIT_AUTHOR_DATE = $stamp; $env:GIT_COMMITTER_DATE = $stamp
        try { Add-KitFakeStorageCommit -Repo $repo -Branch 'storage/Alpha_SMB' -RepoPath 'Alpha_SMB/cfe/src' -FileName 'a.xml' -Trailers @('Storage-Source: Alpha_SMB', 'Storage-Version: 1') }
        finally { Remove-Item Env:GIT_AUTHOR_DATE, Env:GIT_COMMITTER_DATE -ErrorAction SilentlyContinue }
        if ($Merge) { Merge-KitBranchInto -RepoRoot $repo -Branch 'storage/Alpha_SMB' -Into 'main' -Message 'перше' -AllowUnrelated | Out-Null }
    }
    # Слід фікстури: worktree remove прибирає wt, а порожню build/sync лишає — щоб твердження
    # «session-check не створює тек» перевіряло команду, а не фікстуру.
    Remove-Item -LiteralPath (Join-Path $repo 'build') -Recurse -Force -ErrorAction SilentlyContinue
    $repo
}
# Тонка обгортка над спільним Invoke-KitCommand (KitFixtures.psm1) — та сама форма
# виклику (session-check -RepoRoot $Repo @More), той самий Output/ExitCode, що й раніше.
function script:Invoke-SessionCheck {
    param([string]$Repo, [string[]]$More = @())
    Invoke-KitCommand -Kit $script:Kit -Command 'session-check' -Repo $Repo -More $More
}
$script:Old = [datetime]'2026-01-10T10:00:00'
$script:New = [datetime]'2026-02-20T10:00:00'
