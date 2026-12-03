// `kit sync` (перенос `tools/commands/sync.psm1`, ADR-0027 п. 3, #247): реплей нових версій кожного джерела
// `truth: storage` у гілку `storage/<ключ>`. Поведінка, тексти й коди виходу — як у PowerShell-версії (відомі
// дефекти #60/#61/#138 не виправляються). Платформу запускає лише модуль `platform`, git — `git`, раннер — `runner`.
//
// Прив'язки ІБ до сховища (bind/unbind) не переносяться: у PowerShell-версії `Enter-KitStorageBind` і
// `Exit-KitStorageBind` були порожніми кроками (`ConfigurationStorageNeedsBind = $false` — UpdateCfg основної
// конфігурації прив'язки не потребує, вимір спайку); kit у сховище не пише, запобіжник у rust/tests/git_guard.rs
// відхиляє такі операції в модулі `platform`.
//
// Коди виходу: 0 — готово; 1 — зупинка (push дзеркала не вдався чи помилка); 4 — злиття в основну гілку не вдалось
// (дзеркало оновлено, є що повторити). Рядки `ЗУПИНКА` друкуються останніми, після них `next:` немає.

use crate::authors::{self, AuthorMap};
use crate::config::{Context, Source, Truth, select_sources};
use crate::git;
use crate::git_merge::{merge_branch_into, merged_into, on_main_branch};
use crate::mirror::{self, NETWORK_GUARD};
use crate::path_safety::{assert_build_path, remove_directory};
use crate::platform::{self, CheckoutError, Designer, Installed, Repository, Roots, Target};
use crate::storage_branch::{self, restore_mirror_step};
use crate::storage_report::{self, VersionRecord};
use crate::unica_step::{
    AlignOp, AlignStep, NextStep, align_step, write_align_step, write_align_stops, write_stop_lines,
};
use crate::verify::{
    agent_platform, agent_release, installed_runner, platform_version_from_path, source_infobase,
};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const COMMAND: &str = "sync";

pub struct Options {
    pub workspace: Option<String>,
    pub source: Option<String>,
    pub apply: bool,
    pub max_versions: i64,
    pub merge_main: bool,
    pub from_version: Option<i64>,
    pub from_latest: bool,
    pub merge_into: Option<String>,
    pub dump_platform: Option<String>,
    pub for_version: Option<i64>,
    pub skip_version: Option<i64>,
    /// Шлях до раннера Уніки; порожній — із реєстру плагінів.
    pub runner_path: Option<PathBuf>,
    /// Корені платформ: `-PlatformRoot` (x64) і `-PlatformRootX86`; без них — типові (як `dump`).
    pub platform_root: Option<PathBuf>,
    pub platform_root_x86: Option<PathBuf>,
    /// Стаб розширення для запасного шляху (`tools/assets/empty-extension` у теці плагіна).
    pub stub_path: PathBuf,
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn eq_ci(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `Sort-KitSyncSources`: усередині воркспейсу першою CONFIGURATION — після неї в базі агента остання версія
/// основної конфігурації, і розширення вивантажуються на ній. Воркспейси й розширення — у порядку маніфесту.
pub fn sort_sources<'a>(sources: &[&'a Source]) -> Vec<&'a Source> {
    let mut order: Vec<&str> = Vec::new();
    for s in sources {
        if !order.iter().any(|w| eq_ci(w, &s.workspace)) {
            order.push(&s.workspace);
        }
    }
    let mut out = Vec::new();
    for ws in order {
        out.extend(
            sources
                .iter()
                .filter(|s| eq_ci(&s.workspace, ws) && s.type_name == "CONFIGURATION"),
        );
        out.extend(
            sources
                .iter()
                .filter(|s| eq_ci(&s.workspace, ws) && s.type_name != "CONFIGURATION"),
        );
    }
    out
}

/// `Format-KitPlatformList`: рядок на розрядність — «  x64: 8.3.27.1644 (основна), 8.3.25.1445». «Основна» — за
/// збігом шляху (не за версією: x86 тієї самої версії основною не є).
pub fn format_platform_list(platforms: &[Installed], main_path: &str) -> Vec<String> {
    if platforms.is_empty() {
        return vec!["  (жодної)".to_string()];
    }
    let mut archs: Vec<&str> = Vec::new();
    for p in platforms {
        if !archs.contains(&p.arch) {
            archs.push(p.arch);
        }
    }
    archs.sort_unstable();
    archs
        .into_iter()
        .map(|arch| {
            let items: Vec<String> = platforms
                .iter()
                .filter(|p| p.arch == arch)
                .map(|p| {
                    if !main_path.is_empty() && eq_ci(&p.path.display().to_string(), main_path) {
                        format!("{} (основна)", p.version)
                    } else {
                        p.version.clone()
                    }
                })
                .collect();
            format!("  {arch}: {}", items.join(", "))
        })
        .collect()
}

/// Збій вивантаження версії основною платформою ПІСЛЯ успішного UpdateCfg — дані для тексту зупинки.
pub struct DumpStop<'a> {
    pub key: &'a str,
    pub branch: &'a str,
    pub version: u64,
    pub main_path: &'a str,
    pub output: &'a str,
    pub last_committed: Option<u64>,
    pub pending_skip: Option<i64>,
}

