// `kit session-check`: дешевий сигнал для старту сесії — без платформи, без ліцензії, без мережі, без запису.
// Читання сховищ джерел `truth: storage` стартують першими, разом (`start_reading`, кожне зі стелею 5 с), і лише
// потім — повний `check` тим самим контекстом (`check::run`, нічого не друкуючи). Причина порядку: `check` сам
// пробує каталог сховища зі своєю стелею, і на недосяжному хості дві послідовні стелі склались би в дві (#186);
// так вони перекриваються, і недоступне сховище коштує одну стелю. Помилки виклику — в колишньому порядку:
// спершу `check`, потім вибір джерел (тоді читання не стартують). Error `check` поза
// `check::MACHINE_STATE_CHECKS` — код 1 і сигнали не обчислюються (на `storage/*` з чужим комітом дата дзеркала
// нічого не означає), запущені читання не чекаються; знахідки стану машини (Уніка, її раннер) сигналів не блокують і
// друкуються поряд із ними. Далі для кожного джерела — сигнал (`signal::compute`): рядок джерела друкується, щойно
// його читання готове, у порядку маніфесту; `next:` — останнім.
//
// Коди (ADR-0021 п. 2, пріоритет 1 > 3 > 4 > 0): 1 — блокувальна помилка `check` чи `GitProblem` джерела;
// 3 — `partial-read` джерела або `check` дав «не перевірено» (стан не зелений); 4 — є крок (`NewInStorage` чи
// незлиті коміти); 0 — інакше. Серверне сховище (`server`) і сховище, що не відповіло, — стан машини, код 0.
//
// Вимкнене джерело `truth: storage` (план B1, рішення 7; спека §5.1.3а) — рядок `вимкнено: <ключ> — причина з
// маніфесту: "<reason>"` після рядків сигналів (і тоді, коли сигнали заблоковані помилкою `check`): без нього
// вимкнене дзеркало зникло б зі «Стану сховищ» безслідно. Сховище такого джерела не читається (його немає серед
// джерел контексту), код виходу воно не змінює. `reason` — уже санітизований префлайтом (`sanitize_reason`, у
// лапках): контекст хука агент читає як настанову kit, тож сирий текст причини сюди не потрапляє. Ключ вимкненого
// джерела — теж вільний текст (префлайт не звіряє його навіть із source-set): він іде через `sanitize_inline`.

use super::activity::{PendingReading, start_reading};
use super::signal::{Computed, SourceInput, compute};
use crate::check::{self, MACHINE_STATE_CHECKS};
use crate::config::yaml::eq_ci;
use crate::config::{Context, DisabledSource, Level, Truth, sanitize_inline, select_sources};
use std::io::Write;

/// Параметри виклику.
#[derive(Debug, Clone)]
pub struct Options {
    pub check: check::Options,
    pub as_json: bool,
}

fn header(ctx: &Context) -> String {
    match (&ctx.kind, &ctx.label) {
        (Some(kind), Some(label)) => format!("session-check — {} {label}", kind.as_str()),
        // Маніфесту не прочитано: без порожнього хвоста «—».
        _ => "session-check".to_string(),
    }
}

fn put(out: &mut dyn Write, line: &str) {
    // Помилка запису (закритий канал) нічого не змінює: код виходу від виводу не залежить.
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

/// Вимкнені джерела `truth: storage` за `-Workspace`/`-Source` у порядку маніфесту. `truth` — з маніфесту: у
/// контексті вимкнене джерело його не несе.
fn disabled_storage<'a>(ctx: &'a Context, opts: &check::Options) -> Vec<&'a DisabledSource> {
    let Some(manifest) = &ctx.manifest else {
        return Vec::new();
    };
    let workspace = opts.workspace.as_deref().filter(|w| !w.is_empty());
    let source = opts.source.as_deref().filter(|s| !s.is_empty());
    ctx.disabled_sources
        .iter()
        .filter(|d| workspace.is_none_or(|w| eq_ci(&d.workspace, w)))
        .filter(|d| source.is_none_or(|s| eq_ci(&d.key, s)))
        .filter(|d| {
            manifest
                .workspaces
                .iter()
                .find(|w| w.path == d.workspace)
                .and_then(|w| w.sources.iter().find(|s| s.key == d.key))
                .is_some_and(|s| s.truth == Truth::Storage)
        })
        .collect()
}

/// Рядок вимкненого джерела: ключ — через `sanitize_inline`, `reason` — як є (уже санітизований і в лапках).
fn disabled_line(d: &DisabledSource) -> String {
    format!(
        "вимкнено: {} — причина з маніфесту: {}",
        sanitize_inline(&d.key),
        d.reason
    )
}

/// Виконує команду: друкує в `out`, повертає код виходу. `Err` — лише помилка виклику (код 2).
pub fn run(ctx: &Context, opts: &Options, out: &mut dyn Write) -> Result<i32, check::UsageError> {
    run_with(ctx, opts, out, check::run, start_reading)
}

