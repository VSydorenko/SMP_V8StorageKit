# План блоку B1 — модель наборів (#152)

## Шапка

- **Статус:** чернетка на прийманні. Автор і архітектор — сесія `smp-v8storagekit-cd`; продуктові питання — власник.
- **Спека:** `docs/superpowers/specs/2026-11-27-workspace-sets-design.md` §3 (рядок B1), §4, §5.1, §6 — злито в `main`
  `e70cd31`. ADR-0022 (accepted). Issue блоку — #152, спеки — #154.
- **Якорі після X:** немає; план спирається на `main` `e70cd31`.
- **Режим робочої копії:** `worktree`, гілка `issue-152-workspace-sets-b1`, робоча копія `.worktrees/152-workspace-sets-b1`.
  Один PR виконання з `Closes #152`.
- **Спільні ресурси:** бази агента немає. `bin/kit.exe` перезбирає лише цей блок (B2 #153 — після злиття B1, блок D
  Rust не чіпає). На машині немає MSVC — збірка поставки йде через CI (`CLAUDE.md`, «Збірка `kit.exe` і Rust», шлях
  CI). PR зі зміною `bin/kit.exe` зливати `gh pr merge` і `git -C <головний checkout> pull --ff-only`, не `pr-gate land`.
- **Заборони:** файли блоку D (`tools/lib/KitDoc.psm1`, `tools/commands/kit-scan.psm1`, `.claude/skills/kit-dev/`,
  `skills/onboarding/references/process.md`, `skills/onboarding/references/glossary-adr-bootstrap.md`, `skills/close-block/`) не
  чіпати; спільні з D лише `plugin.json`, `CHANGELOG.md`, `skills/onboarding/references/upgrades.md`.

## Мета / Архітектура / Спека

**Мета.** Маніфест приймає вимкнене джерело (`enabled: false` + `reason`) і похідний набір (`truth: derived`); префлайт
пропускає вимкнені джерела, не знімаючи запобіжника на одруці ключа; `check`, `session-check`, `provision` і
`supply-marker` знають обидва стани; тексти й шаблони кажуть те саме.

**Архітектура.** Розбір маніфесту живе двічі: `rust/src/config/manifest.rs` і `tools/lib/Manifest.psm1`; префлайт — двічі:
`rust/src/config/preflight.rs` і `tools/lib/Preflight.psm1` (`Invoke-KitPreflight`, `Select-KitSources`). Їх паритет тримає
`tools/tests/ConfigParity.Tests.ps1` (`kit.exe config-preflight` проти PowerShell, випадки — `tools/tests/fixtures/ConfigParityCases.ps1`).
`check` і `session-check` — лише Rust (`rust/src/check/`, `rust/src/session_check/`); `provision`, `supply-marker` — PowerShell.

**Спека.** §5.1.1 схема, §5.1.2 префлайт, §5.1.3 `check`, §5.1.3а `session-check`, §5.1.4 `provision`, §5.1.5 тексти; §6.

## Глобальні обмеження

1. Наявні тести зелені; перевірка — за таблицею «Перевірка відповідає зміні» `CLAUDE.md`; `-Full` — лише задача 7.
2. Нові тести — зразок `Check.*`/`Sync.*`: справжня команда підпроцесом на `New-KitFakeRepo` (`Invoke-KitCommand`); Rust —
   unit-тести поруч із кодом. Кожна нова перевірка має контроль, на якому червоніє (мутація словами — в інваріантах).
3. Rust і PowerShell змінюються в одній задачі для того самого правила; `ConfigParity` зелений після кожної задачі, що
   торкається розбору чи префлайту. Нова відмінність Rust/PowerShell — лише як «відома відмінність» (глосарій), не
   мовчки.