/// `New-KitDumpStopMessage`: текст зупинки «основна платформа не вивантажує версію» з виходами. Збій переліку
/// платформ (`installed` = `Err`) не ховає відповіді платформи: текст виходить усе одно.
pub fn dump_stop_message(s: &DumpStop, installed: &Result<Vec<Installed>, String>) -> String {
    let n = s.version;
    let key = s.key;
    let main_ver = platform_version_from_path(Path::new(s.main_path));
    let mirror = match s.last_committed {
        Some(l) => format!("лишається на версії {l}"),
        None => "лишається без версій".to_string(),
    };
    let mut lines: Vec<String> = vec![
        format!(
            "Версію {n} основної конфігурації '{key}' основна платформа {main_ver} не вивантажує."
        ),
        format!("Дзеркало {} {mirror}; часткового коміту немає.", s.branch),
        format!("Платформа відповіла: {}", s.output),
    ];
    match installed {
        Err(e) => lines.push(format!("(перелік платформ недоступний: {e})")),
        Ok(list) => {
            lines.push("Встановлені платформи:".to_string());
            lines.extend(format_platform_list(list, s.main_path));
        }
    }
    if let Some(p) = s.pending_skip {
        // Пропуск N активний і коміту ще не було — команди для N+1 відхилила б перевірка -ForVersion/-SkipVersion.
        lines.push(format!(
            "Пропуск версії {p} активний, але версія {n} у цьому ж прогоні теж не вивантажується: поєднання пропуску {p} з вивантаженням іншою платформою чи з пропуском {n} у 1.3.1 не підтримується."
        ));
        lines.push(format!(
            "Пропуск версії {p} не відбувся (коміту з Storage-Skipped немає); дзеркало лишилось на версії {}. Рішення — за людиною.",
            s.last_committed.map(|l| l.to_string()).unwrap_or_default()
        ));
        return lines.join("\n");
    }
    let mut others: Vec<&str> = Vec::new();
    if let Ok(list) = installed {
        for p in list {
            if !eq_ci(&p.version, &main_ver) && !others.contains(&p.version.as_str()) {
                others.push(&p.version);
            }
        }
    }
    if !others.is_empty() {
        lines.push("Вивантажити цю версію іншою платформою (зі згоди людини):".to_string());
        for o in others {
            lines.push(format!(
                "  kit sync -RepoRoot . -Source {key} -Apply -DumpPlatform {o} -ForVersion {n}"
            ));
        }
    } else if installed.is_ok() {
        lines.push(
            "Інших платформ в оточенні немає — встановіть іншу версію або пропустіть версію."
                .to_string(),
        );
    }
    lines.push("Якщо жодна платформа не вивантажує — пропустити версію явно:".to_string());
    lines.push(format!(
        "  kit sync -RepoRoot . -Source {key} -Apply -SkipVersion {n}"
    ));
    lines.join("\n")
}

#[derive(Default)]
struct Acc {
    merge_failed: bool,
    transferred: bool,
    align_steps: Vec<AlignStep>,
    push_stops: Vec<String>,
}

struct Run<'a> {
    ctx: &'a Context,
    opts: &'a Options,
    root: PathBuf,
    roots: Roots,
    into: String,
    has_for: bool,
    has_skip: bool,
    runner: Option<PathBuf>,
    platform_by_ws: HashMap<String, PathBuf>,
    main_platform_version: Option<String>,
    authors: AuthorMap,
}

pub fn run(ctx: &Context, opts: &Options) -> Result<i32, String> {
    let mut next = NextStep::default();
    let mut acc = Acc::default();
    let Some((sources, mut run)) = prepare(ctx, opts)? else {
        return Ok(0);
    };

    let loop_result = run.process(&sources, &mut acc, &mut next);

    // Друк підсумку — у «finally»: виняток у пізнішому джерелі не має губити крок, уже потрібний агентові від
    // попередніх наборів. Виняток і код виходу — незмінні.
    say("");
    let blocked: Vec<&AlignStep> = acc
        .align_steps
        .iter()
        .filter(|s| s.op == AlignOp::Blocked)
        .collect();
    if !blocked.is_empty() {
        let sets: Vec<&str> = blocked.iter().map(|s| s.source_set.as_str()).collect();
        let mut line = format!(
            "Дзеркала оновлено, але вирівнювання не завершено для: {} — див. ЗУПИНКА нижче.",
            sets.join(", ")
        );
        if acc.merge_failed {
            line.push_str(
                " Злиття в основну гілку теж не вдалось (код виходу 4) — див. повідомлення вище.",
            );
        }
        say(&line);
    } else if acc.merge_failed {
        if acc.transferred {
            say(
                "Дзеркала оновлено, але злиття в основну гілку не вдалось — див. повідомлення вище.",
            );
        } else {
            say(
                "Нових версій не було, але злиття в основну гілку не вдалось — див. повідомлення вище.",
            );
        }
    } else if !acc.push_stops.is_empty() {
        say("Push дзеркала в origin не виконано — див. ЗУПИНКА нижче.");
    } else if loop_result.is_ok() {
        say("Готово.");
    }
    write_align_stops(&acc.align_steps, &mut next, &say);
    write_stop_lines(&acc.push_stops, &mut next, &say);
    loop_result?;
    // Після ЗУПИНКА і після винятку рядка немає (ADR-0014).
    if let Some(line) = next.line() {
        say(&line);
    }
    Ok(if !acc.push_stops.is_empty() {
        1
    } else if acc.merge_failed {
        4
    } else {
        0
    })
}

type Prepared<'a> = Option<(Vec<&'a Source>, Run<'a>)>;

