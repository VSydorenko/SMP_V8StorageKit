// `kit provision` (перенос `tools/commands/provision.psm1`, ADR-0027 п. 3, #248): база агента воркспейсу. Kit
// перевіряє, записує вибір шаблону в накладку й друкує кроки Уніки; базу агента НЕ видаляє й не перезаписує ніколи,
// серверних баз не створює. Єдина дія над базою — порожня файлова база, коли дерево основи непридатне й першим базу
// наповнює kit (`platform::create_file_infobase`, лише за шляху, якого ще немає). Поведінка, тексти й коди виходу —
// як у PowerShell-версії (дефектів не виправляємо).
//
// Спершу перевіряються ВСІ воркспейси (без побічних ефектів), відмови збираються разом; лише потім виконуються
// дії: відмова другого воркспейсу не лишає першого з уже створеною базою. Платформу запускає лише модуль `platform`,
// git — `git`, раннер — `runner`; тека бази створюється під робочою текою воркспейсу (`path_safety`).

use crate::config::agent_base::{
    AgentBase, InfobaseKind, WorkspaceRef, agent_base_collisions, agent_base_missing_message,
    paths_overlap, resolve_agent_base, runner_memory_path, workspace_needs_agent_base,
};
use crate::config::v8project::{full_path, join_ps};
use crate::config::yaml::{eq_ci, read_yaml_or_none};
use crate::config::{Context, Source, Truth, Workspace, select_sources};
use crate::git_merge::on_main_branch;
use crate::path_safety::assert_safe_work_path;
use crate::platform;
use crate::supply::{self, Purpose, RecipeState, State};
use crate::unica_step::{run_head, workspace_address};
use crate::verify::{agent_platform, installed_runner};
use serde_yaml::{Mapping, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const COMMAND: &str = "provision";

pub struct Options {
    pub workspace: Option<String>,
    pub source: Option<String>,
    pub apply: bool,
    /// Файл `.dt`; без нього — `workspaces.<ws>.agentBase.template` з накладки; без обох — порожня база.
    pub template: Option<String>,
    /// Записати `-Template` у `v8storagekit.local.yaml`.
    pub remember: bool,
    /// Лише для серверної бази: `Existing` — базу створила людина в кластері.
    pub server_base: Option<String>,
    /// Раннер Уніки; порожній — із реєстру плагінів, і лише коли kit сам створює порожню базу. Явний параметр,
    /// не змінна оточення.
    pub runner_path: Option<PathBuf>,
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// `Get-ChildItem -Recurse -File -ErrorAction SilentlyContinue`: чи є в дереві хоч один файл. Нечитана тека —
/// як порожня (тиха помилка).
pub(crate) fn has_any_file(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for e in entries.flatten() {
        let Ok(t) = e.file_type() else { continue };
        if t.is_file() || (t.is_dir() && has_any_file(&e.path())) {
            return true;
        }
    }
    false
}

/// CONFIGURATION-набори воркспейсу з порожнім чи відсутнім деревом. Похідний набір (`truth: derived`) власником не
/// буває: його дерево збирає проєкт.
fn missing_owner_sources(ws: &Workspace) -> Vec<&Source> {
    ws.sources
        .iter()
        .filter(|s| {
            eq_ci(&s.type_name, "CONFIGURATION")
                && s.truth != Truth::Derived
                && !has_any_file(Path::new(&s.full_path))
        })
        .collect()
}

/// Рядки `*.xml` дерев EXTENSION-наборів з `ObjectBelonging>Adopted` (`Select-String -SimpleMatch`: рядок — один збіг).
fn adopted_object_count(ws: &Workspace) -> usize {
    fn walk(dir: &Path, total: &mut usize) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let Ok(t) = e.file_type() else { continue };
            let path = e.path();
            if t.is_dir() {
                walk(&path, total);
            } else if t.is_file()
                && path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("xml"))
                && let Ok(bytes) = fs::read(&path)
            {
                let text = String::from_utf8_lossy(&bytes);
                *total += text
                    .lines()
                    .filter(|l| l.contains("ObjectBelonging>Adopted"))
                    .count();
            }
        }
    }
    let mut total = 0;
    for s in ws
        .sources
        .iter()
        .filter(|s| eq_ci(&s.type_name, "EXTENSION") && s.truth != Truth::Derived)
    {
        let dir = Path::new(&s.full_path);
        if dir.is_dir() {
            walk(dir, &mut total);
        }
    }
    total
}

/// Українська однина/множина: n%10=1 і n%100≠11 — «об'єкт»; n%10 у 2..4 і n%100 не в 12..14 — «об'єкти»; інакше
/// «об'єктів».
fn object_word(n: usize) -> &'static str {
    if n % 10 == 1 && n % 100 != 11 {
        "об'єкт"
    } else if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) {
        "об'єкти"
    } else {
        "об'єктів"
    }
}

