# Бриф: блок B2 «Дефекти `check`, процесів і `adopt`» (#153)

Спершу прочитай `.agents/briefs/overnight-common.md` — спільні правила ночі.

- **Спека:** `docs/superpowers/specs/2026-11-27-workspace-sets-design.md` §3 (рядок B2), §4 (нормалізація шляху — власник B2),
  §5.2, §6 — злито в `main` `e70cd31` (шапку `Issue: #154` B1 поправляє у своїй гілці; тобі не чіпати). Issue блоку — #153.
- **Обсяг:** #134 (спільна нормалізація шляху для трьох місць), #135 (хвіст виводу раннера на межі стелі, системна тека
  для `taskkill`, перший рядок stderr git у сигналі `session-check`), #139 (задача 0 — вимір раннера на невідомому ключі
  `infobases.origin`; знахідка, якщо буде, — лише кількість, без імен і значень), #59 (фільтр поставки в резервній
  копії `adopt`), версія.
- **Процес:** `pr-gate start 153 check-defects` від `origin/main` → `v8storagekit:plan` (аудит за ризиком) → прийняття
  плану архітектором (повідомлення з HEAD і файлом плану) → `v8storagekit:execute` → `v8storagekit:review` → PR з
  `Closes #153`.
- **Перетин з B1 (#152, іде паралельно):** B1 правит `rust/src/check/workspaces.rs`, `rust/src/check/sources.rs`,
  `rust/src/check/mod.rs` (`validate_names`), `rust/src/config/`, `rust/src/session_check/` (рядок вимкненого джерела),
  `tools/lib/Preflight.psm1`, `tools/lib/Manifest.psm1`, `tools/commands/provision.psm1`, `supply-marker.psm1`. Твої
  файли — `rust/src/check/local.rs`, `rust/src/hooks.rs`, `rust/src/runner.rs`, `rust/src/proc.rs`, `GitProblem` у
  `rust/src/session_check/`, `tools/lib/TreeBackup.psm1`, `tools/commands/adopt.psm1`. Страж vendor для `path: ..`
  (#134 п. 2) живе в `rust/src/check/sources.rs` — правка мала, конфлікт з B1 розв'яжеш перебазуванням після злиття B1.
- **Злиття:** після B1 (правило 3 спільних): перебазування на `main`, нова CI-збірка `bin/kit.exe`, `-Full`, повідомлення
  архітектору.