4. Ворота Rust (`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`) зелені на кожному коміті
   зі зміною `rust/`. Pester чорною скринькою (`Check.*`, `SessionCheck.*`, `ConfigParity`) бере `bin/kit.exe` копії
   дерева (`Copy-KitTools` у `tools/tests/fixtures/KitFixtures.psm1`), тож у задачах 2–4 нову поведінку видно лише з
   локальною збіркою `cargo build --release`, покладеною в `bin/kit.exe` робочої копії для прогону. Вона в коміт не
   йде: коміти — явним переліком шляхів без `bin/kit.exe`. Передумова кожного такого прогону — зелений тест
   `KitExe.Tests.ps1` «робоче дерево: вбудований відбиток = обчислений з rust/» (він червоний на застарілій збірці);
   решта `KitExe` до задачі 7 червона — очікувано (не збірка поставки). Заперечне твердження чорної скриньки («немає
   `undeclared-source`», «проби немає») завжди в одному `It` зі ствердним (немає помилки `manifest`, є `source-disabled`
   чи рядок `вимкнено:`): старий розбирач відкидає `enabled`/`derived`, і заперечення на ньому було б зеленим.
   Бінарник поставки — один раз, у задачі 7.
5. Тексти для людини — українською, у стилі наявних (`<де> — <що не так>`); `reason` у вивід — лише через функцію
   санітизації (рішення 4).

## Рішення

| # | Рішення | Вплив на спеку |
| --- | --- | --- |
| 1 | Вимкнені джерела префлайт віддає окремим полем контексту `DisabledSources` (PowerShell) / `disabled_sources` (Rust) з полями воркспейс, ключ, `reason`; джерела контексту їх не містять. `config-preflight` друкує поле, і `ConfigParity` його порівнює. | немає (§5.1.2 — стан) |
| 2 | `-Source <ключ вимкненого>` — зупинка з текстом §5.1.2 у двох місцях вибору джерел: PowerShell `Select-KitSources` (`tools/lib/Preflight.psm1`, `throw`) і Rust `config::select_sources` (`rust/src/config/preflight.rs`, `Err` за `ctx.disabled_sources`) — його кличуть `session-check` (`session_check/command.rs`) і `config-preflight`, тож `ConfigParity` (випадки `Selects`) порівнює обидва тексти. У `check` ім'я `-Source` звіряє `validate_names` (`rust/src/check/mod.rs`) за маніфестом, де вимкнене джерело є, а `selected_sources` ковтає помилку `select_sources`: тому `validate_names` дає для вимкненого джерела той самий текст. Код виходу — наявне відображення кожної команди (PowerShell `throw` → 1, `UsageError` `check` → 2). Порівняння ключа — без регістру. Ключ, увімкнений в одному воркспейсі й вимкнений в іншому: без `-Workspace` — «у кількох воркспейсах» в усіх трьох місцях (як `validate_names` сьогодні); `unique-keys` (`rust/src/check/workspaces.rs`) рахує й вимкнені джерела `storage`, бо гілка `storage/<ключ>` стане спільною, щойно позначку знімуть. | §5.1.2 «зупинка» — код за наявним відображенням команди |
| 3 | `enabled` приймає лише YAML-булеве; рядок `"false"` — помилка розбору (як інші типи в `manifest.rs`, `assert_scalar`). | немає |
| 4 | Санітизація `reason` — функція Rust у модулі `config` (поруч із розбором маніфесту) і її PowerShell-копія в `tools/lib/Manifest.psm1`: згортання переводів рядка й керівних символів у пробіл, екранування `<`/`>`, стеля 200 символів за межею символу, лапки. Визначає обидві задача 2, бо там її вперше вживає зупинка `-Source`; далі кличуть `check` і `session-check`. Паритет копії: `config-preflight` друкує в `disabled_sources` уже санітизований `reason`, а PowerShell-контекст — так само, тож `ConfigParity` порівнює результат санітизації; випадок з багаторядковим `reason` і `<`/`>` — у `ConfigParityCases.ps1`. | §5.1.3а — стеля конкретизована (200) |
| 5 | `disabled-source-has-set` і `source-set-path-missing` — у `rust/src/check/workspaces.rs` поруч з `undeclared_sources` (той самий обхід source-set); `source-disabled` — там само. | немає |
| 6 | Похідний набір у `check/sources.rs`: гілка `vendor_tree` діє для `Vendor` і `Derived`; решта стражів за `truth` — лише для `Storage`/`Dump`/`Git`. Текст `vendor_tree` називає `truth` джерела, а не «vendor». | немає |
| 7 | `session-check`: рядок `вимкнено: <ключ> — причина з маніфесту: "<reason>"` у тексті виводу в розділі стану сховищ. JSON (`-AsJson`) не змінюється — лишається масивом сигналів (контракт `SessionCheck.Findings`; споживачів JSON поза тестами немає; рішення архітектора 2026-11-30 на розвилці задачі 4). Код виходу не змінюється. | немає |
| 8 | `provision`: «набори поза джерелами контексту» = source-set `v8project.yaml` мінус ключі джерел контексту (без регістру). `$pushSets` (`tools/commands/provision.psm1`, зараз будується лише за основи `vendor`) будується й тоді, коли цей перелік непорожній: ключі джерел контексту без `vendor` і `derived`, `CONFIGURATION` першим. `Get-KitProvisionSteps`, гілка `file-empty`, зараз ігнорує `$PushSets` і друкує голий `push {}` — за ненульового `$PushSets` друкує `push` на кожен набір без `force` (як нинішній `push {}`); інші гілки — наявний `$pushStep` з `force`. Перетин `workPath` — по всіх source-set `v8project.yaml`. | немає |
| 9 | Версія — наступний вільний patch лінії 2.0 на момент злиття (блок D теж бампає; хто зливає другим — перебазується). | немає |
| 10 | Задача 0 правит у спеці рядок `Issue: #133` на `Issue: #154` (issue спеки, заведений `track` після злиття). | шапка спеки |