/// Текст зупинки «немає власника»: куди звідки його взяти, з ціною.
fn owner_missing_message(ws: &Workspace) -> String {
    let config_source = ws
        .sources
        .iter()
        .find(|s| eq_ci(&s.type_name, "CONFIGURATION"));
    let label = match config_source {
        Some(s) => format!("дерево CONFIGURATION source-set '{}'", s.repo_path),
        None => "дерево CONFIGURATION source-set".to_string(),
    };
    let adopted = adopted_object_count(ws);
    let why = if adopted > 0 {
        format!(
            "У розширенні цього воркспейсу {adopted} {} позначено ObjectBelonging>Adopted — без власника вони не типізуються (вимір задачі: 45 із 53 об'єктів розширення в SMP_BankExchange).",
            object_word(adopted)
        )
    } else {
        "Розширення цього воркспейсу не позичає жодного об'єкта, але це не рятує: порожнє розширення-заглушка не тримає типи власника (наприклад, УНФ), і push без нього так само не проходить.".to_string()
    };
    format!(
        "Воркспейсу '{p}' бракує власника: {label} на диску порожнє або відсутнє. {why} \
База агента мусить уже містити власника: основу truth: vendor Уніка й kit у базу не вантажать (вона приходить разом із базою — .dt чи наявна серверна), \
а для інших джерел власника вантажить push Уніки з цього дерева — без нього завантаження розширення впаде на першому ж об'єкті. \
Звідки взяти власника: дамп із дев-бази — kit dump -RepoRoot . -Apply (20–40 хв, 1–2 ГБ, за накладкою infobases:); \
файл .dt із конфігурацією власника — kit provision -RepoRoot . -Workspace {p} -Apply -Template <шлях>.dt -Remember; \
серверна база, яку дала людина (kit provision -ServerBase Existing). \
Kit не пропонує порожню базу без власника — виберіть варіант і повторіть запуск.",
        p = ws.path
    )
}

/// Придатність дерева основної конфігурації до повного завантаження в базу (`Get-KitConfigurationFitness`).
struct Fitness<'a> {
    fit: bool,
    source: Option<&'a Source>,
    /// `i` — дерева ще немає; `ii` — поставка вендора missing/stale.
    recipe: Option<&'static str>,
    supply: Option<&'static str>,
}

fn configuration_fitness(ws: &Workspace) -> Fitness<'_> {
    for src in ws
        .sources
        .iter()
        .filter(|s| eq_ci(&s.type_name, "CONFIGURATION") && s.truth == Truth::Storage)
    {
        let tree = Path::new(&src.full_path);
        if !has_any_file(tree) {
            return Fitness {
                fit: false,
                source: Some(src),
                recipe: Some("i"),
                supply: None,
            };
        }
        match supply::state(tree) {
            State::Missing => {
                return Fitness {
                    fit: false,
                    source: Some(src),
                    recipe: Some("ii"),
                    supply: Some("missing"),
                };
            }
            State::Stale => {
                return Fitness {
                    fit: false,
                    source: Some(src),
                    recipe: Some("ii"),
                    supply: Some("stale"),
                };
            }
            _ => {}
        }
    }
    Fitness {
        fit: true,
        source: None,
        recipe: None,
        supply: None,
    }
}

/// Крок kit, яким першим наповнюється база за непридатного дерева: рецепт (i) — sync, (ii) — verify.
fn next_kit_step(
    fit: &Fitness,
    main_branch: &str,
    workspace: &str,
    address: &str,
    on_main: bool,
) -> Option<String> {
    let k = &fit.source?.key;
    if fit.recipe == Some("i") {
        return Some(format!(
            "kit sync -Source {k} -FromLatest -Apply (або -FromVersion N) — на головній гілці чи гілці онбордингу; sync наповнить \
базу й надрукує крок вирівнювання: push Уніки з \"force\":true для набору {k} (а коли поставка вендора лишиться відсутньою чи застарілою — рецепт її відновлення замість кроку)"
        ));
    }
    let state = if fit.supply == Some("missing") {
        RecipeState::Missing
    } else {
        RecipeState::Stale
    };
    Some(supply::recipe(
        k,
        workspace,
        address,
        main_branch,
        state,
        Purpose::Check,
        on_main,
    ))
}

/// `Format-KitUnicaRun` для одного виклику: `unica.run {"workspace":…,"op":…,"args":{…},"dryRun":true}`. Аргументи — у порядку
/// виклику (серіалізатор без сортування), рядки — JSON-рядки: кирилиця й шляхи копіюються дослівно.
fn unica_run(address: &str, op: &str, args: &[(&str, ArgValue)]) -> String {
    let json = |s: &str| serde_json::to_string(s).unwrap_or_default();
    let body: Vec<String> = args
        .iter()
        .map(|(k, v)| {
            let v = match v {
                ArgValue::Text(t) => json(t),
                ArgValue::True => "true".to_string(),
            };
            format!("{}:{v}", json(k))
        })
        .collect();
    format!(
        "{},\"args\":{{{}}},\"dryRun\":true}}",
        run_head(address, op),
        body.join(",")
    )
}

enum ArgValue<'a> {
    Text(&'a str),
    True,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    FileEmpty,
    FileDt,
    ServerExisting,
}

