# Передача — план docs/superpowers/plans/2026-11-28-b2-check-defects.md

Checkout <корінь репо>\.worktrees\153-check-defects, гілка issue-153-check-defects, HEAD 2d91a29. Журнал: <корінь репо>\.agents\sdd\2026-11-28-b2-check-defects\progress.md — прочитай його перед дією; довіряй йому й git log, а не пам'яті.
Почни з `sdd init docs/superpowers/plans/2026-11-28-b2-check-defects.md` у цьому checkout (прив'яже план), далі `sdd status`.

## Зроблено (1/5)
- Задача 0: complete (3aa7a3e6546ebdf328340861f6cff0d8a4a6e001..06386a863e26503a834e52610c44fa84869726e2)

## У роботі
- немає

## Відкрите (blocked, needs-context, fork, parked)
- Задача 1: parked (base 06386a86) — пауза 2026-11-30 за рішенням власника: WIP 2d91a29; виконавець зупинився на ліміті API; Pester на новому коді, рев'ю, bin/kit.exe не зроблено; cargo test: 3 падіння config::agent_base (модуль не змінювався, оточення, на базі не перевірено); локальна збірка — .agents/out/kit-b2-task1-local.exe

## Далі
- Відновлення задачі 1: свіжий виконавець (sonnet) з task-1-brief.md і WIP 2d91a29 як стартом — доробити, прогнати
  Rust-ворота й `-Only Check.GitPolicy` на локальній збірці, показати червоне без виправлення; потім `sdd review 1`
  (рев'ю opus, preflight.md). Звіту task-1-report.md немає: виконавець не дійшов до нього.
- Задачі 2 (risky, opus), 3 (standard) — за планом; задача 4 — після злиття B1 і повідомлення архітектора.
- Ваги й рішення про preflight — preflight.md і журнал.

- 3 падіння `config::agent_base` у `cargo test` — середовище машини, не задача: архітектор виміряв на `main` e70cd31
  у scratch (5 passed, 3 failed), 2026-11-30.

## Стан ресурсів
- Закомічено й запушено: 3aa7a3e (план), 06386a8 (задача 0), 2d91a29 (WIP задачі 1). Застейдженого немає.
- Draft-PR #177 — лише закладка, не на рев'ю.
- `bin/kit.exe` у дереві = HEAD; локальна збірка задачі 1 відсунута в .agents/out/kit-b2-task1-local.exe.
- На коміті 2d91a29 запобіжник «бінарник = джерело» червоний (rust/ змінено без перезбірки) — очікувано до задачі 4.
- Тимчасова тека виміру #139: .agents/out/b2-139-measure (можна прибрати).

## Питання до власника
- #139: чи маскувати ім'я невідомого ключа `infobases.origin` у виводі kit (раннер його цитує, kit передає дослівно,
  `Get-KitRunnerFailureText`). Стоїть у ранковому переліку архітектора; рішення «так» — окрема задача.