## Інтерфейси

Блок B2 (#153) бере від B1 лише чергу на `bin/kit.exe`. Нові контракти для споживачів: поля `enabled`, `reason`, значення
`truth: derived` (`v8storagekit.yaml`); знахідки `source-disabled`, `disabled-source-has-set`, `source-set-path-missing`
(вивід `check`); рядок вимкненого джерела (`session-check`, лише текст); поле `disabled_sources` (`config-preflight`, внутрішній
контракт паритету).

## Інваріанти безпеки

1. **Одрук у ключі невимкненого джерела лишається помилкою.** Перевірка: ключ без source-set без `enabled: false` —
   зупинка префлайту в Rust і PowerShell (`ConfigParity`, `Preflight.Tests`). Мутація: префлайт пропускає будь-яке джерело
   без source-set — червоніє.
2. **`reason` без `enabled: false` і `enabled: false` без `reason` не проходять.** Перевірка: обидва — помилка розбору в
   обох мовах. Мутація: `reason` стає необов'язковим — червоніє.
3. **Вимкнене джерело не вимикає стражів дерева.** Перевірка: вимкнене `vendor`-джерело з оголошеним source-set і деревом
   без рядка `.gitignore` → `check` дає `error` `disabled-source-has-set` і код 1; ключ і набір у різному регістрі — теж
   `error`. Мутація: порівняння з урахуванням регістру чи пропуск правила — червоніє.
4. **Похідний набір іде гілкою стража `vendor`, а не стражів дерев у git.** Сьогодні `Derived` пішов би гілкою
   `!= Vendor` (`rust/src/check/sources.rs`, `check_source`), і `tree_not_ignored` дав би знахідку `gitignore` з тим самим
   кодом і словом `.gitignore` — протилежну за змістом. Перевірка: (а) похідне дерево з рядком `.gitignore` → жодної
   знахідки `gitignore`/`gitattributes`, немає тексту «має потрапляти в git» і `-text`; (б) без рядка `.gitignore` → текст
   `vendor_tree` з `truth: derived`. Мутація: `Derived` лишається в гілці `!= Vendor` (рішення 6 не реалізоване) —
   червоніє (а).
5. **`reason` не підробляє контекст хука.** Перевірка на вході-пастці (рішення 4): у виводі `session-check` один рядок,
   без сирого `<`/`>`, довжина ≤ стелі. Мутація: друк без санітизації — червоніє.

**Вхід-пастка для санітизації** — один `reason` на всі перевірки санітизації (unit-тести, випадок `ConfigParity` з
`-Source <вимкнене>`, чорна скринька `session-check`): багаторядковий блоковий скаляр, з керівним символом, з
`</v8storagekit>`, довший за 200 символів і з кириличними (багатобайтовими) символами на межі стелі. Звичайний `reason`
санітизації не доводить: на ньому паритет зелений і без неї.
6. **`provision` не вантажить поза джерелами.** Перевірка: воркспейс зі `storage`-основою, розширенням і похідним
   набором — у кожному виді бази (`file-empty`, `file-dt`, `server-existing`) кожен `push` має `sourceSet`, похідного
   серед них немає. Мутація: умова явного `sourceSet` лише для основи `vendor` (як зараз) — червоніє.
7. **Перетин `workPath` бачить усі набори.** Перевірка: `workPath` у дереві похідного набору → зупинка `provision` до
   створення бази. Мутація: перебір лише джерел контексту — червоніє.

## Задачі

| # | Задача | Після | Вага | Чому вага |
| --- | --- | --- | --- | --- |
| 0 | Звірка якорів, поправка шапки спеки | — | trivial | лише читання й один рядок спеки |
| 1 | Розбір маніфесту: `enabled`/`reason`, `truth: derived` (Rust і PowerShell) | 0 | risky | парсер у двох мовах, запобіжник одруку |
| 2 | Префлайт: вимкнені джерела, зупинка `-Source`, санітизація `reason` (Rust і PowerShell), паритет | 1 | risky | межа довіри: вільний текст у вивід і контекст хука |
| 3 | `check`: три знахідки, стражі похідного набору | 2 | risky | гейт: правило `error` і стражі `.gitignore` |
| 4 | `session-check`: рядок вимкненого джерела | 3 | risky | вільний текст у контекст хука кожної сесії |
| 5 | `provision` і `supply-marker` | 2 | standard | кроки Уніки, без запису в базу kit-ом |
| 6 | Тексти: шаблон маніфесту, онбординг (#11), `storage-rules`, `storage-and-git` | 3, 4, 5 | trivial | документи |
| 7 | Збірка `kit.exe` (CI), версія, журнал, `-Full`, рев'ю | 1–6 | standard | механічні кроки за `CLAUDE.md` |

Трасування «пункт спеки → задача»: §5.1.1 → 1; §5.1.2 → 2 (і 5 для `supply-marker`); §5.1.3 → 3; §5.1.3а → 4; §5.1.4 → 5;
§5.1.5 → 6, 7; §6 → інваріанти 1–7 у задачах 1–5; §3 done-when B1 → задачі 1–5 і 7.

## Задача 0

**Звірка якорів, поправка спеки.** Звірити з `HEAD` імена, які називає план: `assert_map_keys`, `assert_scalar`
(`rust/src/config/manifest.rs`), `Assert-KitMapKeys` (`tools/lib/Manifest.psm1`), `undeclared_sources`, `vendor_tree`,
`selected_sources` (`rust/src/check/`), `Get-KitProvisionSteps`, `Get-KitMissingOwnerSources`, `Get-KitAdoptedObjectCount`,
`New-KitOwnerMissingMessage` (`tools/commands/provision.psm1`), де саме `config-preflight` друкує контекст і як
`ConfigParityCases.ps1` описує випадок. Розбіжність — поправка плану комітом. Шапка спеки — рішення 10.

**Done-when:** абзац «Звірка» в журналі виконання; поправки плану й спеки закомічено. **Перевірка:** `doc anchors` плану й
спеки.

## Задача 1

**Розбір маніфесту.** Файли: `rust/src/config/manifest.rs`, `rust/src/config/mod.rs` (`Truth::Derived`, `as_str`, `parse`),
`tools/lib/Manifest.psm1` (`$script:TruthValues`, дозволені ключі, правила), тести. Спека §5.1.1, рішення 3.

**Done-when:** обидва розбирачі приймають `enabled: false` + `reason` і `truth: derived`; відхиляють `reason` без
`enabled: false`, `enabled: false` без `reason`, порожній `reason`, нелогічне `enabled`, `derived` зі `storage:` чи `dump:`;
вимкнене джерело проходить ті самі правила `truth`, що й увімкнене. Інваріант 2.

**Перевірка:** `cargo test` у `rust/`; `-Only Manifest,ConfigParity` (корпус хибних маніфестів `ConfigBadDir` поповнено
новими випадками).

## Задача 2

**Префлайт і санітизація `reason`.** Файли: `rust/src/config/preflight.rs` (`select_sources`, контекст,
`config-preflight`), модуль санітизації в `rust/src/config/`, `rust/src/check/mod.rs` (`validate_names`),
`tools/lib/Preflight.psm1`, `tools/lib/Manifest.psm1` (копія санітизації), `tools/tests/fixtures/ConfigParityCases.ps1`,
`tools/tests/fixtures/KitFixtures.psm1` (якщо `New-KitFakeRepo` потребує `derived`), тести. Спека §5.1.2, рішення 1, 2, 4.

**Done-when:** вимкнене джерело без source-set не зупиняє префлайт і потрапляє в `DisabledSources`; невимкнене без
source-set — зупинка, як зараз; `-Source <вимкнене>` — зупинка з санітизованим `reason` у `Select-KitSources`,
`config::select_sources` і `validate_names`; санітизація — unit-тести Rust (переводи рядка, керівні, `<`/`>`, стеля на
багатобайтових символах) і випадок `ConfigParity`; `kit sync` прев'ю на репозиторії
з вимкненим і звичайним джерелом обробляє звичайне (чорна скринька, моки раннера як у `Sync.*`). Інваріант 1.

**Перевірка:** `cargo test`; `-Only Preflight,ConfigParity,Sync.Guards,Check.Codes` плюс викликачі `Select-KitSources`
(`grep -rln 'Select-KitSources' tools/tests`); новий тест чорною скринькою `kit check -Source <вимкнене>` — ненульовий
код і текст з причиною (без нього зелений `ConfigParity` доводить лише `config-preflight`, а не `check`).

## Задача 3

**`check`.** Файли: `rust/src/check/workspaces.rs`, `rust/src/check/sources.rs`, тести Rust і
`tools/tests/Check.Manifest.Tests.ps1`, `tools/tests/Check.GitPolicy.Tests.ps1`. Спека §5.1.3, рішення 5, 6 (санітизація —
з задачі 2).

**Done-when:** `source-disabled` `[i]` з санітизованим `reason`; `disabled-source-has-set` `error` (без регістру);
`source-set-path-missing` `warn` з рецептом за `truth` (storage, vendor/dump, derived, незаявлений); похідний набір — без
`undeclared-source` і під стражем `.gitignore`. Інваріанти 3, 4.

**Перевірка:** `cargo test`; `-Only Check.Manifest,Check.GitPolicy,Check.Codes` з локальною збіркою (глобальне обмеження 4).

## Задача 4

**`session-check`.** Файли: `rust/src/session_check/command.rs` (чи `signal.rs` — за звіркою задачі 0), тести Rust і
`tools/tests/SessionCheck.Signals.Tests.ps1`, `tools/tests/SessionStartHook.Tests.ps1`. Спека §5.1.3а, рішення 7.

**Done-when:** вимкнене `storage`-джерело — рядок у тексті, `-AsJson` — той самий масив сигналів; сховище не читається (проби немає);
код виходу той самий, що без джерела; хук старту сесії несе рядок у контексті. Інваріант 5.

**Перевірка:** `cargo test`; `-Only SessionCheck.Signals,SessionCheck.Codes,SessionStartHook`.

## Задача 5

**`provision` і `supply-marker`.** Файли: `tools/commands/provision.psm1` (побудова `$pushSets`, `Get-KitProvisionSteps` —
гілка `file-empty`, перевірка перетину `workPath`, функції власника), `tools/commands/supply-marker.psm1`,
`tools/tests/Provision.Tests.ps1`, `tools/tests/SupplyMarker.Tests.ps1`. Спека §5.1.4, §5.1.2 (`supply-marker`), рішення 8.

**Done-when:** інваріанти 6 і 7; похідний набір не рахується власником і в кількості запозичених об'єктів;
`supply-marker -Source <похідний>` — зупинка «похідний набір: позначки поставки не буває»; без наборів поза джерелами кроки
`provision` побайтово ті самі, що на `main` (контроль регресії).

**Перевірка:** `-Only Provision,SupplyMarker` плюс викликачі змінених функцій.

## Задача 6

**Тексти.** Файли: `templates/v8storagekit.yaml.example`, `skills/onboarding/references/storage.md` (нове джерело без сховища
— вимкнене; «додати набір» — крок `-text`, #11; похідний набір), `skills/storage-rules/SKILL.md` (читання двох нових
знахідок і рядка `session-check`; межа 12000 символів — за потреби в `references/`), `docs/storage-and-git.md` («Маніфест і
накладка»). Спека §5.1.5.

**Done-when:** кожен файл описує стан §5.1 і посилається на ADR-0022, де читач спитає «чому»; старе формулювання «джерело
закоментувати» знайдено пошуком по всіх файлах Markdown і прибрано; `doc anchors` змінених файлів — без битих.

**Перевірка:** голий виклик `Run-Tests.ps1` (тести `Docs`: `Templates`, `Skills`, `PluginShape`).

## Задача 7

**Збірка `kit.exe`, версія, журнал, фінальна перевірка.** Файли: `bin/kit.exe`, `.claude-plugin/plugin.json`,
`CHANGELOG.md`, `skills/onboarding/references/upgrades.md`. Рішення 9.

- Запис журналу: що змінилось; чекліст — закоментовані джерела → `enabled: false` + `reason` (ознака — `kit check` дає
  `source-set-path-missing` чи джерело зникло з маніфесту), похідні набори під `undeclared-source` → `truth: derived`.
- `bin/kit.exe` — шлях CI: пуш гілки зі зміною `rust/` → артефакт `kit-exe` → `gh attestation verify` → старий файл убік →
  коміт бінарника окремо, без змін у `rust/`. Після нього — `-Only KitExe,SessionStartHook,SessionBoard,BinWrapper` і журнал
  Defender (`Get-MpThreatDetection`) без нових записів.

**Done-when:** `-Full` зелений один раз (питає людину); `doc anchors` змінених файлів — без битих; рев'ю гілки
`v8storagekit:review` без доведених blocker.

**Перевірка:** `-Full`.

## Задачі власника

Немає. Злиття PR — `gh pr merge` за правилом шапки.

## Підсумок аудиту

Ризик: питання 7 (гейт) «так», 1–6 «ні». Раунд 1 паралельно: Sonnet «план проти спеки й коду» і Opus «гейт без хибного
зеленого». Знайдено 6 major і 1 minor, 0 blocker, 0 security major; спростованих немає, кожну звірено з кодом.
Виправлено: санітизація `reason` (Rust і PowerShell) перенесена в задачу 2, її паритет — через `disabled_sources` у
`config-preflight`; зупинка `-Source` — у `config::select_sources` і `validate_names` (бо `selected_sources` ковтає
помилку) з чорною скринькою `check`; `provision` — побудова `$pushSets` і гілка `file-empty` названі явно; інваріант 4 —
мутація «`Derived` у гілці `!= Vendor`» і перевірка відсутності протилежного стража; передумова локальної збірки — тест
відбитка робочого дерева, заперечення в парі зі ствердженням; вхід-пастка санітизації. З «не перевірено» аудиту взято
ключ, вимкнений в одному воркспейсі й увімкнений в іншому (рішення 2). Раунд 2 не потрібен — тригера немає. Лишилось для
виконавця: нормалізація шляху в `source-set-path-missing` (відносний шлях, файл замість теки) — тест у задачі 3.