/// Кроки після рішення (`Get-KitProvisionSteps`).
fn provision_steps(
    address: &str,
    kind: Kind,
    fit: bool,
    template_path: &str,
    next_kit: Option<&str>,
    push_sets: Option<&[String]>,
) -> Vec<String> {
    let mut steps: Vec<String> = Vec::new();
    let next = next_kit.unwrap_or_default().to_string();
    let force_push = |steps: &mut Vec<String>| match push_sets {
        Some(sets) => {
            for s in sets {
                steps.push(unica_run(
                    address,
                    "push",
                    &[("sourceSet", ArgValue::Text(s)), ("force", ArgValue::True)],
                ));
            }
        }
        None => steps.push(unica_run(address, "push", &[("force", ArgValue::True)])),
    };
    if kind == Kind::FileEmpty {
        if fit {
            steps.push(unica_run(address, "infobase.create", &[]));
            // Без наборів поза джерелами контексту — голий push {}; інакше явний sourceSet на кожен набір, без force.
            match push_sets {
                Some(sets) => {
                    for s in sets {
                        steps.push(unica_run(
                            address,
                            "push",
                            &[("sourceSet", ArgValue::Text(s))],
                        ));
                    }
                }
                None => steps.push(unica_run(address, "push", &[])),
            }
        } else {
            steps.push(next);
        }
        return steps;
    }
    if kind == Kind::FileDt {
        steps.push(unica_run(
            address,
            "infobase.restore",
            &[
                ("input", ArgValue::Text(template_path)),
                ("mode", ArgValue::Text("create")),
            ],
        ));
    }
    if fit {
        force_push(&mut steps);
    } else {
        steps.push(next);
    }
    steps
}

fn after_text(kit_creates: bool, workspace: &str, steps: &[String]) -> String {
    if kit_creates {
        format!(
            "повторіть kit provision -Workspace {workspace} -Apply (kit створить порожню базу), далі: {}",
            steps.join(" → ")
        )
    } else {
        format!("виконайте крок: {}", steps.join(" → "))
    }
}

/// Зупинка «тека за шляхом бази вже є»: називає ДВІ теки, які видаляє людина, і крок після цього.
fn existing_base_message(
    workspace: &str,
    base: &str,
    memory: &str,
    has_base_file: bool,
    kit_creates: bool,
    steps: &[String],
) -> String {
    let what = if has_base_file {
        "містить 1Cv8.1CD"
    } else {
        "порожня"
    };
    let after = after_text(kit_creates, workspace, steps);
    format!(
        "Тека за шляхом бази агента воркспейсу '{workspace}' уже є ({what}): {base}. Kit базу агента не видаляє й не перезаписує ніколи — \
ні цю теку, ні пам'ять раннера. СПЕРШУ звірте infobases.origin.connection у v8project.local.yaml із очікуваним шляхом бази агента ({base}): \
помилковий шлях на іншу порожню теку зробив би видалення знищенням пам'яті живої бази. Лише після звірки. Видаліть самі дві теки: '{base}' (база) і '{memory}' (пам'ять раннера бази origin; без її видалення \
нова база успадкує стару пам'ять наборів, і push міг би пропустити набори як незмінені; пам'ять раннера — його записник, не дані бази, \
і після її видалення перший push буде повним) — і {after}."
    )
}

#[derive(Clone, Copy)]
enum NotBase {
    NonEmpty,
    File,
    Unreadable,
}

/// Зупинка «за шляхом бази лежить не база агента»: жодної поради видаляти.
fn not_base_message(workspace: &str, base: &str, reason: NotBase) -> String {
    let what = match reason {
        NotBase::File => format!("за шляхом {base} файл, а не тека бази"),
        NotBase::Unreadable => format!("тека {base}, вміст якої kit не зміг прочитати"),
        NotBase::NonEmpty => format!("тека {base} непорожня й не містить 1Cv8.1CD"),
    };
    format!(
        "За шляхом бази агента воркспейсу '{workspace}' лежить не база агента ({what}); перевірте infobases.origin.connection у v8project.local.yaml. Kit нічого не створює й не прибирає."
    )
}

/// Зупинка «бази немає, а пам'ять раннера лишилась».
fn stale_memory_message(
    workspace: &str,
    memory: &str,
    kit_creates: bool,
    steps: &[String],
) -> String {
    let after = after_text(kit_creates, workspace, steps);
    format!(
        "Бази агента воркспейсу '{workspace}' ще немає, а пам'ять раннера від попередньої бази лишилась: видаліть теку пам'яті раннера '{memory}' і {after}. \
Нова база з чужою пам'яттю наборів могла б пропустити набори як незмінені. Kit нічого не створює й не прибирає."
    )
}

struct Plan<'a> {
    ws: &'a Workspace,
    skip: bool,
    ab: Option<AgentBase>,
    ws_template: Option<String>,
    fit: bool,
    unfit_note: Option<String>,
    agent_work: String,
    server: bool,
    steps: Vec<String>,
    kit_creates: bool,
}

fn trim_sep(s: &str) -> &str {
    s.trim_end_matches(['\\', '/'])
}

fn starts_with_ci(text: &str, prefix: &str) -> bool {
    text.to_lowercase().starts_with(&prefix.to_lowercase())
}