/// Усе до першого джерела: перевірки параметрів (безкоштовні, ДО звернення до джерел чи платформи), вибір джерел,
/// основна платформа для `-DumpPlatform`, fetch, попередження, мапінг авторів. Помилка тут — без підсумку.
fn prepare<'a>(ctx: &'a Context, opts: &'a Options) -> Result<Prepared<'a>, String> {
    if opts.from_version.is_some() && opts.from_latest {
        return Err("Параметри -FromVersion і -FromLatest взаємовиключні — вкажіть лише один спосіб визначити початкову версію першого реплею.".to_string());
    }
    if let Some(f) = opts.from_version
        && f <= 0
    {
        return Err(format!(
            "Значення -FromVersion має бути додатним номером версії сховища, отримано: {f}."
        ));
    }
    let dump_platform = opts
        .dump_platform
        .as_deref()
        .filter(|d| !d.trim().is_empty());
    let has_dump = dump_platform.is_some();
    let has_for = opts.for_version.is_some();
    let has_skip = opts.skip_version.is_some();
    if has_dump != has_for {
        return Err("Параметри -DumpPlatform і -ForVersion вживаються лише разом: платформа і версія, яку вона вивантажує.".to_string());
    }
    if let Some(f) = opts.for_version
        && f <= 0
    {
        return Err(format!(
            "Значення -ForVersion має бути додатним номером версії сховища, отримано: {f}."
        ));
    }
    if let Some(s) = opts.skip_version
        && s <= 0
    {
        return Err(format!(
            "Значення -SkipVersion має бути додатним номером версії сховища, отримано: {s}."
        ));
    }
    if has_skip && has_dump {
        return Err("Параметри -SkipVersion і -DumpPlatform/-ForVersion взаємовиключні: версію або вивантажує інша платформа, або її пропущено.".to_string());
    }
    let source_arg = opts.source.as_deref().filter(|s| !s.is_empty());
    if (has_dump || has_skip) && source_arg.is_none() {
        return Err("Параметри -DumpPlatform/-ForVersion і -SkipVersion діють на одне джерело — вкажіть -Source <ключ>.".to_string());
    }

    let root = PathBuf::from(&ctx.repo_root);
    let into = opts
        .merge_into
        .clone()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| ctx.main_branch.clone());
    let selected = select_sources(
        ctx,
        opts.workspace.as_deref(),
        source_arg,
        &[Truth::Storage],
    )?;
    let sources = sort_sources(&selected);
    if sources.is_empty() {
        say(
            "У маніфесті (з урахуванням -Workspace/-Source) немає джерел із truth: storage — синхронізувати нічого.",
        );
        return Ok(None);
    }
    for src in &sources {
        if src.type_name != "CONFIGURATION" && src.type_name != "EXTENSION" {
            return Err(format!(
                "Джерело '{}' має тип {} — сховища конфігурацій для нього не буває; truth: storage лише для CONFIGURATION і EXTENSION.",
                src.key, src.type_name
            ));
        }
        if has_dump && src.type_name != "CONFIGURATION" {
            return Err(format!(
                "-DumpPlatform для розширення '{}' не підтримується в 1.3.1: вивантаження іншою платформою — лише для основної конфігурації.",
                src.key
            ));
        }
    }

    let mut run = Run {
        ctx,
        opts,
        root: root.clone(),
        roots: Roots::new(opts.platform_root.clone(), opts.platform_root_x86.clone()),
        into,
        has_for,
        has_skip,
        runner: opts.runner_path.clone(),
        platform_by_ws: HashMap::new(),
        main_platform_version: None,
        authors: AuthorMap::new(),
    };

    if let Some(dp) = dump_platform {
        // «Основна платформа» для -DumpPlatform — платформа раннера воркспейсу єдиного джерела.
        let runner = run.runner_exe()?;
        let installed = platform::installed_for_dump(&run.roots, Some(dp)).unwrap_or_default();
        let dump_ws = ctx
            .workspaces
            .iter()
            .find(|w| eq_ci(&w.path, &sources[0].workspace))
            .ok_or_else(|| {
                format!(
                    "Воркспейсу '{}' немає в контексті маніфесту — джерело '{}' нікуди не прив'язане.",
                    sources[0].workspace, sources[0].key
                )
            })?;
        let main_path = agent_platform(&runner, &dump_ws.project.directory)?;
        run.platform_by_ws
            .insert(dump_ws.path.to_lowercase(), main_path.clone());
        let main_text = main_path.display().to_string();
        if !installed.iter().any(|p| eq_ci(&p.version, dp)) {
            return Err(format!(
                "Платформи {dp} в оточенні немає.\nВстановлені платформи:\n{}",
                format_platform_list(&installed, &main_text).join("\n")
            ));
        }
        let main_version = platform_version_from_path(&main_path);
        if eq_ci(dp, &main_version) {
            return Err(format!(
                "-DumpPlatform {dp} — це і є основна платформа: вона цю версію й не вивантажила. Оберіть іншу встановлену платформу."
            ));
        }
        run.main_platform_version = Some(main_version);
    }

    // Fetch нічого не змінює, а без нього дзеркало, що відстало від origin, читається як «сховище попереду».
    // Недоступна мережа чи відсутній remote — попередження: репозиторій без origin легальний.
    let mut args: Vec<&str> = NETWORK_GUARD.to_vec();
    args.extend(["fetch", "--quiet", "--no-tags", "origin"]);
    let fetch = git::run(&root, &args, None, true).map_err(|e| e.to_string())?;
    if fetch.code != 0 {
        say(&format!(
            "  УВАГА: git fetch origin не вдався (код {}) — стан origin може бути застарілим.",
            fetch.code
        ));
    }

    // Розширення без основної конфігурації воркспейсу, що йде під storage, вивантажуватимуться на тому стані, що
    // зараз у базі агента. Не зупинка.
    let mut seen: Vec<&str> = Vec::new();
    for s in &sources {
        if !seen.iter().any(|w| eq_ci(w, &s.workspace)) {
            seen.push(&s.workspace);
        }
    }
    for ws_name in seen {
        let Some(ws) = ctx.workspaces.iter().find(|w| eq_ci(&w.path, ws_name)) else {
            continue;
        };
        let cfg: Vec<&str> = ws
            .sources
            .iter()
            .filter(|s| s.type_name == "CONFIGURATION" && s.truth == Truth::Storage)
            .map(|s| s.key.as_str())
            .collect();
        let here: Vec<&&Source> = sources
            .iter()
            .filter(|s| eq_ci(&s.workspace, ws_name))
            .collect();
        if !cfg.is_empty()
            && here.iter().any(|s| s.type_name == "EXTENSION")
            && !here.iter().any(|s| s.type_name == "CONFIGURATION")
        {
            say(&format!(
                "  УВАГА: основну конфігурацію '{}' (truth: storage) у цьому прогоні не синхронізовано — контекст вивантаження розширень воркспейсу '{ws_name}' той, що зараз у базі агента. Повний прогін: kit sync -Workspace {ws_name}.",
                cfg.join(", ")
            ));
        }
    }

    run.authors = authors::read_author_map(&root.join("AUTHORS"))?;
    Ok(Some((sources, run)))
}

