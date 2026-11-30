# Бриф: Rust, фаза 4 — команди процесу (#55)

Спершу прочитай `.agents/briefs/overnight-common.md` — спільні правила ночі.

- **Обсяг:** тіло й коментарі #55 (`gh issue view 55 --comments`; зокрема вимога узгодити `upgrade_hint` хука старту
  сесії зі станом `no-version`), плюс #93 (один спосіб назвати корінь репозиторію для всіх команд — напр. `--repo`/`-C`)
  і #89 (`kit run-tests` — порт `run-tests` agent-kit 0.11; рівні для 1С — поза обсягом, тестовий контур відкладено
  власником). Попередні фази — ADR-0014, ADR-0021.
- **Перетин із блоком D (#115, `smp-v8storagekit-05`, іде зараз):** D змінює `tools/lib/KitDoc.psm1` (`doc anchors`,
  `doc refs`, `doc history`) і `tools/commands/kit-scan.psm1` (розділ `Decisions outside ADR`), онбординг і
  `close-block`. Спека фази 4 описує стан **після** D: план D — `docs/superpowers/plans/2026-11-27-block-d-process.md`
  на гілці `issue-115-block-d-process` (рішення 1–11). Код `doc` і `kit-scan` — лише після злиття D.
- **Процес цієї ночі:** `pr-gate start 55 rust-phase4` → `v8storagekit:spec` (аудит трьома лінзами) → `v8storagekit:plan`
  → прийняття архітектором. Задачі, що не торкаються `doc`/`kit-scan` і файлів фази 3, можна починати після
  прийняття плану; решта — після злиття D.
- **Межа з фазою 3 (#54, паралельна сесія):** спільні частини крейта (`main.rs` диспетчер, модуль `git`, `config`) —
  домовитись через архітектора; порядок злиття PR з `bin/kit.exe` — фаза 3 раніше.
- **Ризик:** `pr-gate` (злиття, push) і `sdd` — ворота процесу; `codex-audit` і `track` — зовнішні дії: інваріанти
  «ніколи не пушить main/base/`storage/*`», «ніколи force» — тести, що вміють упасти.