/// Перевірки одного воркспейсу й план дій — без жодного побічного ефекту (`Get-KitProvisionPlan`).
fn plan_workspace<'a>(
    ctx: &'a Context,
    ws: &'a Workspace,
    template: Option<&str>,
    server_base: bool,
    apply: bool,
) -> Result<Plan<'a>, String> {
    let skipped = |ws| Plan {
        ws,
        skip: true,
        ab: None,
        ws_template: None,
        fit: true,
        unfit_note: None,
        agent_work: String::new(),
        server: false,
        steps: Vec::new(),
        kit_creates: false,
    };
    // Потребу в базі визначають ТИПИ наборів, не наявність infobases.origin.
    if !workspace_needs_agent_base(&ws.project) {
        return Ok(skipped(ws));
    }
    let ab = resolve_agent_base(ctx.overlay.as_ref(), &ws.path, &ws.project)
        .map_err(|e| e.message().to_string())?
        .ok_or_else(|| agent_base_missing_message(&ws.path))?;

    // Шаблон воркспейсу — окрема змінна від параметра: шаблон з накладки одного воркспейсу не тече в наступний.
    let ws_template: Option<String> = template
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .or_else(|| {
            ctx.overlay
                .as_ref()
                .and_then(|o| o.workspace(&ws.path))
                .and_then(|w| w.agent_base_template.clone())
                .filter(|t| !t.is_empty())
        });
    let vendor_bases: Vec<&Source> = ws
        .sources
        .iter()
        .filter(|s| eq_ci(&s.type_name, "CONFIGURATION") && s.truth == Truth::Vendor)
        .collect();
    // Набори поза джерелами контексту (вимкнене джерело, незаявлений набір) і похідні: `push` без sourceSet бере ВСІ
    // набори воркспейсу, тож за їх наявності кроки push — з явним sourceSet лише наборів-джерел.
    let outside = ws
        .project
        .source_sets
        .iter()
        .any(|set| !ws.sources.iter().any(|s| eq_ci(&s.key, &set.name)));
    let derived = ws.sources.iter().any(|s| s.truth == Truth::Derived);
    let push_sets: Option<Vec<String>> = if outside || derived {
        let loadable: Vec<&Source> = ws
            .sources
            .iter()
            .filter(|s| !matches!(s.truth, Truth::Vendor | Truth::Derived))
            .collect();
        let mut keys: Vec<String> = loadable
            .iter()
            .filter(|s| eq_ci(&s.type_name, "CONFIGURATION"))
            .map(|s| s.key.clone())
            .collect();
        keys.extend(
            loadable
                .iter()
                .filter(|s| eq_ci(&s.type_name, "EXTENSION"))
                .map(|s| s.key.clone()),
        );
        Some(keys)
    } else if !vendor_bases.is_empty() {
        Some(
            ws.sources
                .iter()
                .filter(|s| eq_ci(&s.type_name, "EXTENSION"))
                .map(|s| s.key.clone())
                .collect(),
        )
    } else {
        None
    };
    let is_file = ab.kind == InfobaseKind::File;
    if let Some(first) = vendor_bases.first()
        && ws_template.is_none()
        && is_file
    {
        return Err(format!(
            "Воркспейс '{}': основа '{}' має truth: vendor, а бази агента немає. База агента для воркспейсу з основою vendor — з .dt (kit provision -Template <шлях>.dt, крок infobase.restore) або наявна серверна (-ServerBase Existing); kit і Уніка основу vendor у базу не вантажать (Уніка 0.16 відмовляє на гітігнорованому наборі), порожню базу kit тут не створює.",
            ws.path, first.key
        ));
    }
    // Вісь власника — до вибору типу бази: порожнє дерево під truth: storage — не зупинка, а рецепт (i) нижче.
    if ws_template.is_none() {
        let missing = missing_owner_sources(ws);
        if missing.iter().any(|s| s.truth != Truth::Storage) {
            return Err(owner_missing_message(ws));
        }
    }
    let fitness = configuration_fitness(ws);
    let mut unfit_note = None;
    if !fitness.fit {
        let why = if fitness.recipe == Some("i") {
            "дерева ще немає — рецепт (i)".to_string()
        } else {
            format!(
                "поставка вендора {} — рецепт (ii)",
                fitness.supply.unwrap_or_default()
            )
        };
        let who = if !is_file {
            "; база серверна, її створила людина."
        } else if ws_template.is_some() {
            "; створює її Уніка (restore)."
        } else {
            ", тож порожню файлову базу створює теж kit."
        };
        unfit_note = Some(format!(
            "  Дерево основної конфігурації '{}' не придатне до завантаження ({why}): першим базу наповнить kit зі сховища{who}",
            fitness.source.map(|s| s.key.as_str()).unwrap_or_default()
        ));
    }
    let address = workspace_address(&ctx.repo_root, &ws.path);
    let next_kit = if fitness.fit {
        None
    } else {
        let on_main = fitness.recipe == Some("ii")
            && on_main_branch(Path::new(&ctx.repo_root), &ctx.main_branch);
        next_kit_step(&fitness, &ctx.main_branch, &ws.path, &address, on_main)
    };

    // Межа: РОБОЧА тека воркспейсу (workPath), не вся тека воркспейсу. Корені власності: workPath може бути
    // посиланням, а тека набору — ніколи; тож workPath, що дорівнює кореню набору, лежить у ньому чи містить його,
    // відхиляється ДО будь-якої дії. Усі source-set v8project.yaml, не лише джерела контексту.
    let agent_work = join_ps(&ws.full_path, &ws.project.work_path);
    let work_full = full_path(&agent_work).map_err(|e| e.message().to_string())?;
    let work_full = trim_sep(&work_full).to_string();
    for set in &ws.project.source_sets {
        let set_full =
            full_path(&set.full_path.to_string_lossy()).map_err(|e| e.message().to_string())?;
        let set_full = trim_sep(&set_full).to_string();
        if work_full.to_lowercase() == set_full.to_lowercase()
            || starts_with_ci(&work_full, &format!("{set_full}\\"))
            || starts_with_ci(&set_full, &format!("{work_full}\\"))
        {
            return Err(format!(
                "workPath у v8project.yaml воркспейсу '{}' збігається з деревом джерела '{}', лежить у ньому чи над ним — робоча тека агента не може перетинатися з вихідниками. Рішення за людиною: workPath у v8project.yaml — окрема тека воркспейсу поза деревами джерел (типово build).",
                ws.path, set.name
            ));
        }
    }
    let repo_root = Path::new(&ctx.repo_root);
    assert_safe_work_path(
        Path::new(&agent_work),
        Path::new(&ws.full_path),
        repo_root,
        Some(Path::new(&agent_work)),
        &format!(
            "робоча тека воркспейсу {} (workPath у v8project.yaml)",
            ws.path
        ),
    )?;

    let mut plan = Plan {
        ws,
        skip: false,
        ws_template: ws_template.clone(),
        fit: fitness.fit,
        unfit_note,
        agent_work: agent_work.clone(),
        server: !is_file,
        steps: Vec::new(),
        kit_creates: false,
        ab: None,
    };

    if !is_file {
        if !server_base {
            return Err(format!(
                "База агента воркспейсу '{}' серверна ({}). Серверну базу створює людина в кластері; kit її не створює й не видаляє. Коли база є — kit provision -ServerBase Existing: kit надрукує крок.",
                ws.path,
                ab.connection.expose()
            ));
        }
        if ws_template.is_some() {
            return Err("-Template (.dt) для серверної бази агента не підтримується: розгортання .dt на сервері — поза обсягом. Приберіть -Template чи agentBase.template з накладки.".to_string());
        }
        plan.steps = provision_steps(
            &address,
            Kind::ServerExisting,
            fitness.fit,
            "",
            next_kit.as_deref(),
            push_sets.as_deref(),
        );
        plan.ab = Some(ab);
        return Ok(plan);
    }
    if server_base {
        return Err(format!(
            "-ServerBase стосується лише серверної бази агента, а в {} — файлова ({}).",
            ab.origin,
            ab.connection.expose()
        ));
    }

    let ab_path = ab.path.clone().unwrap_or_default();
    assert_safe_work_path(
        Path::new(&ab_path),
        Path::new(&agent_work),
        repo_root,
        Some(Path::new(&agent_work)),
        &format!("база агента воркспейсу {}", ws.path),
    )?;
    // Шлях бази не перетинається з <тека v8project.yaml>/.local: там раннер веде пам'ять баз.
    let runner_local = join_ps(&ws.project.directory.to_string_lossy(), ".local");
    let memory = runner_memory_path(&ws.project, "origin");
    let overlaps =
        |other: &str| paths_overlap(&ab_path, other).map_err(|e| e.message().to_string());
    if overlaps(&runner_local)? || overlaps(&memory)? {
        return Err(format!(
            "Шлях бази агента воркспейсу '{}' збігається з '.local' воркспейсу (тека пам'яті раннера), лежить у ній чи над нею — kit базу туди не кладе. Рішення за людиною: infobases.origin.connection у v8project.local.yaml — окрема тека бази (типово build/ib).",
            ws.path
        ));
    }
    if apply
        && let Some(t) = &ws_template
        && !Path::new(t).is_file()
    {
        return Err(format!("Шаблон бази (.dt) не знайдено: {t}"));
    }

    let kind = if ws_template.is_some() {
        Kind::FileDt
    } else {
        Kind::FileEmpty
    };
    let template_full = match &ws_template {
        Some(t) if Path::new(t).is_file() => full_path(t).map_err(|e| e.message().to_string())?,
        Some(t) => t.clone(),
        None => String::new(),
    };
    plan.steps = provision_steps(
        &address,
        kind,
        fitness.fit,
        &template_full,
        next_kit.as_deref(),
        push_sets.as_deref(),
    );
    plan.kit_creates = kind == Kind::FileEmpty && !fitness.fit;

    // Перетин з базою чи пам'яттю раннера ІНШОГО воркспейсу — до гілки «наявна тека»: через посилання порада
    // «видаліть дві теки» вказала б на базу чужого воркспейсу.
    let refs: Vec<WorkspaceRef> = ctx
        .workspaces
        .iter()
        .map(|w| WorkspaceRef {
            path: &w.path,
            project: &w.project,
        })
        .collect();
    let current = WorkspaceRef {
        path: &ws.path,
        project: &ws.project,
    };
    let collisions = agent_base_collisions(ctx.overlay.as_ref(), &refs, &current)
        .map_err(|e| e.message().to_string())?;
    if !collisions.is_empty() {
        let mut others: Vec<String> = Vec::new();
        for c in &collisions {
            let o = format!("'{}'", c.other.clone().unwrap_or_default());
            if !others.contains(&o) {
                others.push(o);
            }
        }
        return Err(format!(
            "База агента чи пам'ять раннера воркспейсу '{}' перетинається з базою агента чи пам'яттю раннера воркспейсу {} (одна тека, вкладена чи батьківська). Kit базу в такому місці не створює й нічого не прибирає; порад видаляти теки немає, поки перетин не усунено. Рішення за людиною: окрема тека infobases.origin.connection кожного воркспейсу (v8project.local.yaml).",
            ws.path,
            others.join(", ")
        ));
    }

    // Будь-яка наявна тека (чи файл) за шляхом бази — зупинка, незалежно від -Apply: kit нічого не стирає.
    let base = Path::new(&ab_path);
    if base.exists() {
        if !ab.exists {
            if base.is_file() {
                return Err(not_base_message(&ws.path, &ab_path, NotBase::File));
            }
            // Помилка читання не трактується як «порожньо» (fail-closed).
            match fs::read_dir(base) {
                Err(_) => return Err(not_base_message(&ws.path, &ab_path, NotBase::Unreadable)),
                Ok(mut it) => {
                    if it.next().is_some() {
                        return Err(not_base_message(&ws.path, &ab_path, NotBase::NonEmpty));
                    }
                }
            }
        }
        return Err(existing_base_message(
            &ws.path,
            &ab_path,
            &memory,
            ab.exists,
            plan.kit_creates,
            &plan.steps,
        ));
    }
    // Бази немає, а пам'ять раннера лишилась: нова база стартує лише з чистою пам'яттю. Після infobase.restore крок —
    // push force:true, пам'ять він перезаписує: зупинки немає.
    if kind == Kind::FileEmpty && Path::new(&memory).exists() {
        return Err(stale_memory_message(
            &ws.path,
            &memory,
            plan.kit_creates,
            &plan.steps,
        ));
    }
    plan.ab = Some(ab);
    Ok(plan)
}