impl Run<'_> {
    /// Шлях раннера: явний, інакше — ліниво з реєстру плагінів Уніки.
    fn runner_exe(&mut self) -> Result<PathBuf, String> {
        if self.runner.is_none() {
            self.runner = Some(installed_runner(&self.root)?);
        }
        Ok(self.runner.clone().unwrap_or_default())
    }

    fn process(
        &mut self,
        sources: &[&Source],
        acc: &mut Acc,
        next: &mut NextStep,
    ) -> Result<(), String> {
        for src in sources {
            self.sync_source(src, acc, next)?;
        }
        Ok(())
    }

    /// `Invoke-KitMainMerge`: перше злиття дзеркала в цільову гілку. Невдача злиття не скасовує реплею: дзеркало
    /// вже оновлено, і людина може повторити злиття командою з підказки.
    fn main_merge(&self, src: &Source) -> Result<bool, String> {
        let root = &self.root;
        let branch = src.branch.clone().unwrap_or_default();
        let into = &self.into;
        let mut retry = format!("kit sync -Source {} -Apply -MergeMain", src.key);
        if *into != self.ctx.main_branch {
            retry.push_str(&format!(" -MergeInto {into}"));
        }
        if !storage_branch::branch_exists(root, into)? {
            say(&format!(
                "  Гілки '{into}' ще немає — злиття пропущено. Створіть її (перший коміт) і повторіть: {retry}"
            ));
            return Ok(false);
        }
        // Запобіжник: ПЕРШЕ злиття в гілку без маніфесту — майже напевно не та гілка.
        if !merged_into(root, &branch, into)? {
            let spec = format!("{into}:v8storagekit.yaml");
            let probe = git::run(root, &["cat-file", "-e", &spec], None, true)
                .map_err(|e| e.to_string())?;
            if probe.code != 0 {
                say(&format!(
                    "  Злиття не виконано: у гілці '{into}' v8storagekit.yaml немає — це перше злиття {branch}, і маніфест живе на іншій гілці. Злийте в гілку, де лежить маніфест: kit sync -Source {} -Apply -MergeMain -MergeInto <гілка>.",
                    src.key
                ));
                say("  Дзеркало оновлено.");
                return Ok(false);
            }
        }
        let message = format!("sync: злиття {branch} у {into}");
        match merge_branch_into(root, &branch, into, &message, true) {
            Ok(m) => {
                if m.outcome == crate::git_merge::Outcome::Merged {
                    say(&format!("  Злито в {into} ({}): {}", m.via, short(&m.sha)));
                } else {
                    say(&format!("  {into} уже містить {branch}."));
                }
                Ok(true)
            }
            Err(e) => {
                say(&format!("  Злиття в {into} не виконано: {e}"));
                say(&format!("  Дзеркало оновлено. Повторити злиття: {retry}"));
                Ok(false)
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn sync_source(
        &mut self,
        src: &Source,
        acc: &mut Acc,
        next: &mut NextStep,
    ) -> Result<(), String> {
        let root = self.root.clone();
        let opts = self.opts;
        let branch = src.branch.clone().unwrap_or_default();
        let storage_path = src.storage_path.clone().unwrap_or_default();
        let storage_user = src.storage_user.clone().unwrap_or_default();
        say("");
        say(&format!(
            "Джерело:    {}/{} ({})",
            src.workspace, src.key, src.type_name
        ));
        say(&format!(
            "Сховище:    {storage_path} (користувач {storage_user})"
        ));
        say(&format!("Гілка:      {branch}"));
        if !Path::new(&storage_path).exists() {
            return Err(format!(
                "Каталог сховища не знайдено: {storage_path}. Перевизначте його в v8storagekit.local.yaml під storages: {}.",
                src.key
            ));
        }
        // Дзеркало лише на origin (#101): реплей з нуля дав би другу історію сховища. Зупинка до бази й платформи.
        if storage_branch::remote_only(&root, &branch)? {
            return Err(format!(
                "Локальної гілки {branch} немає, але є origin/{branch} — реплей з нуля дав би другу історію сховища. Відновіть дзеркало: {}, і повторіть sync.",
                restore_mirror_step(&branch)
            ));
        }

        // Дамп — у базі агента, не в тимчасовій ІБ зі стабом; запобіжник «це не дев-база людини» критичний: UpdateCfg
        // замінює конфігурацію в базі. Він дешевий і стоїть до створення робочої теки.
        let (ws, agent) = source_infobase(self.ctx, src)?;

        // Навмисно без перехоплення: вершина storage/* без числового Storage-Version — порушення інваріанту дзеркала.
        let last = storage_branch::last_storage_version(&root, &branch)?;
        let mut mirror_note = "гілки ще немає — реплей усіх версій зі звіту".to_string();
        if let Some(l) = last {
            mirror_note = format!("версія {l}");
        } else if opts.from_latest {
            mirror_note =
                "гілки ще немає — перший реплей лише з ОСТАННЬОЇ версії звіту (-FromLatest)"
                    .to_string();
        } else if let Some(f) = opts.from_version {
            mirror_note = format!(
                "гілки ще немає — перший реплей зі звіту, починаючи з версії {f} (-FromVersion)"
            );
        }
        say(&format!("Дзеркало:   {mirror_note}"));

        if let Some(l) = last
            && (opts.from_version.is_some() || opts.from_latest)
        {
            return Err(format!(
                "Гілка {branch} не порожня — вершина вже має трейлер Storage-Version: {l}. -FromVersion і -FromLatest визначають, ЗВІДКИ почати ПЕРШИЙ реплей порожньої гілки; на непорожній гілці дозаливку веде звичайний sync (за потреби — -MaxVersions)."
            ));
        }

        // Робоча тека джерела — з нуля на кожен запуск. Worktree від перерваного прогону спершу знімаємо з реєстрації.
        let sync_root = root.join("build").join("sync");
        let work_dir = sync_root.join(&src.key);
        assert_build_path(
            &work_dir,
            &sync_root,
            &root,
            &format!("робоча тека джерела {}", src.key),
        )?;
        let stale_wt = work_dir.join("wt");
        if stale_wt.exists() {
            let p = stale_wt.display().to_string();
            let r = git::run(&root, &["worktree", "remove", "--force", &p], None, true)
                .map_err(|e| e.to_string())?;
            if r.code != 0 {
                say(&format!(
                    "  УВАГА: не вдалося зняти реєстрацію worktree '{p}' від перерваного прогону (код {}) — теку прибере наступний крок, але запис у git worktree list може лишитись осиротілим.",
                    r.code
                ));
            }
        }
        let prune =
            git::run(&root, &["worktree", "prune"], None, true).map_err(|e| e.to_string())?;
        if prune.code != 0 {
            say(&format!(
                "  УВАГА: git worktree prune завершився кодом {} — застарілі реєстрації worktree могли не прибратись.",
                prune.code
            ));
        }
        remove_directory(&work_dir)?;
        std::fs::create_dir_all(&work_dir).map_err(|e| format!("'{}': {e}", work_dir.display()))?;

        let mut ib_switch = agent.ib_switch.clone();
        let mut ib_user = agent.user.clone();
        let mut ib_password = agent.password.expose().to_string();
        let mut fallback = false;
        say(&format!(
            "База агента: {ib_switch} (воркспейс {})",
            agent.workspace
        ));
        let runner = self.runner_exe()?;
        let ws_key = agent.workspace.to_lowercase();
        if !self.platform_by_ws.contains_key(&ws_key) {
            let p = agent_platform(&runner, &ws.project.directory)?;
            self.platform_by_ws.insert(ws_key.clone(), p);
        }
        let v8_path = self
            .platform_by_ws
            .get(&ws_key)
            .cloned()
            .unwrap_or_default();
        say(&format!(
            "Платформа:  {} (обрав раннер)",
            platform_version_from_path(&v8_path)
        ));
        // agent release — перед кожною пакетною операцією в базі агента; released:false — норма.
        agent_release(&runner, &ws.project.directory)?;
        say("Читаю історію сховища...");

        let is_extension = src.type_name == "EXTENSION";
        let target = Target {
            key: &src.key,
            workspace: &src.workspace,
            is_extension,
        };
        let repo = Repository {
            path: &storage_path,
            user: &storage_user,
            password: src.storage_password.expose(),
        };
        let report_path = work_dir.join("storage-report.mxl");
        let read_versions =
            |switch: &str, user: &str, password: &str| -> Result<Vec<VersionRecord>, String> {
                let d = Designer {
                    v8_path: &v8_path,
                    ib_switch: switch,
                    user,
                    password,
                };
                platform::storage_report(&d, &repo, &target, &report_path)?;
                storage_report::read_report(&report_path)
            };
        let all = match read_versions(&ib_switch, &ib_user, &ib_password) {
            Ok(v) => v,
            Err(e) => {
                // Розширення, якого ще немає в базі агента, — не зупинка, а весь прогін джерела у тимчасовій
                // порожній ІБ із заглушкою. Лише EXTENSION; будь-яка інша помилка звіту — зупинка.
                if !is_extension || !platform::is_extension_not_found(&e) {
                    return Err(e);
                }
                let build = root.join("build");
                ib_switch = platform::create_extension_infobase(
                    &v8_path,
                    &work_dir.join("ib"),
                    &src.key,
                    &self.opts.stub_path,
                    &work_dir,
                    &root,
                    Some(&build),
                )?;
                ib_user = String::new();
                ib_password = String::new();
                fallback = true;
                say(&format!(
                    "  УВАГА: розширення '{}' ще немає в базі агента — прогін у тимчасовій ІБ із заглушкою, без власника. Формат історичних комітів може відрізнятися (GUID замість імен у посиланнях); після злиття й push Уніки з \"force\":true для цього розширення (його ще немає в пам'яті раннера, звичайний push відповів би no_memory) наступні версії підуть у базі агента. База агента в цьому прогоні не змінюється.",
                    src.key
                ));
                read_versions(&ib_switch, &ib_user, &ib_password)?
            }
        };
        let max_version = all.iter().map(|v| v.version).max();
        say(&format!(
            "У сховищі версій: {}, максимальна: {}",
            all.len(),
            max_version.map_or_else(|| "немає".to_string(), |m| m.to_string())
        ));

        // Відбиток — ОДРАЗУ після звіту, ДО гілки «нових версій немає»: саме для неактивного сховища він і потрібен.
        // Збій запису кешу машини — лише попередження.
        if let Some(m) = max_version
            && let Err(e) = mirror::write_imprint(&root, &src.key, &storage_path, m)
        {
            say(&format!(
                "  УВАГА: не вдалося записати відбиток сховища (build/session-check/{}.json): {e}",
                src.key
            ));
        }

        let mut skip_show: Option<VersionRecord> = None;
        let max_n = usize::try_from(opts.max_versions).unwrap_or(0);
        let pending: Vec<VersionRecord> = if self.has_for || self.has_skip {
            // І -ForVersion, і -SkipVersion — лише для ПЕРШОЇ неперенесеної версії, тож дивимось на перелік без
            // -MaxVersions. Усі зупинки — до першого UpdateCfg і до перевірки авторів.
            let pending_all =
                mirror::pending_versions(&all, last, 0, opts.from_version, opts.from_latest)?;
            let (opt_name, wanted) = match (opts.for_version, opts.skip_version) {
                (Some(f), _) => (format!("-ForVersion {f}"), f),
                (None, s) => (
                    format!("-SkipVersion {}", s.unwrap_or_default()),
                    s.unwrap_or_default(),
                ),
            };
            if pending_all.is_empty() {
                return Err(format!(
                    "{opt_name}: неперенесених версій немає — застосувати нічого."
                ));
            }
            if pending_all[0].version != wanted {
                return Err(format!(
                    "{opt_name}: це не перша неперенесена версія — вона {}. Версію можна вивантажити іншою платформою чи пропустити лише тоді, коли вона наступна в черзі дзеркала.",
                    pending_all[0].version
                ));
            }
            let mut pending = pending_all.clone();
            if self.has_skip {
                if pending_all.len() < 2 {
                    return Err(format!(
                        "-SkipVersion {wanted}: пропуск можливий, лише коли у звіті є версія після {wanted} — дочекайтесь її."
                    ));
                }
                skip_show = Some(pending_all[0].clone());
                pending = pending_all[1..].to_vec();
            }
            if max_n > 0 {
                pending.truncate(max_n);
            }
            pending
        } else {
            mirror::pending_versions(&all, last, max_n, opts.from_version, opts.from_latest)?
        };
        let mut gap_pending: Vec<VersionRecord> = pending.clone();
        if let Some(s) = &skip_show {
            gap_pending.insert(0, s.clone());
        }
        if let Some(gap) = mirror::version_gap_note(&gap_pending, last) {
            say(&format!("  {gap}"));
        }

        if pending.is_empty() {
            say("Нових версій немає — дзеркало синхронне зі сховищем.");
            // Дзеркало могло лишитись попереду origin від попереднього прогону — push стосується стану гілки.
            let pushed = mirror::mirror_push(&root, &branch, opts.apply, &say)?;
            if let Some(stop) = pushed.stop {
                acc.push_stops.push(stop);
            }
            if opts.merge_main && opts.apply && last.is_some() && !self.main_merge(src)? {
                acc.merge_failed = true;
            }
            return Ok(());
        }

        // Автор — на логін АБО на конкретну версію (спільний логін в AUTHORS не вносять).
        let missing = authors::unattributed(&self.authors, &src.key, &pending);
        if !missing.is_empty() {
            say("");
            say(
                "Невідомі автори — додайте в AUTHORS перед прогоном (рядок на логін, АБО рядок на кожну версію, якщо під логіном різні люди):",
            );
            let mut groups: Vec<(String, Vec<&VersionRecord>)> = Vec::new();
            for v in &missing {
                let name = if v.user.trim().is_empty() {
                    String::new()
                } else {
                    v.user.clone()
                };
                match groups.iter_mut().find(|(n, _)| eq_ci(n, &name)) {
                    Some((_, items)) => items.push(v),
                    None => groups.push((name, vec![v])),
                }
            }
            for (login, items) in &groups {
                let shown = if login.is_empty() {
                    "<порожній у звіті>"
                } else {
                    login
                };
                say(&format!("  логін «{shown}» — версій {}:", items.len()));
                if login.is_empty() {
                    say("    логін у звіті порожній — лише рядок на кожну версію:");
                } else {
                    say(&format!("    {login}=Ім'я <пошта>"));
                    say(
                        "    якщо за цим логіном різні люди — замість рядка вище, по рядку на кожну версію:",
                    );
                }
                for v in items {
                    say(&format!("    {}#{}=Ім'я <пошта>", src.key, v.version));
                }
                say("    що це за версії:");
                for v in items {
                    let first = v
                        .first_comment_line()
                        .map(|f| format!(", «{f}»"))
                        .unwrap_or_default();
                    say(&format!(
                        "      версія {}, {}{first}",
                        v.version,
                        v.timestamp.short()
                    ));
                }
            }
            return Err("Синхронізацію зупинено через невідомих авторів.".to_string());
        }

        say("");
        say(&format!("До перенесення версій: {}", pending.len()));
        let shown: Vec<&VersionRecord> = skip_show.iter().chain(pending.iter()).collect();
        for v in shown {
            let is_skipped = skip_show.as_ref().is_some_and(|s| s.version == v.version);
            // Для пропущеної версії автор не потрібен — Resolve-Author на ній міг би зупинити.
            let author_name = if is_skipped {
                "—".to_string()
            } else {
                authors::resolve_author(&self.authors, &v.user, &src.key, v.version)?.name
            };
            let first = v
                .first_comment_line()
                .unwrap_or_else(|| format!("Версія сховища {}", v.version));
            let mark = if is_skipped {
                "  ← буде пропущено".to_string()
            } else if opts.for_version == Some(v.version) {
                format!(
                    "  ← платформою {}",
                    opts.dump_platform.clone().unwrap_or_default()
                )
            } else {
                String::new()
            };
            say(&format!(
                "  v{:<4} {}  {:<22} {first}{mark}",
                v.version,
                v.timestamp.short(),
                author_name
            ));
        }

        if !opts.apply {
            say("");
            say("Це попередній перегляд. Для виконання додайте -Apply.");
            return Ok(());
        }

        // Шлях обраної платформи — до worktree й до першого UpdateCfg: відсутня платформа зупиняє дешево.
        let alt_v8 = mirror_alt(&self.roots, opts)?;
        let wt = mirror::new_worktree(&root, &branch, &work_dir.join("wt"))?;
        let mut shifted = false;
        let outcome = self.apply_source(
            src,
            &ApplyCtx {
                wt: &wt,
                work_dir: &work_dir,
                branch: &branch,
                pending: &pending,
                last,
                v8_path: &v8_path,
                alt_v8: alt_v8.as_deref(),
                designer_ib: &ib_switch,
                ib_user: &ib_user,
                ib_password: &ib_password,
                repo: &repo,
                target: &target,
                fallback,
                workspace: &agent.workspace,
            },
            &mut shifted,
            acc,
        );

        // Крок для КОЖНОГО зсунутого набору: зсунутий, щойно почалось перше оновлення бази агента (shifted), а не за
        // кількістю перенесених версій — UpdateCfg міг пройти, а дамп впасти. Друкується й коли обробка джерела
        // кинула помилку (помилка летить далі незмінною): інакше база тримала б версію сховища, а git — іншу.
        if shifted && !fallback {
            let on_main = on_main_branch(&root, &self.ctx.main_branch);
            let step = align_step(src, on_main, &self.ctx.main_branch, &say);
            write_align_step(&step, next, &say);
            acc.align_steps.push(step);
        }
        outcome
    }

    fn apply_source(
        &self,
        src: &Source,
        c: &ApplyCtx,
        shifted: &mut bool,
        acc: &mut Acc,
    ) -> Result<(), String> {
        let root = &self.root;
        let opts = self.opts;
        let done = self.replay(src, c, shifted);
        // Прив'язки ІБ до сховища немає (див. шапку модуля): прибирання — лише worktree.
        mirror::remove_worktree(root, &c.wt.path);
        let done = done?;
        say(&format!("Перенесено версій: {} → {}", done.len(), c.branch));
        if !done.is_empty() {
            acc.transferred = true;
        }

        let pushed = mirror::mirror_push(root, c.branch, true, &say)?;
        if let Some(stop) = pushed.stop {
            acc.push_stops.push(stop);
        }

        // Контракт sync: перемотування історії ЗАМІНЮЄ конфігурацію в базі агента. Запасний шлях базу агента не чіпав.
        if c.fallback {
            say(
                "База агента не змінювалась (запасний шлях). Далі: злиття дзеркала → push Уніки з \"force\":true для цього розширення (його ще немає в пам'яті раннера; звичайний push відповів би no_memory) — розширення з'явиться в базі агента.",
            );
        } else {
            say(&format!(
                "База агента воркспейсу '{}' тепер містить версію {} зі сховища — це контракт sync, не збій.",
                c.workspace,
                done.last().copied().unwrap_or_default()
            ));
        }
        if (c.wt.created || opts.merge_main) && !self.main_merge(src)? {
            acc.merge_failed = true;
        }
        Ok(())
    }

    /// Цикл реплею: версія → вивантаження в worktree → коміт. Повертає перенесені версії.
    fn replay(&self, src: &Source, c: &ApplyCtx, shifted: &mut bool) -> Result<Vec<i64>, String> {
        let root = &self.root;
        let opts = self.opts;
        let mut done: Vec<i64> = Vec::new();
        let mut skip_noted = false;
        let designer = Designer {
            v8_path: c.v8_path,
            ib_switch: c.designer_ib,
            user: c.ib_user,
            password: c.ib_password,
        };
        for v in c.pending {
            let author = authors::resolve_author(&self.authors, &v.user, &src.key, v.version)?;
            say(&format!(
                "→ версія {} ({}, {})",
                v.version, author.name, v.date
            ));
            let ver = u64::try_from(v.version).unwrap_or_default();
            let target_dir = c.wt.path.join(&src.repo_path);
            // Від цього місця база агента може тримати версію сховища (UpdateCfg усередині виклику).
            *shifted = true;
            let mut dump_platform: Option<&str> = None;
            let mut main_platform: Option<&str> = None;
            if self.has_for && opts.for_version == Some(v.version) {
                let alt = c.alt_v8.ok_or_else(|| {
                    "Шлях обраної платформи не визначено (внутрішня помилка).".to_string()
                })?;
                platform::checkout_version_via_platform(
                    &designer,
                    c.repo,
                    c.target,
                    ver,
                    &target_dir,
                    &c.wt.path,
                    c.work_dir,
                    alt,
                    root,
                )?;
                dump_platform = opts.dump_platform.as_deref();
                main_platform = self.main_platform_version.as_deref();
            } else {
                match platform::checkout_version(
                    &designer,
                    c.repo,
                    c.target,
                    ver,
                    &target_dir,
                    &c.wt.path,
                    root,
                ) {
                    Ok(_) => {}
                    Err(CheckoutError::Other(m)) => return Err(m),
                    // Основна платформа не вивантажила версію ПІСЛЯ успішного UpdateCfg: текст із виходами;
                    // worktree прибере викликач, коміти попередніх версій лишаються.
                    Err(CheckoutError::DumpFailed {
                        version,
                        platform_path,
                        output,
                    }) => {
                        let last_committed = done
                            .last()
                            .map(|d| u64::try_from(*d).unwrap_or_default())
                            .or(c.last);
                        let pending_skip = if self.has_skip && !skip_noted {
                            opts.skip_version
                        } else {
                            None
                        };
                        let branch = src.branch.clone().unwrap_or_default();
                        let installed: Result<Vec<Installed>, String> =
                            Ok(platform::installed_platforms(&self.roots));
                        return Err(dump_stop_message(
                            &DumpStop {
                                key: &src.key,
                                branch: &branch,
                                version,
                                main_path: &platform_path,
                                output: &output,
                                last_committed,
                                pending_skip,
                            },
                            &installed,
                        ));
                    }
                }
            }
            let mut skipped: Vec<i64> = Vec::new();
            if self.has_skip && !skip_noted {
                skipped.push(opts.skip_version.unwrap_or_default());
                skip_noted = true;
            }
            let message = mirror::commit_message(
                v,
                &src.key,
                &src.type_name,
                dump_platform,
                main_platform,
                &skipped,
            );
            let stamp = v.timestamp;
            let empty =
                mirror::write_version(&c.wt.path, &src.repo_path, &message, &author, &stamp, root)?;
            if empty {
                say("  (без змін у джерелах — коміт лише фіксує запис версії сховища)");
            }
            done.push(v.version);
        }
        Ok(done)
    }
}

fn mirror_alt(roots: &Roots, opts: &Options) -> Result<Option<PathBuf>, String> {
    platform::alt_platform_path(
        roots,
        opts.dump_platform
            .as_deref()
            .filter(|d| !d.trim().is_empty()),
        opts.apply,
    )
}

struct ApplyCtx<'a> {
    wt: &'a mirror::Worktree,
    work_dir: &'a Path,
    branch: &'a str,
    pending: &'a [VersionRecord],
    last: Option<u64>,
    v8_path: &'a Path,
    alt_v8: Option<&'a Path>,
    designer_ib: &'a str,
    ib_user: &'a str,
    ib_password: &'a str,
    repo: &'a Repository<'a>,
    target: &'a Target<'a>,
    fallback: bool,
    workspace: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn platform(version: &str, arch: &'static str) -> Installed {
        Installed {
            version: version.to_string(),
            arch,
            path: PathBuf::from(format!(r"C:\v8\{version}\bin\x.exe")),
        }
    }

    fn stop<'a>(skip: Option<i64>) -> DumpStop<'a> {
        DumpStop {
            key: "base",
            branch: "storage/base",
            version: 7,
            main_path: r"C:\v8\8.3.27.1644\bin\x.exe",
            output: "ВИХІД ПЛАТФОРМИ",
            last_committed: Some(6),
            pending_skip: skip,
        }
    }

    // Збій переліку платформ не ховає відповіді платформи й не обіцяє «Інших платформ немає».
    #[test]
    fn list_failure_keeps_the_platform_answer_and_the_exits() {
        let text = dump_stop_message(&stop(None), &Err("диск зник".to_string()));
        assert!(
            text.contains("Платформа відповіла: ВИХІД ПЛАТФОРМИ"),
            "{text}"
        );
        assert!(
            text.contains("(перелік платформ недоступний: диск зник)"),
            "{text}"
        );
        assert!(!text.contains("Встановлені платформи:"), "{text}");
        assert!(!text.contains("Інших платформ в оточенні немає"), "{text}");
        assert!(text.contains("-SkipVersion 7"), "{text}");
    }

    #[test]
    fn another_installed_platform_is_offered_and_the_main_one_is_marked() {
        let list = Ok(vec![
            platform("8.3.27.1644", "x64"),
            platform("8.3.25.1445", "x64"),
        ]);
        let text = dump_stop_message(&stop(None), &list);
        assert!(
            text.contains("  x64: 8.3.27.1644 (основна), 8.3.25.1445"),
            "{text}"
        );
        assert!(
            text.contains("-DumpPlatform 8.3.25.1445 -ForVersion 7"),
            "{text}"
        );
        let alone = dump_stop_message(&stop(None), &Ok(vec![platform("8.3.27.1644", "x64")]));
        assert!(alone.contains("Інших платформ в оточенні немає"), "{alone}");
    }
}
