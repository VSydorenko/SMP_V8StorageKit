// Бібліотечна частина крейта kit: модулі, які перевіряють інтеграційні тести rust/tests/ (тест бінарного
// крейта не може імпортувати його модулі). Перенесені команди беруть їх звідси.

// `kit adopt`: гілка задачі приймає версію сховища заміною піддерева джерела.
pub mod adopt;
pub mod authors;
// Аудит репозиторію-споживача `kit check`.
pub mod case_guard;
pub mod ceiling;
pub mod check;

// Розбір сирих аргументів команди — та сама форма, що `ConvertFrom-KitArguments` (tools/lib/KitCli.psm1).
pub mod changelog;
pub mod cli;
// `kit codex-audit`: незалежний аудит локальним Codex CLI (#268, ADR-0027 п. 2).
pub mod codex_audit;
pub mod config;
// `kit dump`: дамп живої бази людини в дерево джерела (`truth: dump`/`vendor`).
pub mod dump;
// `kit doc` і `kit review-pack`: команди процесу (ADR-0027 п. 3).
pub mod doc;
// Хук Elicitation плагіна: автовідповідь на питання Уніки про перезапис бази агента (#289).
pub mod elicitation;
pub mod env_check;
pub mod gh;
pub mod git;
pub mod git_merge;
pub mod hooks;
// `kit kit-setup`: підключення проєкту до процесу (ADR-0027 п. 3).
pub mod kit_setup;
pub mod markdown;
pub mod ojson;
// `kit install-hooks`: хуки захисту storage/* у репозиторій-споживач.
pub mod install_hooks;
// Безпечний шлях роботи й єдине місце рекурсивного видалення тек (ADR-0023 п. 1).
pub mod path_safety;
// Платформа 1С (`1cv8.exe`, DESIGNER): єдине місце запуску; лише операції, які кличуть `verify` і `dump`.
pub mod platform;
pub mod pr_gate;
pub mod proc;
pub mod profile;
pub mod provision;
pub mod repo_path;
pub mod review_pack;
pub mod runner;
pub mod sdd;
pub mod sdd_ledger;
pub mod sdd_plan;
pub mod session_board;
pub mod session_check;
// Чисті функції хука старту сесії: токени, стеля, текст «Стан сховищ».
pub mod mirror;
pub mod session_hook;
pub mod storage_branch;
pub mod storage_report;
pub mod supply;
// `kit supply-marker`: позначка поставки вендора після повного pull Уніки.
pub mod supply_marker;
// `kit sync`: реплей нових версій сховища в гілку `storage/<ключ>`.
pub mod sync;
pub mod tree_backup;
pub mod tree_compare;
pub mod unica;
pub mod unica_step;
// `kit verify`: інваріант «<ref> ≡ сховище».
pub mod verify;

/// Хук паніки всього `kit.exe` (ADR-0014, ADR-0021 п. 5): невиловлена паніка друкує сталий текст без payload і місця.
/// Повідомлення паніки цитує дані (зріз рядка не на межі символу друкує сам рядок), а хук вклеює stderr у
/// контекст сесії. З `panic = "abort"` процес після хука завершується. Запис у stderr не панікує: помилку
/// запису проковтнуто.
pub const PANIC_TEXT: &str = "kit: ERROR внутрішня помилка";

pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|_| {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "{PANIC_TEXT}");
    }));
}
