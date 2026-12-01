# SDD ledger — plan: docs/superpowers/plans/2026-11-27-block-d-process.md
Ruling (task 0): ваги — контролером, без preflight-аудитора — контролер щойно аудитував план двома лінзами — ціна помилки: хибна вага однієї задачі, видима на рев'ю — вплив на спеку: немає
Task 0: dispatched (base 2166fd925d0ec8f06507959d8f76d49db6aefe07; model sonnet; weight standard)
Window (task 0): open 2166fd925d0ec8f06507959d8f76d49db6aefe07 at 2026-11-27T22:06:49.628Z; report 0 — dispatch
Ruling (task 0): рев'ю задачі 0 — контролер читає звіт: diff немає, лише виміри; рішення 4, 5, 5б підтверджено, план без змін; рішення 6 — теки в kit-scan через Get-KitProfileValue -Default — вплив на спеку: немає
Window (task 0): close 2166fd925d0ec8f06507959d8f76d49db6aefe07 at 2026-11-27T22:08:39.749Z — done
Task 0: complete (review controller)
Task 1: dispatched (base 2166fd925d0ec8f06507959d8f76d49db6aefe07; model opus; weight risky)
Window (task 1): open 2166fd925d0ec8f06507959d8f76d49db6aefe07 at 2026-11-27T22:08:44.469Z; report 0 — dispatch
Task 1: parked — PluginShape: тест версії червоний до бампу в задачі 7 — очікувано за обмеженням 5
Window (task 1): close 1a67d2783be8b0e1d5cb78078333aa9f78b30c32 at 2026-11-27T22:18:54.606Z — review
Task 1: review (commits 2166fd925d0ec8f06507959d8f76d49db6aefe07..1a67d2783be8b0e1d5cb78078333aa9f78b30c32)
Ruling (task 1): знахідка 1 рев'ю (ігнорований, але колись tracked шлях іде в пропуск) — виправляємо: виняток рішення 1 «колись у git — битий» має пріоритет над пропуском рішення 2; план так і задумував, порядок перевірок — деталь реалізації — ціна помилки: хибний зелений воріт у споживача з add -f — вплив на спеку: немає
Task 1: parked — minor: Test-DocNotFileLike — гілка «збій git → битий» без контролю; логіка правильна (рев'ю перевірило читанням і пробою 128)
Task 1: fix (round 1; type patch) — 2 major to fix — ігнорований колись tracked шлях іде в пропуск; гілка ігнорованої цілі відносного лінка без тесту
Window (task 1): open 1a67d2783be8b0e1d5cb78078333aa9f78b30c32 at 2026-11-27T22:21:45.610Z; report 8777 — fix
Window (task 1): close 1a8b50006862987349e18de2f67de3ea994278e6 at 2026-11-27T22:34:40.155Z — review
Task 1: review (commits 1a67d2783be8b0e1d5cb78078333aa9f78b30c32..1a8b50006862987349e18de2f67de3ea994278e6; round 1)
Task 1: parked — out of scope: shallow clone — git log не бачить коміту, колись tracked ігнорований шлях іде в пропуск; межа механізму
Task 1: complete (commits 2166fd925d0ec8f06507959d8f76d49db6aefe07..1a8b50006862987349e18de2f67de3ea994278e6; review clean; round 1)
Task 2: dispatched (base 1a8b50006862987349e18de2f67de3ea994278e6; model sonnet; weight standard)
Window (task 2): open 1a8b50006862987349e18de2f67de3ea994278e6 at 2026-11-27T22:36:46.033Z; report 0 — dispatch
Window (task 2): close 60c327ca8ab3a1301ed1668757ce79b606cb2cfc at 2026-11-28T01:45:35.276Z — review
Task 2: review (commits 1a8b50006862987349e18de2f67de3ea994278e6..60c327ca8ab3a1301ed1668757ce79b606cb2cfc)
Task 2: parked — minor: label за датою — дві спеки/спека й план з однією датою дають взаємні хибні label-збіги; шум, не втрата — сказати в описі PR
Task 2: fix (round 1; type patch) — 1 major to fix — порожні елементи переліку в -Only/-Ignore дають порожню альтернативу: -Only шум, -Ignore ховає все
Window (task 2): open 60c327ca8ab3a1301ed1668757ce79b606cb2cfc at 2026-11-28T01:48:14.111Z; report 2110 — fix
Window (task 2): close 10579de980bcbc298a5582c43f33d01e0586c3b5 at 2026-11-28T01:55:15.395Z — review
Task 2: review (commits 60c327ca8ab3a1301ed1668757ce79b606cb2cfc..10579de980bcbc298a5582c43f33d01e0586c3b5; round 1)
Ruling (task 2): minor повторного рев'ю (елемент із пробілів) підвищено до major — той самий клас, що знахідка 1: -Ignore 'x, ' ховає кожен рядок із пробілом; структурне правило замість латки: кожен елемент переліку обрізається Trim, порожній після обрізання відкидається — вплив на спеку: немає
Task 2: fix (round 2; type redesign) — 1 major to fix — елемент переліку лише з пробілів (і пробіли по краях) — Trim кожного елемента
Window (task 2): open 10579de980bcbc298a5582c43f33d01e0586c3b5 at 2026-11-28T01:57:31.151Z; report 3150 — fix
Task 2: parked — пауза 2026-11-30: раунд 2 закомічено контролером (6a5b53a), -Only Doc 16/16; повторне рев'ю раунду 2 і мутація Trim не виконані — перше, що робить наступна сесія