/// `run` зі швом: `check` і старт читання сховища задає викликач (тест підставляє проби, що висять).
#[doc(hidden)]
pub fn run_with<C, S>(
    ctx: &Context,
    opts: &Options,
    out: &mut dyn Write,
    check_run: C,
    start: S,
) -> Result<i32, check::UsageError>
where
    C: FnOnce(&Context, &check::Options) -> Result<check::Report, check::UsageError>,
    S: Fn(&str) -> PendingReading,
{
    let selected = select_sources(
        ctx,
        opts.check.workspace.as_deref(),
        opts.check.source.as_deref(),
        &[Truth::Storage],
    );
    // Усі читання стартують разом, до `check` і до першого очікування: стеля кожного рахується від його старту.
    let pending: Vec<PendingReading> = match &selected {
        Ok(sources) => sources
            .iter()
            .map(|s| start(s.storage_path.as_deref().unwrap_or("")))
            .collect(),
        Err(_) => Vec::new(),
    };
    let report = check_run(ctx, &opts.check)?;
    let is_machine = |f: &crate::config::Finding| MACHINE_STATE_CHECKS.contains(&f.check.as_str());
    let errors: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.level == Level::Error)
        .collect();
    let blocking = errors.iter().any(|f| !is_machine(f));
    // «Не перевірено» друкується завжди; решта warn — крім `storage-path`: недоступний каталог описує
    // сигнал джерела з порадою про накладку.
    let unchecked = |f: &crate::config::Finding| report.not_checked.contains(f);
    let warns: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.level == Level::Warn && (f.check != "storage-path" || unchecked(f)))
        .collect();
    let disabled = disabled_storage(ctx, &opts.check);

    if blocking {
        if opts.as_json {
            put(out, "[]");
        } else {
            put(out, &header(ctx));
            for e in &errors {
                put(out, &format!("[-] {}", e.message));
            }
            for w in &warns {
                if unchecked(w) {
                    put(out, &format!("[!] {}", w.message));
                }
            }
            for d in &disabled {
                put(out, &disabled_line(d));
            }
            put(
                out,
                "Сигнали не обчислювались: репозиторій суперечливий — спершу kit check.",
            );
            put(out, "next: kit check");
        }
        return Ok(1);
    }

    let sources = selected.map_err(check::UsageError)?;

    if !opts.as_json {
        put(out, &header(ctx));
        for e in errors.iter().filter(|f| is_machine(f)) {
            put(out, &format!("[-] {}", e.message));
        }
        for i in report
            .findings
            .iter()
            .filter(|f| f.level == Level::Info && f.check == "main-branch")
        {
            put(out, &format!("[i] {}", i.message));
        }
        for w in &warns {
            put(out, &format!("[!] {}", w.message));
        }
        // Усі storage-джерела вимкнені (сховища ще немає, ADR-0022) — «у маніфесті немає» суперечило б рядкам
        // «вимкнено:» нижче.
        if sources.is_empty() && disabled.is_empty() {
            put(out, "- джерел truth: storage у маніфесті немає.");
        } else if sources.is_empty() {
            put(out, "- увімкнених джерел truth: storage немає.");
        }
    }

    let root = std::path::Path::new(&ctx.repo_root);
    let mut computed: Vec<Computed> = Vec::new();
    for (src, reading) in sources.iter().zip(pending) {
        let reading = reading.wait();
        let branch = src
            .branch
            .clone()
            .unwrap_or_else(|| format!("storage/{}", src.key));
        let input = SourceInput {
            repo_root: root,
            key: &src.key,
            branch: &branch,
            storage_path: src.storage_path.as_deref().unwrap_or(""),
            main_branch: &ctx.main_branch,
        };
        let c = compute(&input, &reading);
        if !opts.as_json {
            put(out, &c.signal.text);
            // Відставання від origin — окремим рядком лише в людському виводі; у JSON це поле `OriginGap`.
            if let Some(gap) = c.signal.origin_gap.filter(|g| g.has_remote && g.behind > 0) {
                put(
                    out,
                    &format!(
                        "- {}: локальна гілка {} позаду origin на {} комітів — git fetch",
                        c.signal.key, c.signal.branch, gap.behind
                    ),
                );
            }
        }
        computed.push(c);
    }
    if !opts.as_json {
        for d in &disabled {
            put(out, &disabled_line(d));
        }
    }

    if opts.as_json {
        let signals: Vec<_> = computed.iter().map(|c| &c.signal).collect();
        // Серіалізація власної структури без ключів-мап не падає; запасний `[]` лише для повноти.
        let text = serde_json::to_string_pretty(&signals).unwrap_or_else(|_| "[]".to_string());
        put(out, &text);
    } else if let Some(step) = computed.iter().find_map(|c| c.step.as_deref()) {
        put(out, &format!("next: {step}"));
    }

    let code = if computed.iter().any(|c| c.signal.git_problem.is_some()) {
        1
    } else if computed.iter().any(|c| c.partial) || !report.not_checked.is_empty() {
        3
    } else if computed
        .iter()
        .any(|c| c.signal.new_in_storage || c.signal.unmerged_commits > 0)
    {
        4
    } else {
        0
    };
    Ok(code)
}