/// `Write-KitNextSteps`: нумеровані кроки; для `unica.run` — нагадування про dryRun:true → false.
fn write_next_steps(title: &str, steps: &[String]) {
    if steps.is_empty() {
        return;
    }
    say(&format!("  {title}"));
    for (i, s) in steps.iter().enumerate() {
        let tail = if s.starts_with("unica.run ") {
            "   — спершу так, потім той самий виклик з \"dryRun\":false"
        } else {
            ""
        };
        say(&format!("    {}. {s}{tail}", i + 1));
    }
}

/// `Save-KitOverlayAgentBase`: `workspaces.<ws>.agentBase.template` у накладці (файл створюється, якщо його немає).
/// Коментарі накладки при перезаписі губляться — це файл машини, не спільний. Після запису файл перечитується власною
/// схемою накладки.
fn save_overlay_template(
    overlay_path: &Path,
    workspace: &str,
    template: &str,
) -> Result<(), String> {
    let mut doc: Mapping = if overlay_path.is_file() {
        read_yaml_or_none(overlay_path)
            .map_err(|e| e.message().to_string())?
            .unwrap_or_default()
    } else {
        Mapping::new()
    };
    fn child<'a>(map: &'a mut Mapping, key: &str) -> &'a mut Mapping {
        let k = Value::String(key.to_string());
        if !matches!(map.get(&k), Some(Value::Mapping(_))) {
            map.insert(k.clone(), Value::Mapping(Mapping::new()));
        }
        match map.get_mut(&k) {
            Some(Value::Mapping(m)) => m,
            _ => unreachable_mapping(),
        }
    }
    #[cold]
    fn unreachable_mapping() -> ! {
        // Ключ щойно вставлено як відображення.
        std::process::abort()
    }
    let workspaces = child(&mut doc, "workspaces");
    let ws = child(workspaces, workspace);
    let agent_base = child(ws, "agentBase");
    agent_base.insert(
        Value::String("template".to_string()),
        Value::String(template.to_string()),
    );
    let text = serde_yaml::to_string(&doc).map_err(|e| e.to_string())?;
    fs::write(overlay_path, text).map_err(|e| format!("{}: {e}", overlay_path.display()))?;
    crate::config::overlay::read_overlay(overlay_path).map_err(|e| e.message().to_string())?;
    Ok(())
}

