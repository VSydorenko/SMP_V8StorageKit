# SDD ledger — plan: docs/superpowers/plans/2026-11-28-rust-phase4-r0-foundation.md
Ruling (task 0): ваги задач — preflight.md контролера без Opus-скану: парсери 3 і 4 читають власні файли плагіна й репозиторію без межі довіри, тож standard, не risky; 8 — risky — ціна помилки: зайвий раунд рев'ю — вплив на спеку: немає
Task 0: dispatched (base bdaf02ca7c91610cec70d0aff68346aff71644bd; model sonnet; weight trivial)
Window (task 0): open bdaf02ca7c91610cec70d0aff68346aff71644bd at 2026-11-28T07:05:32.993Z; report 0 — dispatch
Window (task 0): close bdaf02ca7c91610cec70d0aff68346aff71644bd at 2026-11-28T07:06:54.578Z — done
Task 0: complete (review controller) — звірка без розходжень; комітів немає
Task 2: dispatched (base bdaf02ca7c91610cec70d0aff68346aff71644bd; model sonnet; weight standard)
Window (task 2): open bdaf02ca7c91610cec70d0aff68346aff71644bd at 2026-11-28T07:06:58.751Z; report 0 — dispatch
Ruling (task 2): 3 тести config::agent_base червоні й на чистому BASE bdaf02c (виміряно в scratch, cargo test --lib agent_base: 5 passed, 3 failed) — середовище машини, не задача 2; ворота задач R0 — без цих трьох, доповідь архітектору — ціна помилки: пропущена регресія agent_base, але файл задачами R0 не змінюється — вплив на спеку: немає
Window (task 2): close 0f219f3f007fb3d383b778c4961e32644ee8f3f7 at 2026-11-28T07:12:51.629Z — review
Task 2: review (commits bdaf02ca7c91610cec70d0aff68346aff71644bd..0f219f3f007fb3d383b778c4961e32644ee8f3f7)
Task 3: dispatched (base 0f219f3f007fb3d383b778c4961e32644ee8f3f7; model sonnet; weight standard)
Window (task 3): open 0f219f3f007fb3d383b778c4961e32644ee8f3f7 at 2026-11-28T07:13:06.659Z; report 0 — dispatch
Task 2: parked — частина без перевіреного профілю: рецензія clean (0f219f3); перевірений профіль (інв. 5–6) — після злиття Ф3-B1, потім sdd resume 2
Ruling (task 3): розділ «Формат» CHANGELOG.md, що називає upgrade_hint місцем формату, правиться в задачі 7 разом з іншою документацією — ціна помилки: застарілий покажчик у документі — вплив на спеку: немає
Window (task 3): close 29f3acd1ad4c17bc737f31faa5df615d57063c79 at 2026-11-28T07:18:04.113Z — review
Task 3: review (commits 0f219f3f007fb3d383b778c4961e32644ee8f3f7..29f3acd1ad4c17bc737f31faa5df615d57063c79)
Task 4: dispatched (base 29f3acd1ad4c17bc737f31faa5df615d57063c79; model sonnet; weight standard)
Window (task 4): open 29f3acd1ad4c17bc737f31faa5df615d57063c79 at 2026-11-28T07:18:07.977Z; report 0 — dispatch
Window (task 4): close 5b3e836970a2f76020cd6df2c084e842d508595c at 2026-11-28T11:45:21.622Z — review
Task 4: review (commits 29f3acd1ad4c17bc737f31faa5df615d57063c79..5b3e836970a2f76020cd6df2c084e842d508595c)
Task 3: fix (round 1; type patch) — major: переповнена версія проєкту дає behind замість invalid (task-3-fix-1.md)
Window (task 3): open 5b3e836970a2f76020cd6df2c084e842d508595c at 2026-11-28T11:45:25.167Z; report 3091 — fix
Task 3: parked — пауза 2026-11-30: раунд 1 закомічено a36c9b4 без повторної рецензії; після відновлення — sdd review 3 (re-review), контроль мутацією
Task 4: parked — пауза 2026-11-30: рецензію задачі 4 перервано (втрата входу) — після відновлення sdd review 4 заново