pub fn run(ctx: &Context, opts: &Options) -> Result<i32, String> {
    let template = opts.template.as_deref().filter(|t| !t.is_empty());
    if opts.remember && template.is_none() {
        return Err(
            "Параметр -Remember потребує -Template <файл.dt>: нема що записувати в накладку."
                .to_string(),
        );
    }
    let mut workspaces: Vec<&Workspace> = ctx.workspaces.iter().collect();
    if let Some(w) = opts.workspace.as_deref().filter(|w| !w.is_empty()) {
        workspaces.retain(|x| x.path == w);
        if workspaces.is_empty() {
            let known: Vec<&str> = ctx.workspaces.iter().map(|x| x.path.as_str()).collect();
            return Err(format!(
                "Воркспейсу '{w}' немає в маніфесті. Є: {}.",
                known.join(", ")
            ));
        }
    }
    // База агента належить ВОРКСПЕЙСУ: -Source означає «воркспейс, який містить це джерело»; звуження — через
    // `select_sources` (вона вже дає зупинки на невідомому ключі й на ключі з кількох воркспейсів).
    if let Some(s) = opts.source.as_deref().filter(|s| !s.is_empty()) {
        let matched = select_sources(ctx, opts.workspace.as_deref(), Some(s), &[])?;
        let of_source: Vec<&str> = matched.iter().map(|m| m.workspace.as_str()).collect();
        workspaces.retain(|x| of_source.contains(&x.path.as_str()));
    }
    let root = Path::new(&ctx.repo_root);
    let overlay_path: PathBuf = ctx
        .overlay_path
        .clone()
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("v8storagekit.local.yaml"));
    let server_base = opts.server_base.is_some();

    // Перевірки всіх воркспейсів, без побічних ефектів. Відмови збираються, не кидаються по одній.
    let mut plans: Vec<Plan> = Vec::new();
    let mut refusals: Vec<String> = Vec::new();
    for ws in workspaces {
        match plan_workspace(ctx, ws, template, server_base, opts.apply) {
            Ok(p) => plans.push(p),
            Err(m) => refusals.push(format!("  - {}: {m}", ws.path)),
        }
    }
    if !refusals.is_empty() {
        return Err(format!(
            "Перевірки перед змінами не пройдено — нічого не створено й не видалено:\n{}",
            refusals.join("\n")
        ));
    }

    // Платформу для порожньої бази, яку створює kit, обирає раннер. Раннер питаємо лише коли kit справді створюватиме
    // базу, і для всіх воркспейсів ДО першого створення: збій раннера не лишає напівстану.
    let mut platform_by_ws: HashMap<String, PathBuf> = HashMap::new();
    if opts.apply {
        let mut runner: Option<PathBuf> = opts
            .runner_path
            .clone()
            .filter(|p| !p.as_os_str().is_empty());
        for plan in plans.iter().filter(|p| !p.skip && p.kit_creates) {
            let r = match &runner {
                Some(r) => r.clone(),
                None => {
                    let found = installed_runner(root)?;
                    runner = Some(found.clone());
                    found
                }
            };
            let p = agent_platform(&r, &plan.ws.project.directory)?;
            platform_by_ws.insert(plan.ws.path.clone(), p);
        }
    }

    for plan in &plans {
        let ws = plan.ws;
        say("");
        say(&format!("Воркспейс: {}", ws.path));
        if plan.skip {
            say("  У воркспейсі лише зовнішні обробки — бази агента тут не буває.");
            continue;
        }
        let Some(ab) = &plan.ab else { continue };
        say(&format!("База:{}  ({})", ab.connection.expose(), ab.origin));
        if let Some(note) = &plan.unfit_note {
            say(note);
        }
        if plan.server {
            say(
                "  Серверна база: у v8project.local.yaml воркспейсу має бути пін платформи кластера (tools.platform.version і path) — інакше раннер візьме найновіший клієнт, і push чи kit sync упадуть з «Различаются версии клиента и сервера». Версію кластера знає людина.",
            );
            write_next_steps("Далі:", &plan.steps);
            continue;
        }
        let ab_path = ab.path.clone().unwrap_or_default();
        say(&format!("Шлях:      {ab_path}  (ще немає)"));
        say(&format!(
            "Шаблон:    {}",
            plan.ws_template
                .as_deref()
                .unwrap_or("порожня база (без .dt)")
        ));
        if !opts.apply {
            say("  Це попередній перегляд. Для виконання додайте -Apply.");
            if plan.kit_creates {
                say("  З -Apply kit сам створить порожню файлову базу.");
            } else if !plan.fit {
                say("  Першим базу наповнить kit; створює її Уніка (restore) — крок нижче.");
            }
            write_next_steps("Далі:", &plan.steps);
            // -Remember без -Apply не мовчить — шаблон ще не записано.
            if opts.remember {
                say(
                    "  Шаблон буде записано в накладку разом із -Apply (-Remember саме по собі нічого не пише).",
                );
            }
            continue;
        }

        if plan.kit_creates {
            say("  Створюю порожню базу (першим її наповнить kit зі сховища)...");
            // Шлях перевірено в плані, але між перевіркою й створенням тека могла з'явитись (паралельна сесія,
            // людина) — тоді відмова, а не стирання.
            let v8 = platform_by_ws
                .get(&ws.path)
                .ok_or_else(|| format!("Платформу для воркспейсу {} не визначено.", ws.path))?;
            let work = Path::new(&plan.agent_work);
            platform::create_file_infobase(Path::new(&ab_path), work, root, Some(work), v8)?;
            say(&format!("  Готово: {ab_path}"));
        } else {
            say("  Базу створює Уніка — крок нижче.");
        }
        write_next_steps("Далі:", &plan.steps);

        if opts.remember
            && let Some(t) = &plan.ws_template
        {
            save_overlay_template(&overlay_path, &ws.path, t)?;
            say(&format!(
                "  Шаблон записано в {} (workspaces.{}.agentBase.template).",
                overlay_path.display(),
                ws.path
            ));
        }
    }
    // Рядка `next:` команда не друкує (як і PowerShell-версія): кроки — у блоці «Далі:».
    Ok(0)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    #[test]
    fn plural_forms_follow_ukrainian_rules() {
        assert_eq!(object_word(1), "об'єкт");
        assert_eq!(object_word(21), "об'єкт");
        assert_eq!(object_word(11), "об'єктів");
        assert_eq!(object_word(2), "об'єкти");
        assert_eq!(object_word(14), "об'єктів");
        assert_eq!(object_word(45), "об'єктів");
    }

    #[test]
    fn unica_run_keeps_argument_order_and_escapes() {
        assert_eq!(
            unica_run("r/W", "infobase.create", &[]),
            "unica.run {\"workspace\":\"r/W\",\"op\":\"infobase.create\",\"args\":{},\"dryRun\":true}"
        );
        assert_eq!(
            unica_run(
                "r/W",
                "push",
                &[
                    ("sourceSet", ArgValue::Text("Основа")),
                    ("force", ArgValue::True)
                ]
            ),
            "unica.run {\"workspace\":\"r/W\",\"op\":\"push\",\"args\":{\"sourceSet\":\"Основа\",\"force\":true},\"dryRun\":true}"
        );
        assert!(
            unica_run(
                "r/W",
                "infobase.restore",
                &[
                    ("input", ArgValue::Text("C:\\d\\a.dt")),
                    ("mode", ArgValue::Text("create"))
                ]
            )
            .contains("C:\\\\d\\\\a.dt")
        );
    }

    #[test]
    fn steps_follow_the_kind_and_fitness() {
        let sets = vec!["base".to_string(), "Ext".to_string()];
        assert_eq!(
            provision_steps("r/W", Kind::FileEmpty, true, "", None, None),
            vec![
                "unica.run {\"workspace\":\"r/W\",\"op\":\"infobase.create\",\"args\":{},\"dryRun\":true}",
                "unica.run {\"workspace\":\"r/W\",\"op\":\"push\",\"args\":{},\"dryRun\":true}"
            ]
        );
        assert_eq!(
            provision_steps("r/W", Kind::FileEmpty, false, "", Some("kit sync"), None),
            vec!["kit sync"]
        );
        let dt = provision_steps("r/W", Kind::FileDt, true, "C:\\a.dt", None, Some(&sets));
        assert!(dt[0].contains("infobase.restore"));
        assert!(dt[1].contains("\"sourceSet\":\"base\",\"force\":true"));
        assert!(dt[2].contains("\"sourceSet\":\"Ext\",\"force\":true"));
        assert_eq!(
            provision_steps(
                "r/W",
                Kind::ServerExisting,
                false,
                "",
                Some("kit verify"),
                None
            ),
            vec!["kit verify"]
        );
    }

    #[test]
    fn overlay_template_is_written_and_read_back() {
        let dir = std::env::temp_dir().join(format!("kit-prov-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("v8storagekit.local.yaml");
        std::fs::write(
            &path,
            "infobases:\n  dev:\n    connection: 'File=C:\\dev'\n    user: u\n",
        )
        .unwrap();
        save_overlay_template(&path, "Alpha_SMB", "D:\\dumps\\demo.dt").unwrap();
        let o = crate::config::overlay::read_overlay(&path).unwrap();
        assert_eq!(
            o.workspace("Alpha_SMB")
                .unwrap()
                .agent_base_template
                .as_deref(),
            Some("D:\\dumps\\demo.dt")
        );
        assert!(o.infobase("dev").is_some(), "наявні дані накладки лишились");
    }

    #[test]
    fn next_kit_step_for_recipe_i_names_the_align_step() {
        let src = Source {
            key: "base".into(),
            truth: Truth::Storage,
            truth_text: "storage".into(),
            type_name: "CONFIGURATION".into(),
            workspace: "Alpha_SMB".into(),
            path: "cf/src".into(),
            repo_path: "Alpha_SMB/cf/src".into(),
            full_path: "C:\\x".into(),
            storage_path: None,
            storage_user: None,
            storage_password: crate::config::Secret::new(""),
            dump_from: None,
            branch: None,
        };
        let fit = Fitness {
            fit: false,
            source: Some(&src),
            recipe: Some("i"),
            supply: None,
        };
        let s = next_kit_step(&fit, "main", "Alpha_SMB", "r/Alpha_SMB", true).unwrap();
        assert!(s.contains("kit sync -Source base -FromLatest -Apply"));
        assert!(s.contains("push Уніки з \"force\":true для набору base"));
        let fit2 = Fitness {
            recipe: Some("ii"),
            supply: Some("stale"),
            ..fit
        };
        for on_main in [true, false] {
            assert_eq!(
                next_kit_step(&fit2, "main", "Alpha_SMB", "r/Alpha_SMB", on_main).unwrap(),
                supply::recipe(
                    "base",
                    "Alpha_SMB",
                    "r/Alpha_SMB",
                    "main",
                    RecipeState::Stale,
                    Purpose::Check,
                    on_main
                )
            );
        }
    }

    #[test]
    fn unreadable_base_directory_gets_no_delete_advice() {
        let m = not_base_message("Alpha_SMB", "C:\\b\\ib", NotBase::Unreadable);
        assert!(m.contains("лежить не база агента"));
        assert!(m.contains("не зміг прочитати"));
        assert!(!m.contains("Видаліть самі"));
    }
}
