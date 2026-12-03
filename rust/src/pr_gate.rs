// `kit pr-gate` — конвеєр PR однією перевіреною командою: push -> PR -> злиття -> видалити гілку -> хто має
// `git merge origin/<base>` -> прибрати worktree (порт tools/commands/pr-gate.psm1 і tools/lib/KitPrGate.psm1,
// ADR-0027 п. 3; межа безпеки — ADR-0017). Уроки оригіналу: гілку видаляти лише після підтвердженого
// злиття; `git worktree remove` стирає ignored-журнал разом з деревом.
//
// Відмінності від оригіналу agent-kit (рішення власника: CI немає, ADR-0005): немає `wait` і прогонів CI;
// гейт злиття — стан PR (відкритий, не draft, MERGEABLE). `workspace.mode`: у `shared` `start` відмовляє,
// а `land` не зсуває головне дерево; у `worktree` усе як в оригіналі. Суворіше за оригінал: захищені гілки
// (main, base, -Base, ціль origin/HEAD, storage/*) не пушаться й не видаляються ніде; віддалена гілка PR
// видаляється, лише коли її верхівка на origin = голова PR.
//
// Нова поведінка (не паритет, #236): оновлення головного checkout після злиття PR, що змінює `bin/kit.exe`,
// не застрягає на зайнятому файлі — старий `kit.exe` відсувається вбік, а якщо git усе ж не зміг, рецепт
// відновлення виконується лише за умови, що розходиться тільки цей файл.
//
// Виклик `gh` — лише через модуль `gh`, `git` — лише через модуль `git` (запобіжники крейта).

use crate::{gh, git, path_safety, profile, sdd, session_board};
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

pub const COMMAND: &str = "pr-gate";

pub const USAGE: &str = r##"pr-gate <крок> …   <pr> типово — PR поточної гілки

  pr-gate land <pr> [-MergeableTimeout <с>] [-CiTimeout <с>] [-AllowNoCi]
                           злиття -> оновити головний checkout -> after-merge -> cleanup -> гілка -> prune;
                           рядок на крок; повторний запуск продовжує після збою
  pr-gate open [-Draft] [-Base <b>] [-Title <т>] [-BodyFile <ф>]
                           push (ніколи force, ніколи base), створити PR або взяти наявний (оновлює назву/тіло)
  pr-gate ready [<pr>]     позначити draft-PR готовим до рев'ю
  pr-gate start <issue> [<slug>] [-Resume]
                           fetch; worktree <main>/.worktrees/<issue>-<slug> на гілці issue-<issue>-<slug>
                           (лише workspace.mode = worktree)
  pr-gate scratch add [<ref>]  одноразове відокремлене worktree; друкує лише шлях
  pr-gate scratch rm <шлях>    прибрати його (лише дерева, зроблені scratch add)
  pr-gate cleanup <worktree>   прибрати worktree разом із журналом, видалити його злиту гілку
  pr-gate cleanup              прибрати теки-сироти в .worktrees (не в git worktree list, без .git, гілка злита)
  pr-gate watch (-Sessions <ф> | -BranchRe <вираз>) [-Interval <с>=60] [-Timeout <с>]
                           потік змін стану PR серії, рядок на подію (для Monitor)
  pr-gate help [profile]   кожен крок докладно; поля профілю

Параметри: -MergeableTimeout -CiTimeout -AllowNoCi (land); -Draft -Base -Title -BodyFile (open); -Resume (start);
-Squash -Merge (land); -Sessions -BranchRe -Interval -Timeout (watch).
Коди виходу: 0 виконано; 1 збій; 2 помилка виклику; 3 не перевірено (поле профілю, gh відсутній чи
не залогінений, GitHub ще рахує mergeable)."##;

const DETAIL_USAGE: &str = r##"pr-gate <крок> …

  pr-gate land <pr> [-Squash|-Merge] [-MergeableTimeout <с>=120] [-CiTimeout <с>] [-AllowNoCi]
        уся посадка, рядок на крок: draft позначається готовим -> злиття (pr.mergeMethod; повторює,
        поки GitHub каже mergeable UNKNOWN, зупиняється одразу на CONFLICTING) -> fast-forward
        головного checkout до origin/<base> (лише коли він чистий і на <base>; у workspace.mode =
        shared крок пропускається, а точну команду для людини друкує рядок next:) -> after-merge ->
        cleanup worktree гілки PR -> видалення локальної гілки -> prune. При збої: що зроблено, що
        ні, і точна наступна команда. Повторний запуск продовжує: завершені кроки пізнаються й
        пропускаються.
        Злиття — лише відкритий не-draft PR зі станом MERGEABLE, прив'язане до перевіреної голови
        (--match-head-commit: хтось запушив після перевірки — GitHub відмовить); стан
        перечитується, і лише після підтвердженого MERGED видаляється віддалена гілка (гілку з
        форка не чіпає; і таку, чия верхівка на origin не дорівнює голові PR; і захищену: main,
        base). Конфлікт — відмова з порадою `git merge origin/<base>`. after-merge — список
        локальних worktree, чиї гілки торкаються злитих файлів, з порадою злити, і команди
        pr.afterMerge, чиї шляхи збігаються зі злитими (код 1, якщо котрась упала). prune —
        видаляє локальні гілки, злиті в origin/<base> (вміщені або голова злитого PR); ніколи
        захищені (main, base, ціль origin/HEAD), гілку worktree і гілку з комітами після злиття
        PR. Перевірок CI типово не дивиться (ADR-0005: у самого kit workflow немає); за pr.ci.required =
        true перед злиттям чекає зелених перевірок голови PR (statusCheckRollup тієї самої відповіді gh,
        з якої береться --match-head-commit): червоні — зупинка кодом 1 з іменами перевірок; незавершені
        — чекання до стелі (pr.ci.timeout, типово 900 с; -CiTimeout її перекриває), стеля вичерпана —
        код 3; перевірок немає зовсім — після короткого чекання (до 120 с: CI міг ще не стартувати)
        код 3 з next: ... -AllowNoCi. -AllowNoCi діє лише на «перевірок немає» (PR без workflow, наприклад
        фільтр paths для документів), друкує рядок "merge: CI none — злито з -AllowNoCi"; на червоні й
        незавершені не діє. pr.ci.required береться зі злитих шарів профілю АБО з профілю на origin/<base>:
        гілка задачі не вимикає власну перевірку.
        Оновлення головного checkout, коли PR змінює bin/kit.exe: старий файл відсувається в
        bin/kit.old (працюючий exe Windows дозволяє перейменувати), git записує новий, сума sha256
        звіряється з origin/<base>; якщо git усе ж не записав, а розходиться лише bin/kit.exe —
        рецепт відновлення (reset --soft, reset, запис файла з origin/<base>), інакше зупинка.
  pr-gate start <issue> [<slug>] [-Resume]
        лише workspace.mode = worktree (у shared відмова: гілку обирає архітектор чи власник, а
        перемикання гілки в спільному дереві зсуває HEAD іншим сесіям). git fetch origin; worktree
        <main>/<worktrees.root>/<issue>-<slug> (типово .worktrees, git-ignored) на новій гілці
        issue-<issue>-<slug> від origin/<base> (slug із назви issue, якщо не задано); друкує шлях і
        назву. Відмовляє, коли корінь не git-ignored, гілка чи шлях уже є, і каже, як продовжити:
        -Resume прикріплює worktree до наявної гілки issue (локальної чи з origin), коли жодне
        worktree її не тримає. Git-ignored нетрековані файли за .worktreeinclude (синтаксис
        gitignore: локальні налаштування, локальний профіль) копіюються в нове worktree; наявні
        лишаються
  pr-gate open [-Draft] [-Base <b>] [-Title <т>] [-BodyFile <ф>]
        push поточної гілки в гілку з тим самим іменем на origin (ніколи force; відмовляє на base з
        профілю, на -Base, на main і на цілі origin/HEAD), створює PR (-Draft: як draft) або бере відкритий; друкує URL і draft/ready
  pr-gate ready [<pr>]
        позначити draft-PR готовим (gh pr ready); нічого робити, коли він уже готовий. За
        pr.ci.required = true друкує ще рядок "CI #N: <pass|fail|pending|none>"; код виходу не міняє
  pr-gate cleanup
        без шляху: теки-сироти в <worktrees.root> (не в git worktree list, без .git; .scratch не чіпає).
        Гілка issue-<N>-<slug> з імені теки <N>-<slug>: злита в origin/<base> чи відсутня — теку видалено;
        не злита чи ім'я не за схемою — лишено, рядок про це; тека під процесом — рядок і next: повтор
  pr-gate cleanup <worktree>
        git worktree remove (без --force); git-ignored теки журналів (.agents/out/, .agents/sdd/,
        .superpowers/) зникають разом з ним, копії немає; потім видаляє локальну гілку worktree,
        якщо її PR злито на цій верхівці. Головний checkout — ніколи
  pr-gate scratch add [<ref>=HEAD]
        одноразове відокремлене worktree в новій унікальній теці <main>/<worktrees.root>/.scratch/<id>
        для перевірок мутацією; відмовляє, коли <worktrees.root>/.scratch не git-ignored; друкує лише шлях
  pr-gate scratch rm <шлях>
        force-видаляє його; відмовляє на будь-яке дерево, якого scratch add не робив
  pr-gate watch (-Sessions <файл> | -BranchRe <вираз>) [-Interval <с>=60] [-Timeout <с>]
        рядок на PR серії: "#N <open|merged|closed> <draft|ready> <head7>[ <ci>][ conflict]" (conflict —
        mergeable CONFLICTING; <ci> — pass|fail|pending|none, лише за pr.ci.required = true: те саме
        поле statusCheckRollup у тому самому gh pr list). Гілки — файл сесій session-board
        (JSON { "<сесія>": "<гілка>" | { "branch", "role" } }, читається раз) або вираз над назвою
        head-гілки — рівно одне з двох. Один виклик gh pr list на прохід. Перший успішний прохід
        друкує лише open PR і завершується рядком "watching <N> open PR(s), <M> merged/closed not
        shown" або "no matching PRs" — тиша від старту означає збій; далі — лише змінені рядки
        (open -> merged теж). Збій gh цикл не зупиняє: перший збій — рядок "gh failing: <причина>"
        (та сама причина вдруге не друкується), відновлення — "gh ok". Власного кінця немає (зупиняє
        викликач, напр. Monitor); -Timeout завершує з кодом 0. Профіль читає лише заради pr.ci.required (не прочитався — без колонки CI)

<pr> типово — PR поточної гілки. Нічого не примушує force: ні push, ні видалення гілок.
Коди виходу: 0 виконано; 1 збій (не зливається, помилка git чи gh, лишився крок land);
2 помилка виклику; 3 не перевірено (немає поля профілю, gh відсутній, mergeable UNKNOWN)."##;

const PROFILE_USAGE: &str = r##"Профіль .agents/kit.profile.json (шари: машинний, проєктний, локальний):
  workspace.mode  "shared"|"worktree"   (start, land; обов'язкове: скрипт його не вгадує)
  pr.base         гілка                 (open, start, land; типово "main"; -Base у open сильніший)
  pr.mergeMethod  "squash"|"merge"      (land, якщо не задано прапорець)
  pr.afterMerge   [{ paths: [glob], run: [argv] }]   (land, крок after-merge; argv без shell, у корені репо)
  pr.ci.required  true|false            (land, ready, watch; типово false — перевірок CI не дивиться)
  pr.ci.timeout   секунди               (land, якщо pr.ci.required; типово 900; -CiTimeout сильніший)
  worktrees.root  шлях                  (start, scratch; типово ".worktrees", відносно головного checkout, git-ignored)"##;

/// Теки, що зникають разом із worktree: робоче kit і стара тека журналів до переїзду в .agents/.
const JOURNAL_DIRS: [&str; 3] = [".agents/out", ".agents/sdd", ".superpowers"];
const SCRATCH_DIR: &str = ".scratch";
const SCRATCH_PREFIX: &str = "s-";
const MERGE_FIELDS: [&str; 9] = [
    "number",
    "state",
    "isDraft",
    "mergeable",
    "headRefName",
    "headRefOid",
    "isCrossRepository",
    "baseRefName",
    "url",
];
const INCLUDE_FILE: &str = ".worktreeinclude";
const KIT_EXE: &str = "bin/kit.exe";

/// Параметри команди (іменовані).
#[derive(Default, Clone)]
pub struct Opts {
    pub base: Option<String>,
    pub title: Option<String>,
    pub body_file: Option<String>,
    pub draft: bool,
    pub squash: bool,
    pub merge: bool,
    pub resume: bool,
    pub mergeable_timeout: Option<String>,
    pub ci_timeout: Option<String>,
    pub allow_no_ci: bool,
    pub sessions: Option<String>,
    pub branch_re: Option<String>,
    pub interval: Option<String>,
    pub timeout: Option<String>,
}

/// Відмова з кодом виходу (1 збій, 2 виклик, 3 не перевірено). `stopped` — збій уже надрукував `land`.
#[derive(Debug)]
pub struct Fail {
    pub code: i32,
    pub message: String,
    stopped: bool,
}

type R<T> = Result<T, Fail>;

fn fail(code: i32, m: impl Into<String>) -> Fail {
    Fail {
        code,
        message: m.into(),
        stopped: false,
    }
}
fn refusal(m: impl Into<String>) -> Fail {
    fail(1, m)
}
fn usage_err(m: impl Into<String>) -> Fail {
    fail(2, m)
}
fn not_checked(m: impl Into<String>) -> Fail {
    fail(3, m)
}

fn say(line: &str) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{line}");
    let _ = o.flush();
}

fn say_next(text: &str) {
    say(&format!("next: {text}"));
}

type Say<'a> = &'a mut dyn FnMut(&str);

fn first_line(s: &str) -> &str {
    s.split('\n').next().unwrap_or("").trim_end_matches('\r')
}

fn short7(s: &str) -> String {
    s.chars().take(7).collect()
}

fn lines_of(s: &str) -> Vec<String> {
    s.split('\n')
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect()
}

fn non_empty_lines(s: &str) -> Vec<String> {
    lines_of(s).into_iter().filter(|l| !l.is_empty()).collect()
}

// ---------------------------------------------------------------------------------------------
// контекст

struct Ctx {
    /// Checkout, у якому працюємо.
    root: String,
    /// Головний checkout — спільний стан.
    main_root: String,
    base: String,
    /// Відносно main_root, зі слешами `/`.
    wt_root: String,
    mode: Option<String>,
    after_merge: Value,
    out_dir: Option<String>,
    /// `pr.ci.required` (#316): перевіряти CI голови PR. Типово false — поведінка без змін.
    ci_required: bool,
    /// Стеля чекання CI в секундах (`pr.ci.timeout`, `-CiTimeout`).
    ci_timeout: f64,
    /// `-AllowNoCi`: дозволяє злиття лише коли перевірок немає зовсім (стан `none`).
    allow_no_ci: bool,
}

// ---------------------------------------------------------------------------------------------
// CI (#316)
//
// План: ключ `pr.ci.required` (типово вимкнено; для land — також значення з профілю на origin/<base>, щоб PR
// не вимкнув власну перевірку), `pr.ci.timeout` (типово 900 с). Стан береться з `statusCheckRollup` того ж
// `gh pr view`/`gh pr list`, з якого береться голова PR, тож `--match-head-commit` прив'язаний до
// перевіреної голови. land: pass — далі; fail — код 1 з іменами; pending до стелі — код 3; none — код 3 після
// короткого чекання (CI міг ще не стартувати), якщо не `-AllowNoCi`. ready друкує стан, watch додає колонку.

const CI_DEFAULT_TIMEOUT: f64 = 900.0;
const CI_POLL_MAX: f64 = 15.0;
/// Скільки чекати появи перших перевірок, перш ніж вважати стан `none` остаточним.
const CI_NONE_GRACE: f64 = 120.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ci {
    Pass,
    Fail,
    Pending,
    None,
}

impl Ci {
    fn word(self) -> &'static str {
        match self {
            Ci::Pass => "pass",
            Ci::Fail => "fail",
            Ci::Pending => "pending",
            Ci::None => "none",
        }
    }
}

/// Стан CI з `statusCheckRollup` (порт `ciState` agent-kit): (стан, імена червоних, кількість перевірок).
/// Порожньо чи немає поля — `none`: не зелене, CI міг ще не стартувати. Червона перевірка перемагає
/// незавершені. SKIPPED і NEUTRAL — не червоні.
fn ci_state(rollup: Option<&Value>) -> (Ci, Vec<String>, usize) {
    let Some(items) = rollup.and_then(Value::as_array).filter(|a| !a.is_empty()) else {
        return (Ci::None, Vec::new(), 0);
    };
    let mut pending = false;
    let mut failed: Vec<String> = Vec::new();
    for c in items {
        let up = |k: &str| {
            c.get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_uppercase()
        };
        let conclusion = up("conclusion");
        let s = if conclusion.is_empty() {
            up("state")
        } else {
            conclusion
        };
        let status = up("status");
        if matches!(
            s.as_str(),
            "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE"
        ) {
            let name = ["name", "context"]
                .iter()
                .find_map(|k| c.get(*k).and_then(Value::as_str).filter(|n| !n.is_empty()))
                .unwrap_or("?");
            failed.push(name.to_string());
        } else if (!status.is_empty() && status != "COMPLETED")
            || s == "PENDING"
            || s == "EXPECTED"
            || s.is_empty()
        {
            pending = true;
        }
    }
    let state = if !failed.is_empty() {
        Ci::Fail
    } else if pending {
        Ci::Pending
    } else {
        Ci::Pass
    };
    (state, failed, items.len())
}

/// `pr.ci.required` з профілю: відсутнє — false; не булеве — «не перевірено».
fn ci_required_of(v: Option<&Value>) -> R<bool> {
    match v {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(not_checked(
            "pr.ci.required має бути true або false".to_string(),
        )),
    }
}

/// Стеля чекання CI в секундах: число від 0 до 86400.
fn ci_seconds(raw: &str, what: &str) -> R<f64> {
    raw.trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 86400.0)
        .ok_or_else(|| usage_err(format!("{what}: потрібне число секунд (до 86400)")))
}

fn assert_workspace_mode(v: Option<&Value>) -> R<String> {
    match v {
        None | Some(Value::Null) => Err(not_checked(
            "поле профілю \"workspace.mode\" порожнє (null); допустимі: shared, worktree",
        )),
        Some(v) => {
            let s = profile::ps_string(v);
            // Чутливо до регістру: далі режим порівнюють точно, і "Shared" трактувався б як не-shared.
            if s != "shared" && s != "worktree" {
                return Err(not_checked(format!(
                    "поле профілю \"workspace.mode\" має значення \"{s}\"; допустимі: shared, worktree"
                )));
            }
            Ok(s)
        }
    }
}

/// `Resolve-KitInsidePath`: відносний шлях усередині головного checkout: без '..', не абсолютний.
fn resolve_inside_path(value: &str, field: &str) -> R<String> {
    let mut clean = value.trim().replace('\\', "/");
    while clean.ends_with('/') {
        clean.pop();
    }
    if let Some(rest) = clean.strip_prefix("./") {
        clean = rest.to_string();
    }
    let b = clean.as_bytes();
    let rooted =
        clean.starts_with('/') || (b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic());
    if clean.is_empty()
        || rooted
        || clean
            .split('/')
            .any(|s| s == ".." || s == "." || s.is_empty())
    {
        return Err(not_checked(format!(
            "поле профілю \"{field}\" має бути шляхом відносно головного checkout, без '..': отримано \"{value}\""
        )));
    }
    Ok(clean)
}

// ---------------------------------------------------------------------------------------------
// git, шляхи, gh

struct G {
    ok: bool,
    raw: String,
    out: String,
    err: String,
}

/// git: stdout і stderr окремо, код виходу в результаті (`Invoke-PgGit`).
fn pg(args: &[&str], cwd: &str) -> G {
    match git::run(Path::new(cwd), args, None, true) {
        Ok(o) => {
            let raw = String::from_utf8_lossy(&o.stdout).to_string();
            let err = String::from_utf8_lossy(&o.stderr);
            G {
                ok: o.code == 0,
                out: raw.trim().to_string(),
                err: first_line(err.trim()).to_string(),
                raw,
            }
        }
        Err(e) => G {
            ok: false,
            raw: String::new(),
            out: String::new(),
            err: format!("git не запускається: {e}"),
        },
    }
}

/// stdout git (trim) або відмова з першим рядком stderr.
fn pg_get(args: &[&str], cwd: &str) -> R<String> {
    let r = pg(args, cwd);
    if !r.ok {
        return Err(refusal(format!("git {}: {}", args.join(" "), r.err)));
    }
    Ok(r.out)
}

fn fmt_path(p: &str) -> String {
    let full = sdd::full_path(p, ".").replace('\\', "/");
    if full.len() > 1 && full.ends_with('/') && !(full.len() == 3 && full.as_bytes()[1] == b':') {
        return full.trim_end_matches('/').to_string();
    }
    full
}

fn same(a: &str, b: &str) -> bool {
    fmt_path(a).eq_ignore_ascii_case(&fmt_path(b))
}

fn inside_path(path: &str, dir: &str) -> bool {
    let p = fmt_path(path).to_lowercase();
    let d = fmt_path(dir).to_lowercase();
    p == d || p.starts_with(&format!("{}/", d.trim_end_matches('/')))
}

struct Wt {
    path: String,
    branch: Option<String>,
}

fn worktrees(cwd: &str) -> R<Vec<Wt>> {
    let mut list: Vec<Wt> = Vec::new();
    for line in lines_of(&pg_get(&["worktree", "list", "--porcelain"], cwd)?) {
        if let Some(p) = line.strip_prefix("worktree ") {
            list.push(Wt {
                path: sdd::full_path(p, cwd),
                branch: None,
            });
        } else if let Some(b) = line.strip_prefix("branch ")
            && let Some(cur) = list.last_mut()
        {
            cur.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
        }
    }
    Ok(list)
}

fn is_ignored(root: &str, rel: &str) -> bool {
    pg(&["check-ignore", "-q", "--no-index", rel], root).ok
}

fn gh_unavailable_or(e: gh::GhError, label: &str) -> Fail {
    match e {
        gh::GhError::Unavailable(m) => not_checked(format!("{label}: {m}")),
        gh::GhError::Failed(m) | gh::GhError::BadJson(m) => refusal(m),
    }
}

/// gh: «не перевірено» (3), коли його немає чи не залогінений; збій команди — відмова (1).
fn gh_run(ctx: &Ctx, args: &[&str]) -> R<String> {
    gh::run(
        args,
        Path::new(&ctx.main_root),
        Duration::from_secs(gh::TIMEOUT_SEC),
    )
    .map_err(|e| {
        gh_unavailable_or(
            e,
            &format!(
                "gh {}",
                args.iter().take(2).copied().collect::<Vec<_>>().join(" ")
            ),
        )
    })
}

fn gh_json(ctx: &Ctx, args: &[&str]) -> R<Vec<Value>> {
    gh::run_json(args, Path::new(&ctx.main_root)).map_err(|e| {
        gh_unavailable_or(
            e,
            &format!(
                "gh {}",
                args.iter().take(2).copied().collect::<Vec<_>>().join(" ")
            ),
        )
    })
}

/// Стан PR із обчисленим `conflict` (`Get-KitPrState`): CONFLICTING чи DIRTY.
struct Pr {
    v: Value,
    conflict: bool,
}

impl Pr {
    fn s(&self, k: &str) -> String {
        match self.v.get(k) {
            Some(Value::Null) | None => String::new(),
            Some(v) => profile::ps_string(v),
        }
    }
    fn b(&self, k: &str) -> bool {
        self.v.get(k).and_then(Value::as_bool).unwrap_or(false)
    }
    fn number(&self) -> String {
        self.s("number")
    }
    fn merge_oid(&self) -> Option<String> {
        self.v
            .get("mergeCommit")
            .and_then(|m| m.get("oid"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }
    fn cross(&self) -> bool {
        self.b("isCrossRepository")
    }
}

fn get_pr(ctx: &Ctx, pr: Option<&str>, fields: &[&str]) -> R<Pr> {
    let target = match pr.filter(|s| !s.is_empty()) {
        Some(p) => p.to_string(),
        None => {
            let b = pg_get(&["branch", "--show-current"], &ctx.root)?;
            if b.is_empty() {
                return Err(usage_err(
                    "detached HEAD: перемкнись на гілку або назви номер PR",
                ));
            }
            b
        }
    };
    let mut all: Vec<&str> = Vec::new();
    for f in fields
        .iter()
        .chain(["mergeable", "mergeStateStatus"].iter())
    {
        if !all.contains(f) {
            all.push(f);
        }
    }
    let joined = all.join(",");
    let items = gh::run_json(
        &["pr", "view", &target, "--json", &joined],
        Path::new(&ctx.main_root),
    )
    .map_err(|e| match e {
        gh::GhError::Unavailable(m) => not_checked(format!("gh pr view: {m}")),
        gh::GhError::Failed(m) | gh::GhError::BadJson(m) => refusal(m),
    })?;
    let Some(v) = items.into_iter().next() else {
        return Err(refusal(format!("gh pr view {target}: порожня відповідь")));
    };
    let conflict = v.get("mergeable").and_then(Value::as_str) == Some("CONFLICTING")
        || v.get("mergeStateStatus").and_then(Value::as_str) == Some("DIRTY");
    Ok(Pr { v, conflict })
}

fn conflict_next(ctx: &Ctx, branch: &str, base: &str, then: &str) -> R<String> {
    let wts = worktrees(&ctx.main_root)?;
    let wt = wts.iter().find(|w| w.branch.as_deref() == Some(branch));
    Ok(format!(
        "git -C {} merge origin/{base}, розв'яжи, pr-gate open, потім {then}",
        wt.map_or("<worktree гілки>", |w| w.path.as_str())
    ))
}

/// Захищені гілки: main, base профілю, base цього виклику, ціль origin/HEAD і кожне дзеркало storage/*.
fn protected(ctx: &Ctx, extra: &[&str]) -> R<Vec<String>> {
    let mut set: Vec<String> = Vec::new();
    for b in ["main", ctx.base.as_str()].iter().chain(extra.iter()) {
        if !b.is_empty() {
            set.push((*b).to_string());
        }
    }
    let head = pg(
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
        &ctx.main_root,
    );
    if head.ok
        && let Some(n) = head.out.strip_prefix("refs/remotes/origin/")
        && !n.is_empty()
    {
        set.push(n.to_string());
    }
    let mirrors = pg(
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/storage/",
            "refs/remotes/origin/storage/",
        ],
        &ctx.main_root,
    );
    if !mirrors.ok {
        return Err(refusal(format!(
            "pr-gate: не прочитано дзеркала storage/*: {}",
            mirrors.err
        )));
    }
    for r in lines_of(&mirrors.out) {
        let name = r
            .strip_prefix("refs/heads/")
            .or_else(|| r.strip_prefix("refs/remotes/origin/"));
        if let Some(n) = name
            && n.starts_with("storage/")
            && n.len() > "storage/".len()
        {
            set.push(n.to_string());
        }
    }
    Ok(set)
}

fn ref_path(branch: &str) -> String {
    fn enc(seg: &str) -> String {
        let mut o = String::new();
        for b in seg.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
                o.push(b as char);
            } else {
                o.push_str(&format!("%{b:02X}"));
            }
        }
        o
    }
    branch.split('/').map(enc).collect::<Vec<_>>().join("/")
}

/// Видалення гілки на origin через gh api — лише коли гілка не захищена й її верхівка на origin дорівнює
/// `expected`. Повертає true, коли видалено.
fn remove_remote_branch(
    ctx: &Ctx,
    name: &str,
    expected: &str,
    prot: &[String],
    out: Say,
) -> R<bool> {
    if prot.iter().any(|p| p == name) {
        out(&format!(
            "віддалену гілку {name} лишено: захищена (main, base чи ціль origin/HEAD)"
        ));
        return Ok(false);
    }
    let ref_path_full = format!("repos/{{owner}}/{{repo}}/git/refs/heads/{}", ref_path(name));
    let read_path = format!("repos/{{owner}}/{{repo}}/git/ref/heads/{}", ref_path(name));
    let tip = match gh::run(
        &["api", &read_path, "--jq", ".object.sha"],
        Path::new(&ctx.main_root),
        Duration::from_secs(gh::TIMEOUT_SEC),
    ) {
        Ok(t) => t,
        Err(gh::GhError::Unavailable(m)) => return Err(not_checked(format!("gh api: {m}"))),
        Err(gh::GhError::Failed(m)) | Err(gh::GhError::BadJson(m)) => {
            let low = m.to_lowercase();
            if low.contains("404") || low.contains("not found") {
                out(&format!("віддаленої гілки {name} немає"));
                return Ok(false);
            }
            return Err(refusal(m));
        }
    };
    let tip = tip.trim().to_string();
    if tip != expected {
        let shown = if tip.is_empty() {
            "невідома".to_string()
        } else {
            short7(&tip)
        };
        out(&format!(
            "віддалену гілку {name} лишено: її верхівка на origin ({shown}) не дорівнює {}, тож там є зайві коміти; видали сам, якщо вона не потрібна: gh api -X DELETE {ref_path_full}",
            short7(expected)
        ));
        return Ok(false);
    }
    gh_run(ctx, &["api", "-X", "DELETE", &ref_path_full])?;
    Ok(true)
}

// ---------------------------------------------------------------------------------------------
// open, ready

fn open(ctx: &Ctx, o: &Opts) -> R<i32> {
    let branch = pg_get(&["branch", "--show-current"], &ctx.root)?;
    if branch.is_empty() {
        return Err(usage_err("detached HEAD: спершу перемкнись на гілку"));
    }
    let base_arg = o.base.as_deref().filter(|s| !s.is_empty());
    let target = base_arg.unwrap_or(&ctx.base).to_string();
    // Агенти пушать гілки блоків без питання: base і main pr-gate не пушить ніколи, навіть із -Base іншої гілки.
    let extra: Vec<&str> = base_arg.into_iter().collect();
    if protected(ctx, &extra)?.contains(&branch) || branch.starts_with("storage/") {
        return Err(usage_err(format!(
            "на {branch}: pr-gate ніколи не пушить захищену гілку (main, base, ціль origin/HEAD, дзеркало storage/*); відкривай PR із гілки задачі"
        )));
    }
    if target.starts_with("storage/") {
        return Err(usage_err(format!(
            "-Base {target}: PR у дзеркало сховища не відкривається; base — головна гілка чи гілка задачі"
        )));
    }
    // Лише звичайний push і явний refspec у гілку з тим самим іменем. Force не існує.
    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
    pg_get(&["push", "-u", "origin", &refspec], &ctx.root)?;
    say(&format!("запушено {branch}"));
    let existing = gh_json(
        ctx,
        &[
            "pr",
            "list",
            "--head",
            &branch,
            "--state",
            "open",
            "--json",
            "url,number,isDraft",
        ],
    )?;
    if let Some(p) = existing.iter().find(|v| !v.is_null()) {
        let n = p.get("number").map(profile::ps_string).unwrap_or_default();
        let is_draft = p.get("isDraft").and_then(Value::as_bool).unwrap_or(false);
        let url = p.get("url").map(profile::ps_string).unwrap_or_default();
        say(&format!(
            "PR уже є ({}): {url}",
            if is_draft {
                "draft"
            } else {
                "готовий до рев'ю"
            }
        ));
        if o.draft && !is_draft {
            say("примітка: PR уже готовий до рев'ю; -Draft його назад у draft не повертає");
        }
        let title = o.title.as_deref().filter(|s| !s.is_empty());
        let body = o.body_file.as_deref().filter(|s| !s.is_empty());
        let mut edit: Vec<&str> = Vec::new();
        if let Some(t) = title {
            edit.extend(["--title", t]);
        }
        if let Some(b) = body {
            edit.extend(["--body-file", b]);
        }
        if !edit.is_empty() {
            let mut a = vec!["pr", "edit", n.as_str()];
            a.extend(edit);
            gh_run(ctx, &a)?;
            let mut what: Vec<&str> = Vec::new();
            if title.is_some() {
                what.push("назву");
            }
            if body.is_some() {
                what.push("тіло");
            }
            say(&format!("оновлено {}: #{n}", what.join(" і ")));
        }
        say_next(&format!("pr-gate land {n}"));
        return Ok(0);
    }
    let title = o.title.as_deref().filter(|s| !s.is_empty());
    let body = o.body_file.as_deref().filter(|s| !s.is_empty());
    let mut a: Vec<&str> = vec!["pr", "create", "--base", &target, "--head", &branch];
    if o.draft {
        a.push("--draft");
    }
    if let Some(t) = title {
        a.extend(["--title", t]);
    }
    if let Some(b) = body {
        a.extend(["--body-file", b]);
    }
    if title.is_none() || body.is_none() {
        a.push("--fill");
    }
    let out = gh_run(ctx, &a)?;
    let url = lines_of(&out).pop().unwrap_or_default();
    say(&format!(
        "PR створено{}: {url}",
        if o.draft { " (draft)" } else { "" }
    ));
    say_next(&format!(
        "pr-gate land {}",
        url.rsplit('/').next().unwrap_or("")
    ));
    Ok(0)
}

fn ready(ctx: &Ctx, pr: Option<&str>) -> R<i32> {
    let mut fields = vec!["number", "state", "isDraft"];
    if ctx.ci_required {
        fields.push("statusCheckRollup");
    }
    let p = get_pr(ctx, pr, &fields)?;
    let n = p.number();
    if p.s("state") != "OPEN" {
        return Err(refusal(format!(
            "#{n} має стан {}: готовим позначати нічого",
            p.s("state")
        )));
    }
    if !p.b("isDraft") {
        say(&format!("#{n} уже готовий до рев'ю"));
    } else {
        gh_run(ctx, &["pr", "ready", &n])?;
        say(&format!("готово: #{n} позначено готовим до рев'ю"));
    }
    if ctx.ci_required {
        let (st, failed, total) = ci_state(p.v.get("statusCheckRollup"));
        let detail = match st {
            Ci::Fail => format!(" ({})", failed.join(", ")),
            Ci::None => String::new(),
            _ => format!(" ({total})"),
        };
        say(&format!("CI #{n}: {}{detail}", st.word()));
    }
    say_next(&format!("pr-gate land {n}"));
    Ok(0)
}

// ---------------------------------------------------------------------------------------------
// merge

/// Перевірки й злиття одного PR. Гейт: PR OPEN, не draft, не конфліктний, mergeable == MERGEABLE.
fn merge_checked(ctx: &Ctx, p: &Pr, method: &str, out: Say) -> R<()> {
    let n = p.number();
    let stop = |why: &str, hint: Option<&str>| -> Fail {
        refusal(format!(
            "НЕ ЗЛИТО #{n}: {why}{}",
            hint.map_or(String::new(), |h| format!("\n{h}"))
        ))
    };
    if p.s("state") != "OPEN" {
        return Err(stop(&format!("стан {}", p.s("state")), None));
    }
    // land дозволено без запиту (ADR-0017), тож межа — тут: лише PR з цього репозиторію і ніколи в чи з дзеркала.
    if p.cross() {
        return Err(stop(
            "PR з форка: pr-gate такі не зливає",
            Some("злий сам після рев'ю: gh pr merge"),
        ));
    }
    if p.s("baseRefName").starts_with("storage/") || p.s("headRefName").starts_with("storage/") {
        return Err(stop(
            &format!(
                "base {}, head {}: дзеркало сховища storage/* дописує лише kit sync",
                p.s("baseRefName"),
                p.s("headRefName")
            ),
            None,
        ));
    }
    if p.b("isDraft") {
        return Err(stop(
            "draft",
            Some(&format!(
                "pr-gate ready {n} (або pr-gate land {n} сам позначить готовим)"
            )),
        ));
    }
    if p.conflict {
        let next = conflict_next(
            ctx,
            &p.s("headRefName"),
            &p.s("baseRefName"),
            &format!("pr-gate land {n}"),
        )?;
        return Err(stop(
            &format!("PR у конфлікті з {}", p.s("baseRefName")),
            Some(&next),
        ));
    }
    // UNKNOWN — GitHub ще рахує; це «не перевірено», а не провал.
    let mergeable = p.s("mergeable");
    if mergeable == "UNKNOWN" {
        return Err(not_checked(format!(
            "НЕ ЗЛИТО #{n}: mergeable UNKNOWN (GitHub ще рахує); повтори пізніше"
        )));
    }
    if mergeable != "MERGEABLE" {
        return Err(stop(&format!("mergeable {mergeable}"), None));
    }
    // --match-head-commit: якщо після перевірки хтось запушив, GitHub відмовить.
    let flag = format!("--{method}");
    gh_run(
        ctx,
        &[
            "pr",
            "merge",
            &n,
            &flag,
            "--match-head-commit",
            &p.s("headRefOid"),
        ],
    )?;
    let after = get_pr(ctx, Some(&n), &["state", "mergeCommit"])?;
    if after.s("state") != "MERGED" {
        return Err(stop(
            &format!(
                "gh pr merge повернув керування, але стан {}; гілку лишено",
                after.s("state")
            ),
            None,
        ));
    }
    let oid = after
        .merge_oid()
        .map_or_else(|| "?".to_string(), |o| short7(&o));
    out(&format!("ЗЛИТО #{n} як {oid}"));
    // Гілку — лише після підтвердженого злиття; гілка з форка не наша.
    if p.cross() {
        out(&format!(
            "гілка {} у форку: не видалено",
            p.s("headRefName")
        ));
    } else {
        let prot = protected(ctx, &[&p.s("baseRefName")])?;
        if remove_remote_branch(ctx, &p.s("headRefName"), &p.s("headRefOid"), &prot, out)? {
            out(&format!("видалено віддалену гілку {}", p.s("headRefName")));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// start

/// Slug з назви issue: частина до «:», лише a-z0-9, до 30 символів по межі слова; кирилиця дає «task».
fn slug_of(title: &str) -> String {
    let head = title.split(':').next().unwrap_or("").to_lowercase();
    let folded: String = head.chars().filter_map(fold_latin).collect();
    let re = Regex::new("[a-z0-9]+").expect("regex");
    let mut slug = String::new();
    for m in re.find_iter(&folded) {
        let next = if slug.is_empty() {
            m.as_str().to_string()
        } else {
            format!("{slug}-{}", m.as_str())
        };
        if next.len() > 30 {
            break;
        }
        slug = next;
    }
    if slug.is_empty() {
        "task".to_string()
    } else {
        slug
    }
}

/// Нормалізація FormD з відкиданням позначок (`\p{Mn}`) для латинських літер із діакритикою; решту лишає.
fn fold_latin(c: char) -> Option<char> {
    if ('\u{300}'..='\u{36f}').contains(&c) {
        return None;
    }
    let table: [(&str, char); 20] = [
        ("àáâãäåāăą", 'a'),
        ("çćĉċč", 'c'),
        ("ďđ", 'd'),
        ("èéêëēĕėęě", 'e'),
        ("ĝğġģ", 'g'),
        ("ĥ", 'h'),
        ("ìíîïĩīĭį", 'i'),
        ("ĵ", 'j'),
        ("ķ", 'k'),
        ("ĺļľ", 'l'),
        ("ñńņň", 'n'),
        ("òóôõöōŏő", 'o'),
        ("ŕŗř", 'r'),
        ("śŝşš", 's'),
        ("ţť", 't'),
        ("ùúûüũūŭůűų", 'u'),
        ("ŵ", 'w'),
        ("ýÿŷ", 'y'),
        ("źżž", 'z'),
        ("ǎ", 'a'),
    ];
    for (set, base) in table {
        // `đ` не розкладається в FormD і лишається як є.
        if set.contains(c) && c != 'đ' {
            return Some(base);
        }
    }
    Some(c)
}

/// Копія гітігнорованих файлів із `.worktreeinclude` у новий worktree; повертає відносні шляхи.
fn copy_worktree_include(root: &str, dest: &str, skip: &[&str]) -> Vec<String> {
    let spec = format!("{}\\{INCLUDE_FILE}", root.trim_end_matches('\\'));
    if !Path::new(&spec).exists() {
        return Vec::new();
    }
    let exclude = format!("--exclude-from={spec}");
    let Ok(o) = git::run(
        Path::new(root),
        &["ls-files", "-z", "--others", "--ignored", &exclude],
        None,
        true,
    ) else {
        return Vec::new();
    };
    if o.code > 1 {
        return Vec::new();
    }
    let nul = |b: &[u8]| -> Vec<String> {
        String::from_utf8_lossy(b)
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    };
    let listed = nul(&o.stdout);
    if listed.is_empty() {
        return Vec::new();
    }
    let input = format!("{}\0", listed.join("\0"));
    let Ok(ig) = git::run(
        Path::new(root),
        &["check-ignore", "-z", "--stdin"],
        Some(input.as_bytes()),
        true,
    ) else {
        return Vec::new();
    };
    if ig.code > 1 {
        return Vec::new();
    }
    let ignored: HashSet<String> = nul(&ig.stdout).into_iter().collect();
    let mut copied = Vec::new();
    for rel in listed {
        if !ignored.contains(&rel) {
            continue;
        }
        if skip
            .iter()
            .any(|s| rel == *s || rel.starts_with(&format!("{}/", s.trim_end_matches('/'))))
        {
            continue;
        }
        let to = format!("{}\\{}", dest.trim_end_matches('\\'), sdd::bs(&rel));
        if Path::new(&to).exists() {
            continue;
        }
        if let Some(parent) = Path::new(&to).parent() {
            let _ = fs::create_dir_all(parent);
        }
        let from = format!("{}\\{}", root.trim_end_matches('\\'), sdd::bs(&rel));
        if fs::copy(&from, &to).is_ok() {
            copied.push(rel);
        }
    }
    copied
}

fn copied_line(copied: &[String]) -> String {
    if copied.is_empty() {
        return String::new();
    }
    let shown = copied
        .iter()
        .take(5)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "скопійовано з {INCLUDE_FILE}: {shown}{}",
        if copied.len() > 5 {
            format!(" (ще {})", copied.len() - 5)
        } else {
            String::new()
        }
    )
}

fn start(ctx: &Ctx, issue: &str, slug: Option<&str>, resume: bool) -> R<i32> {
    if issue.is_empty() || !issue.bytes().all(|b| b.is_ascii_digit()) {
        return Err(usage_err("start: назви номер issue"));
    }
    if let Some(s) = slug.filter(|s| !s.is_empty()) {
        let ok = Regex::new("^[a-z0-9]+(-[a-z0-9]+)*$")
            .expect("regex")
            .is_match(s);
        if !ok {
            return Err(usage_err("start: slug — слова a-z0-9, з'єднані «-»"));
        }
    }
    // shared: одне дерево, одна база агента. Гілку обирає архітектор чи власник (ADR-0005).
    if ctx.mode.as_deref() == Some("shared") {
        return Err(refusal(
            "start: workspace.mode = shared: гілку задачі обирає архітектор чи власник, а перемикання гілки в спільному дереві зсуває HEAD іншим сесіям\nпрацюй у наявній гілці; worktree для задач — лише в профілі з workspace.mode = worktree",
        ));
    }
    if ctx.mode.as_deref() != Some("worktree") {
        return Err(not_checked(
            "поле профілю \"workspace.mode\" має бути \"shared\" або \"worktree\"",
        ));
    }
    let root = ctx.main_root.as_str();
    let base = ctx.base.as_str();
    let gi = gh_json(
        ctx,
        &["issue", "view", issue, "--json", "number,title,state"],
    )?;
    let Some(gh_issue) = gi.into_iter().next() else {
        return Err(refusal(format!("gh issue view {issue}: порожня відповідь")));
    };
    let title = gh_issue
        .get("title")
        .map(profile::ps_string)
        .unwrap_or_default();
    let state = gh_issue
        .get("state")
        .map(profile::ps_string)
        .unwrap_or_default();
    if state != "OPEN" {
        say(&format!("увага: issue #{issue} має стан {state}"));
    }
    pg_get(&["fetch", "-q", "origin"], root)?;

    // Будь-яка гілка цієї задачі — навіть з іншим slug — означає, що робота вже почата.
    let prefix = format!("issue-{issue}-");
    let local_pat = format!("refs/heads/{prefix}*");
    let remote_pat = format!("refs/remotes/origin/{prefix}*");
    let mut local: Vec<String> = non_empty_lines(&pg_get(
        &["for-each-ref", "--format=%(refname:short)", &local_pat],
        root,
    )?);
    let mut remote: Vec<String> = non_empty_lines(&pg_get(
        &["for-each-ref", "--format=%(refname:short)", &remote_pat],
        root,
    )?)
    .into_iter()
    .map(|b| b.strip_prefix("origin/").unwrap_or(&b).to_string())
    .collect();
    let wts = worktrees(root)?;
    // Гілка, вміщена в origin/<base>, — не «робота вже почата».
    let base_ref = format!("origin/{base}");
    let is_merged = |r: &str| pg(&["merge-base", "--is-ancestor", r, &base_ref], root).ok;
    let mut live: Vec<String> = Vec::new();
    for b in &local {
        let held = wts.iter().any(|w| w.branch.as_deref() == Some(b));
        if !held && is_merged(&format!("refs/heads/{b}")) && pg(&["branch", "-D", b], root).ok {
            say(&format!(
                "видалено злиту локальну гілку {b} (вміщена в {base_ref})"
            ));
        } else {
            live.push(b.clone());
        }
    }
    local = live;
    remote.retain(|b| local.contains(b) || !is_merged(&format!("refs/remotes/origin/{b}")));
    let existing = local.first().or_else(|| remote.first()).cloned();
    if let Some(ex) = &existing {
        if let Some(h) = wts.iter().find(|w| w.branch.as_deref() == Some(ex)) {
            return Err(refusal(format!(
                "ВІДМОВА: issue #{issue} уже має гілку {ex} у worktree {}; продовжуй: cd {}",
                h.path, h.path
            )));
        }
        if !resume {
            return Err(refusal(format!(
                "ВІДМОВА: issue #{issue} уже має гілку {ex}{}; продовжити: pr-gate start {issue} -Resume",
                if local.contains(ex) {
                    ""
                } else {
                    " на origin"
                }
            )));
        }
    } else if resume {
        return Err(refusal(format!(
            "ВІДМОВА: у issue #{issue} немає гілки {prefix}* для продовження; почати: pr-gate start {issue}"
        )));
    }
    let branch = match &existing {
        Some(e) => e.clone(),
        None => format!(
            "{prefix}{}",
            slug.filter(|s| !s.is_empty())
                .map_or_else(|| slug_of(&title), str::to_string)
        ),
    };

    // Тека worktree — номер і slug гілки: `issue-56-fix` -> `<root>/56-fix`.
    let tail = branch["issue-".len()..].to_string();
    let path = sdd::full_path(&format!("{}/{tail}", ctx.wt_root), root);
    // Worktree у репо: без рядка в .gitignore головний checkout бачить його як нетрекнуту теку.
    if !is_ignored(root, &format!("{}/{tail}", ctx.wt_root)) {
        return Err(refusal(format!(
            "ВІДМОВА: {}/ не git-ignored у {root}; додай \"{}/\" у .gitignore, потім pr-gate start {issue}{}",
            ctx.wt_root,
            ctx.wt_root,
            if resume { " -Resume" } else { "" }
        )));
    }
    if Path::new(&path).exists() {
        let held = wts.iter().find(|w| same(&w.path, &path));
        let tail_msg = match held {
            Some(h) => format!(
                " (worktree гілки {}); продовжуй: cd {path}",
                h.branch.as_deref().unwrap_or("відокремленого HEAD")
            ),
            None => "; прибери його або дай інший slug".to_string(),
        };
        return Err(refusal(format!("ВІДМОВА: {path} уже існує{tail_msg}")));
    }
    if let Some(parent) = Path::new(&path).parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Some(ex) = existing.as_ref().filter(|e| local.contains(e)) {
        pg_get(&["worktree", "add", "-q", &path, ex], root)?;
        say(&format!(
            "продовжено #{issue} \"{title}\"\n{path}\nгілка {ex} (локальна, {})",
            pg_get(&["rev-parse", "--short", ex], root)?
        ));
    } else if let Some(ex) = &existing {
        // Гілка лише на origin: локальна з її верхівки, upstream — та сама гілка на origin, не base.
        let origin_ref = format!("origin/{ex}");
        pg_get(
            &[
                "worktree",
                "add",
                "-q",
                "--track",
                "-b",
                ex,
                &path,
                &origin_ref,
            ],
            root,
        )?;
        say(&format!(
            "продовжено #{issue} \"{title}\"\n{path}\nгілка {ex} з origin/{ex} ({})",
            pg_get(&["rev-parse", "--short", &origin_ref], root)?
        ));
    } else {
        pg_get(
            &["worktree", "add", "-q", "-b", &branch, &path, &base_ref],
            root,
        )?;
        // Без upstream на origin/<base>: інакше `git push` без аргументів пішов би в base.
        let _ = pg(&["branch", "--unset-upstream", &branch], root);
        say(&format!(
            "розпочато #{issue} \"{title}\"\n{path}\nгілка {branch} від origin/{base} ({})",
            pg_get(&["rev-parse", "--short", &base_ref], root)?
        ));
    }
    // Локальні налаштування (дозволи, профіль) не в git: без копії сесія у worktree їх не мала б.
    let copied = copied_line(&copy_worktree_include(root, &path, &[ctx.wt_root.as_str()]));
    if !copied.is_empty() {
        say(&copied);
    }
    say_next(&format!(
        "cd {path}; працюй і коміть там, потім pr-gate open"
    ));
    Ok(0)
}

// ---------------------------------------------------------------------------------------------
// after-merge

/// Glob (`**`, `*`, `?`) -> регулярний вираз по відносному шляху зі слешами `/`.
fn glob_regex(glob: &str) -> String {
    let c: Vec<char> = glob.chars().collect();
    let mut sb = String::from("^");
    let mut i = 0;
    while i < c.len() {
        if c[i] == '*' && i + 1 < c.len() && c[i + 1] == '*' {
            if i + 2 < c.len() && c[i + 2] == '/' {
                sb.push_str("(?:.*/)?");
                i += 3;
            } else {
                sb.push_str(".*");
                i += 2;
            }
        } else if c[i] == '*' {
            sb.push_str("[^/]*");
            i += 1;
        } else if c[i] == '?' {
            sb.push_str("[^/]");
            i += 1;
        } else {
            sb.push_str(&regex::escape(&c[i].to_string()));
            i += 1;
        }
    }
    sb.push('$');
    sb
}

struct Ran {
    ok: bool,
    why: String,
    tail: Vec<String>,
}

/// Команда з argv без shell, у корені репо.
fn run_argv(argv: &[String], cwd: &str) -> Ran {
    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(cwd)
        .stdin(std::process::Stdio::null());
    match cmd.output() {
        Err(e) => Ran {
            ok: false,
            why: e.to_string(),
            tail: Vec::new(),
        },
        Ok(o) => {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
            let lines = non_empty_lines(text.trim());
            let skip = lines.len().saturating_sub(10);
            Ran {
                ok: o.status.success(),
                why: format!("код {}", o.status.code().unwrap_or(-1)),
                tail: lines[skip..].to_vec(),
            }
        }
    }
}

/// `pr.afterMerge`, яку land виконує: лише з проєктного профілю на коміті головної гілки, який назвав сам
/// origin (ls-remote --symref). Повертає (записи, ref, чи шари профілю дають інше значення).
fn reviewed_after_merge(
    main_root: &str,
    layered: Option<&Value>,
) -> R<(Value, String, bool, bool)> {
    let ls = pg(&["ls-remote", "--symref", "origin", "HEAD"], main_root);
    if !ls.ok {
        return Err(not_checked(format!(
            "pr.afterMerge: головну гілку origin не прочитано (git ls-remote): {}",
            ls.err
        )));
    }
    let (mut head_ref, mut sha) = (None, None);
    let ref_re = Regex::new(r"^ref: refs/heads/(\S+)\s+HEAD$").expect("regex");
    let sha_re = Regex::new(r"^([0-9a-f]{40,64})\s+HEAD$").expect("regex");
    for line in lines_of(&ls.out) {
        if let Some(c) = ref_re.captures(&line) {
            head_ref = Some(c[1].to_string());
        } else if let Some(c) = sha_re.captures(&line) {
            sha = Some(c[1].to_string());
        }
    }
    let (Some(rf), Some(sha)) = (head_ref, sha) else {
        return Err(not_checked(
            "pr.afterMerge: origin не назвав головної гілки (git ls-remote --symref origin HEAD)",
        ));
    };
    let fetch = pg(
        &["fetch", "-q", "origin", &format!("refs/heads/{rf}")],
        main_root,
    );
    if !fetch.ok || !pg(&["cat-file", "-e", &format!("{sha}^{{commit}}")], main_root).ok {
        return Err(not_checked(format!(
            "pr.afterMerge: коміт {} головної гілки origin/{rf} не отримано: {}",
            short7(&sha),
            fetch.err
        )));
    }
    let mut entries = Value::Array(Vec::new());
    // pr.ci.required з профілю на головній гілці origin: гілка задачі не вимкне власну перевірку (#316).
    let mut ci_committed = false;
    let show = pg(
        &["show", &format!("{sha}:.agents/kit.profile.json")],
        main_root,
    );
    if show.ok && !show.raw.trim().is_empty() {
        let j: Value =
            serde_json::from_str(&profile::strip_json_comments(&show.raw)).map_err(|e| {
                not_checked(format!(
                    "профіль .agents/kit.profile.json на origin/{rf} не JSON: {e}"
                ))
            })?;
        // Той самий простір імен, що для злитих шарів (ADR-0020): v8storagekit.pr цілком заміняє pr.
        let j = profile::apply_namespace(profile::lower_keys(j));
        if let Some(a) = j.get("pr").and_then(|p| p.get("aftermerge")) {
            entries = a.clone();
        }
        ci_committed = j
            .get("pr")
            .and_then(|p| p.get("ci"))
            .and_then(|c| c.get("required"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    }
    let norm = |v: Option<&Value>| match v {
        None | Some(Value::Null) => Value::Array(Vec::new()),
        Some(Value::Array(a)) if a.is_empty() => Value::Array(Vec::new()),
        Some(v) => v.clone(),
    };
    let ignored = norm(layered) != norm(Some(&entries));
    Ok((entries, format!("origin/{rf}"), ignored, ci_committed))
}

/// Проєктний крок після злиття: команда — argv без shell. Повертає число збоїв.
fn after_merge_commands(ctx: &Ctx, files: &[String], out: Say) -> R<usize> {
    let entries: Vec<Value> = match &ctx.after_merge {
        Value::Null => Vec::new(),
        Value::Array(a) => a.clone(),
        _ => {
            return Err(not_checked(
                "поле профілю \"pr.afterMerge\" має бути списком { paths, run }",
            ));
        }
    };
    let mut failed = 0;
    for (i, e) in entries.iter().enumerate() {
        let strs = |k: &str| -> Option<Vec<String>> {
            let arr = e.as_object()?.get(k)?.as_array()?;
            arr.iter().map(|x| x.as_str().map(str::to_string)).collect()
        };
        let bad = || {
            not_checked(format!(
                "поле профілю \"pr.afterMerge[{i}]\" потребує paths: [glob] і run: [argv]"
            ))
        };
        let (Some(run), Some(paths)) = (strs("run"), strs("paths")) else {
            return Err(bad());
        };
        if run.is_empty() {
            return Err(bad());
        }
        let regexes: Vec<Regex> = paths
            .iter()
            .map(|g| Regex::new(&glob_regex(g)).expect("glob regex"))
            .collect();
        let Some(hit) = files.iter().find(|f| regexes.iter().any(|r| r.is_match(f))) else {
            continue;
        };
        let shown = run.join(" ");
        let r = run_argv(&run, &ctx.root);
        if r.ok {
            out(&format!("after-merge: {shown} -> ok (збіглося {hit})"));
            continue;
        }
        failed += 1;
        out(&format!(
            "after-merge: {shown} -> ЗБІЙ {} (збіглося {hit})",
            r.why
        ));
        if !r.tail.is_empty() {
            out(&r
                .tail
                .iter()
                .map(|l| format!("  {l}"))
                .collect::<Vec<_>>()
                .join("\n"));
        }
    }
    Ok(failed)
}

/// Поради сусіднім worktree і команди pr.afterMerge. Повертає код.
fn after_merge_report(ctx: &Ctx, p: &Pr, out: Say) -> R<i32> {
    let merged: Vec<String> =
        p.v.get("files")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|f| f.get("path").and_then(Value::as_str).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
    let merged_set: HashSet<&str> = merged.iter().map(String::as_str).collect();
    let root = ctx.main_root.as_str();
    pg_get(&["fetch", "-q", "origin"], root)?;
    let base = format!("origin/{}", p.s("baseRefName"));
    let mut advised = 0;
    for wt in worktrees(root)? {
        let Some(branch) = wt.branch.as_deref() else {
            continue;
        };
        if branch == p.s("baseRefName") || branch == p.s("headRefName") {
            continue;
        }
        // Свої зміни гілки (від точки розходження) плюс незакомічене в дереві.
        let mb = pg_get(&["merge-base", &base, branch], &wt.path)?;
        let own = lines_of(&pg_get(&["diff", "--name-only", &mb, branch], &wt.path)?);
        let mut dirty = lines_of(&pg_get(&["diff", "--name-only", "HEAD"], &wt.path)?);
        dirty.extend(lines_of(&pg_get(
            &["ls-files", "--others", "--exclude-standard"],
            &wt.path,
        )?));
        let mut overlap: Vec<String> = Vec::new();
        for f in own.into_iter().chain(dirty) {
            if !f.is_empty() && merged_set.contains(f.as_str()) && !overlap.contains(&f) {
                overlap.push(f);
            }
        }
        if overlap.is_empty() {
            continue;
        }
        advised += 1;
        out(&format!(
            "{} ({branch}): торкається {} -> git -C {} merge {base}",
            wt.path,
            overlap.join(", "),
            wt.path
        ));
    }
    out(&if advised > 0 {
        format!("{advised} worktree мають злити {base}")
    } else {
        format!(
            "жодне worktree не торкається {} злитих файлів",
            merged_set.len()
        )
    });
    if after_merge_commands(ctx, &merged, out)? > 0 {
        return Ok(1);
    }
    Ok(0)
}

// ---------------------------------------------------------------------------------------------
// prune, cleanup

/// Чому gh не відповів — словами, а не першим рядком його stderr.
fn gh_why(unavailable: bool, m: &str) -> String {
    let low = m.to_lowercase();
    if unavailable && !low.contains("залогінений") {
        return "gh не встановлено".to_string();
    }
    if [
        "none of the git remotes",
        "no git remotes",
        "not a git repository",
    ]
    .iter()
    .any(|k| low.contains(k))
    {
        return "у цього репозиторію немає GitHub-remote".to_string();
    }
    if [
        "залогінений",
        "auth login",
        "not logged in",
        "authentication",
    ]
    .iter()
    .any(|k| low.contains(k))
    {
        return "gh не залогінений (gh auth login)".to_string();
    }
    let cut: String = m.chars().take(80).collect();
    format!("gh збій ({cut})")
}

struct Pruned {
    not_checked: usize,
}

/// Злиті гілки: вміст уже в origin/<base>, або верхівка — голова злитого PR (squash).
fn prune(ctx: &Ctx, out: Say) -> R<Pruned> {
    let base = ctx.base.as_str();
    let cwd = ctx.main_root.as_str();
    pg_get(&["fetch", "-q", "--prune", "origin"], cwd)?;
    let base_ref = format!("origin/{base}");
    let prot = protected(ctx, &[])?;
    let mut held: Vec<(String, String)> = Vec::new();
    for w in worktrees(cwd)? {
        if let Some(b) = w.branch {
            held.push((b, w.path));
        }
    }
    let mut branches: Vec<(String, String)> = Vec::new();
    for l in non_empty_lines(&pg_get(
        &[
            "for-each-ref",
            "--format=%(refname:short) %(objectname)",
            "refs/heads",
        ],
        cwd,
    )?) {
        let mut x = l.split(' ');
        branches.push((
            x.next().unwrap_or("").to_string(),
            x.next().unwrap_or("").to_string(),
        ));
    }
    // Один запит на всі PR: без gh squash-злиття не розпізнати — такі гілки «не перевірено».
    let prs: Option<Vec<Value>> = match gh::run_json(
        &[
            "pr",
            "list",
            "--state",
            "all",
            "--limit",
            "500",
            "--json",
            "number,state,headRefName,headRefOid",
        ],
        Path::new(cwd),
    ) {
        Ok(v) => Some(v),
        Err(gh::GhError::Unavailable(m)) => {
            out(&format!(
                "gh недоступний ({}): squash-злиті гілки не перевірено",
                gh_why(true, &m)
            ));
            None
        }
        Err(gh::GhError::Failed(m)) => {
            out(&format!(
                "gh недоступний ({}): squash-злиті гілки не перевірено",
                gh_why(false, &m)
            ));
            None
        }
        Err(gh::GhError::BadJson(m)) => return Err(refusal(m)),
    };
    let (mut deleted, mut skipped, mut unchecked) = (0, 0, 0);
    for (name, sha) in &branches {
        let label = format!("local {name}");
        if prot.contains(name) {
            continue;
        }
        if let Some((_, path)) = held.iter().find(|(b, _)| b == name) {
            skipped += 1;
            out(&format!("пропущено {label}: тримає worktree {path}"));
            continue;
        }
        let reason: Option<String>;
        if pg(&["merge-base", "--is-ancestor", sha, &base_ref], cwd).ok {
            reason = Some(format!("вміщена в {base_ref}"));
        } else {
            let m = prs.iter().flatten().find(|p| {
                p.get("headRefName").and_then(Value::as_str) == Some(name)
                    && p.get("state").and_then(Value::as_str) == Some("MERGED")
            });
            if let Some(m) = m {
                let num = m.get("number").map(profile::ps_string).unwrap_or_default();
                let oid = m.get("headRefOid").and_then(Value::as_str).unwrap_or("");
                if oid.eq_ignore_ascii_case(sha) {
                    reason = Some(format!("PR #{num} злито на цій верхівці"));
                } else {
                    skipped += 1;
                    out(&format!("пропущено {label}: коміти після злиття PR #{num}"));
                    continue;
                }
            } else if prs.is_none() {
                unchecked += 1;
                continue;
            } else {
                reason = None;
            }
        }
        let Some(reason) = reason else { continue };
        pg_get(&["branch", "-D", name], cwd)?;
        out(&format!("видалено {label} ({reason})"));
        deleted += 1;
    }
    out(&format!(
        "видалено {deleted}, пропущено {skipped}{}",
        if unchecked > 0 {
            format!(", не перевірено {unchecked}")
        } else {
            String::new()
        }
    ));
    Ok(Pruned {
        not_checked: unchecked,
    })
}

/// Процес не може лишатись у теці, яку видаляємо: переходимо в головний checkout.
fn move_out_of(path: &str, to: &str) -> bool {
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    if cwd.is_empty() || !inside_path(&cwd, path) {
        return false;
    }
    let _ = std::env::set_current_dir(to);
    true
}

fn count_entries(dir: &Path) -> usize {
    let mut n = 0;
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            n += 1;
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                n += count_entries(&e.path());
            }
        }
    }
    n
}

/// `git worktree remove` (без --force). Повертає true, якщо процес стояв усередині.
fn remove_worktree(ctx: &Ctx, wt: &Wt, out: Say) -> R<bool> {
    let path = wt.path.as_str();
    let journals: Vec<String> = JOURNAL_DIRS
        .iter()
        .filter_map(|d| {
            let p = format!("{}\\{}", path.trim_end_matches('\\'), sdd::bs(d));
            Path::new(&p)
                .exists()
                .then(|| format!("{d}/ ({} записів)", count_entries(Path::new(&p))))
        })
        .collect();
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let inside = move_out_of(path, &ctx.main_root);
    let mut stuck = false;
    if let Err(e) = pg_get(&["worktree", "remove", path], &ctx.main_root) {
        // Тека зайнята процесом: git міг уже зняти реєстрацію, але не теку.
        let _ = pg(&["worktree", "prune"], &ctx.main_root);
        let still = worktrees(&ctx.main_root)?
            .iter()
            .any(|w| same(&w.path, path));
        if still {
            if inside {
                let _ = std::env::set_current_dir(&cwd);
            }
            return Err(e);
        }
        stuck = Path::new(path).exists();
    }
    if stuck {
        out(&format!("реєстрацію worktree {path} прибрано"));
        out(&format!(
            "теку {path} тримає процес — прибери після його завершення"
        ));
        return Ok(inside);
    }
    out(&if journals.is_empty() {
        "у worktree немає журналу".to_string()
    } else {
        format!("видалено журнал {}", journals.join(", "))
    });
    out(&format!("видалено worktree {path}"));
    Ok(inside)
}

/// Локальна гілка злитого PR більше не потрібна: видаляємо лише коли її верхівка — у origin/<base> або це
/// голова злитого PR.
fn remove_merged_branch(ctx: &Ctx, branch: &str, known_head: Option<&str>, out: Say) -> R<()> {
    let root = ctx.main_root.as_str();
    if protected(ctx, &[])?.iter().any(|b| b == branch) {
        out(&format!(
            "гілку {branch} лишено: захищена (main, base чи ціль origin/HEAD)"
        ));
        return Ok(());
    }
    let tip = pg(
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
        root,
    );
    if !tip.ok {
        out(&format!("гілка {branch}: локальної немає"));
        return Ok(());
    }
    if let Some(h) = worktrees(root)?
        .into_iter()
        .find(|w| w.branch.as_deref() == Some(branch))
    {
        out(&if same(&h.path, root) {
            format!(
                "гілку {branch} лишено: на ній головний checkout {root}; після git switch {}: git -C {root} branch -d {branch}",
                ctx.base
            )
        } else {
            format!("гілку {branch} лишено: її тримає worktree {}", h.path)
        });
        return Ok(());
    }
    let base_ref = format!("origin/{}", ctx.base);
    let _ = pg(&["fetch", "-q", "origin"], root);
    let mut reason: Option<String> = None;
    if pg(&["merge-base", "--is-ancestor", &tip.out, &base_ref], root).ok {
        reason = Some(format!("вміщена в {base_ref}"));
    } else if let Some(k) = known_head {
        if k == tip.out {
            reason = Some("її PR злито на цій верхівці".to_string());
        }
    } else {
        let prs = match gh::run_json(
            &[
                "pr",
                "list",
                "--head",
                branch,
                "--state",
                "merged",
                "--json",
                "number,headRefOid",
            ],
            Path::new(root),
        ) {
            Ok(v) => v,
            Err(gh::GhError::Unavailable(m)) => {
                out(&format!(
                    "гілку {branch} лишено: {}, тож стан її PR невідомий (її немає в {base_ref}); видали після злиття: git branch -D {branch}",
                    gh_why(true, &m)
                ));
                return Ok(());
            }
            Err(gh::GhError::Failed(m)) => {
                out(&format!(
                    "гілку {branch} лишено: {}, тож стан її PR невідомий (її немає в {base_ref}); видали після злиття: git branch -D {branch}",
                    gh_why(false, &m)
                ));
                return Ok(());
            }
            Err(gh::GhError::BadJson(m)) => return Err(refusal(m)),
        };
        if let Some(m) = prs
            .iter()
            .find(|p| p.get("headRefOid").and_then(Value::as_str) == Some(tip.out.as_str()))
        {
            reason = Some(format!(
                "PR #{} злито на цій верхівці",
                m.get("number").map(profile::ps_string).unwrap_or_default()
            ));
        }
    }
    let Some(reason) = reason else {
        out(&format!(
            "гілку {branch} лишено: на верхівці {} не злита",
            short7(&tip.out)
        ));
        return Ok(());
    };
    pg_get(&["branch", "-D", branch], root)?;
    out(&format!("видалено локальну гілку {branch} ({reason})"));
    Ok(())
}

/// Гілка задачі за іменем теки `<N>-<slug>` (так її називає `start`): `issue-<N>-<slug>`.
fn orphan_branch(dir_name: &str) -> Option<String> {
    let (n, slug) = dir_name.split_once('-')?;
    if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) || slug.is_empty() {
        return None;
    }
    Some(format!("issue-{dir_name}"))
}

/// Гілку можна вважати злитою (або неіснуючою): локальна — предок origin/<base>; без локальної — віддаленої
/// немає чи вона предок.
fn branch_gone_or_merged(ctx: &Ctx, branch: &str) -> bool {
    let root = ctx.main_root.as_str();
    let base_ref = format!("origin/{}", ctx.base);
    let merged = |r: &str| pg(&["merge-base", "--is-ancestor", r, &base_ref], root).ok;
    let exists = |r: &str| pg(&["rev-parse", "--verify", "--quiet", r], root).ok;
    let local = format!("refs/heads/{branch}");
    if exists(&local) {
        return merged(&local);
    }
    let remote = format!("refs/remotes/origin/{branch}");
    !exists(&remote) || merged(&remote)
}

/// git з вмістом stdin (пакетні `check-ignore --stdin`, `hash-object --stdin-paths`).
fn pg_in(args: &[&str], cwd: &str, input: &[u8]) -> Option<Vec<u8>> {
    let o = git::run(Path::new(cwd), args, Some(input), true).ok()?;
    (o.code == 0).then_some(o.stdout)
}

fn files_under(dir: &Path, base: &Path, out: &mut Vec<String>, odd: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let rel = p
            .strip_prefix(base)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        match e.file_type() {
            Ok(t) if t.is_dir() => files_under(&p, base, out, odd),
            Ok(t) if t.is_file() && !rel.contains('\n') => out.push(rel),
            _ => odd.push(rel),
        }
    }
}

/// blob-и дерева `<rev>`: шлях -> oid (порожньо, коли рева немає).
fn tree_blobs(root: &str, rev: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    if let Some(out) = pg_in(&["ls-tree", "-r", "-z", rev], root, b"") {
        for rec in String::from_utf8_lossy(&out).split('\0') {
            if let Some((meta, path)) = rec.split_once('\t')
                && let Some(oid) = meta.split(' ').nth(2)
            {
                m.insert(path.to_string(), oid.to_string());
            }
        }
    }
    m
}

/// Файли теки-сироти, які не збережені: не ігноровані `.gitignore` головного дерева і не збігаються побайтно
/// з blob того самого шляху в origin/<base> чи в верхівці гілки.
fn unsaved_files(ctx: &Ctx, dir: &str, branch: &str) -> Vec<String> {
    let root = ctx.main_root.as_str();
    let mut files = Vec::new();
    let mut unsaved = Vec::new();
    files_under(Path::new(dir), Path::new(dir), &mut files, &mut unsaved);
    files.sort();
    let mut input = Vec::new();
    for f in &files {
        input.extend_from_slice(f.as_bytes());
        input.push(0);
    }
    let ignored: HashSet<String> = match pg_in(
        &["check-ignore", "--stdin", "-z", "--no-index"],
        root,
        &input,
    ) {
        Some(o) => String::from_utf8_lossy(&o)
            .split('\0')
            .map(str::to_string)
            .collect(),
        // 1 — нічого не ігнорується (pg_in бачить його як невдачу); інше — теж «не збережено».
        None => HashSet::new(),
    };
    let rest: Vec<&String> = files.iter().filter(|f| !ignored.contains(*f)).collect();
    if !rest.is_empty() {
        let mut refs = vec![tree_blobs(root, &format!("origin/{}", ctx.base))];
        for r in [
            format!("refs/heads/{branch}"),
            format!("refs/remotes/origin/{branch}"),
        ] {
            if pg(&["rev-parse", "--verify", "--quiet", &r], root).ok {
                refs.push(tree_blobs(root, &r));
                break;
            }
        }
        let mut paths = String::new();
        for f in &rest {
            paths.push_str(&format!("{}/{f}\n", dir.replace('\\', "/")));
        }
        let hashes = pg_in(
            &["hash-object", "--no-filters", "--stdin-paths"],
            root,
            paths.as_bytes(),
        )
        .map(|o| {
            String::from_utf8_lossy(&o)
                .lines()
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
        for (i, f) in rest.iter().enumerate() {
            let h = hashes.get(i);
            let saved = h.is_some_and(|h| refs.iter().any(|m| m.get(*f) == Some(h)));
            if !saved {
                unsaved.push((*f).clone());
            }
        }
    }
    unsaved
}

/// `cleanup` без шляху: теки в `<worktrees.root>`, яких git не знає і де немає `.git` (залишок після збою
/// видалення worktree). Видаляє лише ті, чия гілка злита чи відсутня.
fn cleanup_orphans(ctx: &Ctx) -> R<i32> {
    let root = ctx.main_root.as_str();
    let owned = sdd::full_path(&ctx.wt_root, root);
    let _ = pg(&["worktree", "prune"], root);
    let registered = worktrees(root)?;
    let mut names: Vec<String> = fs::read_dir(&owned)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    let candidates: Vec<(String, String)> = names
        .into_iter()
        .filter(|n| n != SCRATCH_DIR)
        .map(|n| {
            let d = format!("{}\\{n}", owned.trim_end_matches('\\'));
            (n, d)
        })
        .filter(|(_, d)| {
            !registered.iter().any(|w| same(&w.path, d)) && !Path::new(d).join(".git").exists()
        })
        .collect();
    if !candidates.is_empty() && !pg(&["fetch", "-q", "origin"], root).ok {
        return Err(not_checked(
            "cleanup: fetch не вдався — теки-сироти не чіпаю",
        ));
    }
    let mut stuck = false;
    let mut found = 0;
    for (name, dir) in candidates {
        found += 1;
        let Some(branch) = orphan_branch(&name) else {
            say(&format!(
                "cleanup: тека-сирота {dir} — гілка невідома, лишаю"
            ));
            continue;
        };
        if !branch_gone_or_merged(ctx, &branch) {
            say(&format!(
                "cleanup: тека-сирота {dir} — гілка {branch} не злита, лишаю"
            ));
            continue;
        }
        let unsaved = unsaved_files(ctx, &dir, &branch);
        if !unsaved.is_empty() {
            let head: Vec<&str> = unsaved.iter().take(3).map(String::as_str).collect();
            say(&format!(
                "cleanup: тека-сирота {dir} має незбережені файли ({}), лишаю: {}",
                unsaved.len(),
                head.join(", ")
            ));
            continue;
        }
        path_safety::assert_safe_work_path(
            Path::new(&dir),
            Path::new(&owned),
            Path::new(root),
            Some(Path::new(&owned)),
            "тека-сирота worktree",
        )
        .map_err(refusal)?;
        move_out_of(&dir, root);
        match path_safety::remove_directory(Path::new(&dir)) {
            Ok(()) if !Path::new(&dir).exists() => {
                say(&format!("cleanup: видалено теку-сироту {dir}"));
            }
            _ => {
                stuck = true;
                say(&format!("cleanup: теку {dir} тримає процес"));
            }
        }
    }
    if found == 0 {
        say("cleanup: тек-сиріт немає");
    }
    say_next(&if stuck {
        "pr-gate cleanup — повтори, коли процес завершиться".to_string()
    } else {
        "none".to_string()
    });
    Ok(0)
}

fn cleanup(ctx: &Ctx, path: Option<&str>, cwd: &str) -> R<i32> {
    let Some(path) = path.filter(|s| !s.is_empty()) else {
        return cleanup_orphans(ctx);
    };
    let full = sdd::full_path(path, cwd);
    let root = ctx.main_root.as_str();
    if same(&full, root) {
        return Err(usage_err(format!(
            "{full}: головний checkout не видаляється ніколи"
        )));
    }
    let wts = worktrees(root)?;
    let Some(wt) = wts.into_iter().find(|w| same(&w.path, &full)) else {
        return Err(usage_err(format!(
            "{full}: це не worktree цього репозиторію"
        )));
    };
    let inside = remove_worktree(ctx, &wt, &mut |l| say(l))?;
    let mut lines: Vec<String> = Vec::new();
    if let Some(b) = &wt.branch {
        remove_merged_branch(ctx, b, None, &mut |l| {
            lines.push(l.to_string());
            say(l);
        })?;
    }
    let kept = lines
        .iter()
        .find(|l| l.contains("лишено") && l.contains("git branch -D"));
    let next = match kept {
        Some(k) => format!(
            "{} після злиття його PR",
            &k[k.find("git branch -D").unwrap_or(0)..]
        ),
        None => "none".to_string(),
    };
    say_next(&format!(
        "{next}{}",
        if inside {
            format!("; cd {root} (цього worktree вже немає)")
        } else {
            String::new()
        }
    ));
    Ok(0)
}

// ---------------------------------------------------------------------------------------------
// scratch

struct Place {
    dir: String,
    in_repo: bool,
}

fn scratch_place(ctx: &Ctx) -> Place {
    let dir = sdd::full_path(&format!("{}/{SCRATCH_DIR}", ctx.wt_root), &ctx.main_root);
    let rel = format!("{}/{SCRATCH_DIR}/{SCRATCH_PREFIX}x", ctx.wt_root);
    Place {
        in_repo: is_ignored(&ctx.main_root, &rel),
        dir,
    }
}

fn random_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let mut x = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
        ^ (u64::from(std::process::id()) << 32)
        ^ 0x9E37_79B9_7F4A_7C15;
    let chars = b"abcdefghijklmnopqrstuvwxyz0123456789";
    (0..6)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            chars[(x % 36) as usize] as char
        })
        .collect()
}

fn scratch_add(ctx: &Ctx, r: &str) -> R<i32> {
    let sha = pg(
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{r}^{{commit}}"),
        ],
        &ctx.root,
    );
    if !sha.ok {
        return Err(usage_err(format!("scratch add: невідомий ref {r}")));
    }
    let place = scratch_place(ctx);
    // Дерево — лише в git-ignored <worktrees.root>/.scratch: інакше scratch rm не мав би надійної ознаки.
    if !place.in_repo {
        return Err(refusal(format!(
            "scratch add: {}/{SCRATCH_DIR} не git-ignored у {}; додай рядок \"{}/\" у .gitignore, потім повтори",
            ctx.wt_root, ctx.main_root, ctx.wt_root
        )));
    }
    let id = random_id();
    let path = format!("{}\\{SCRATCH_PREFIX}{id}", place.dir);
    fs::create_dir_all(&path).map_err(|e| refusal(format!("не створено {path}: {e}")))?;
    let added = pg(
        &["worktree", "add", "-q", "--detach", &path, &sha.out],
        &ctx.root,
    );
    if !added.ok {
        // Прибирання — найкраще можливе; провал не важливіший за причину, яку повідомляємо далі.
        let owned = sdd::full_path(&ctx.wt_root, &ctx.main_root);
        if path_safety::assert_safe_work_path(
            Path::new(&path),
            Path::new(&place.dir),
            Path::new(&ctx.main_root),
            Some(Path::new(&owned)),
            "тека scratch-дерева",
        )
        .is_ok()
        {
            let _ = path_safety::remove_directory(Path::new(&path));
        }
        return Err(refusal(format!(
            "scratch add: git worktree add не вдався: {}; на спільне дерево не відкочуємось",
            added.err
        )));
    }
    let copied = copied_line(&copy_worktree_include(
        &ctx.main_root,
        &path,
        &[ctx.wt_root.as_str()],
    ));
    // stdout — лише шлях, щоб `t=$(pr-gate scratch add …)` працював; підказка — в stderr.
    say(&path);
    eprint!(
        "scratch-дерево на {} (відокремлене)\n{}next: змінюй і ганяй там, потім pr-gate scratch rm {path}\n",
        short7(&sha.out),
        if copied.is_empty() {
            String::new()
        } else {
            format!("{copied}\n")
        }
    );
    Ok(0)
}

fn scratch_rm(ctx: &Ctx, path: Option<&str>, cwd: &str) -> R<i32> {
    let Some(path) = path.filter(|s| !s.is_empty()) else {
        return Err(usage_err(
            "scratch rm: назви шлях, який надрукував scratch add",
        ));
    };
    let expanded = if path == "~" || path.starts_with("~/") || path.starts_with("~\\") {
        let home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .unwrap_or_default();
        format!(
            "{}\\{}",
            home.trim_end_matches('\\'),
            path[1..].trim_start_matches(['/', '\\'])
        )
    } else {
        path.to_string()
    };
    let full = sdd::full_path(&expanded, cwd);
    let parent = sdd::parent(&full).to_string();
    let place = scratch_place(ctx);
    let in_repo = same(&parent, &place.dir) && sdd::leaf(&full).starts_with(SCRATCH_PREFIX);
    if !in_repo {
        return Err(usage_err(format!(
            "scratch rm: {full} зроблено не pr-gate scratch add (очікувалось {}\\{SCRATCH_PREFIX}*); worktree задачі прибирає pr-gate cleanup",
            place.dir
        )));
    }
    let wt = worktrees(&ctx.main_root)?
        .into_iter()
        .find(|w| same(&w.path, &full));
    if let Some(w) = &wt
        && let Some(b) = &w.branch
    {
        return Err(usage_err(format!(
            "scratch rm: {full} на гілці {b}, не відокремлене: відмова"
        )));
    }
    // Не видаляти крізь посилання і лише власне під <worktrees.root>/.scratch — до БУДЬ-ЯКОГО видалення.
    let owned = sdd::full_path(&ctx.wt_root, &ctx.main_root);
    path_safety::assert_safe_work_path(
        Path::new(&full),
        Path::new(&place.dir),
        Path::new(&ctx.main_root),
        Some(Path::new(&owned)),
        "тека scratch-дерева",
    )
    .map_err(refusal)?;
    move_out_of(&full, &ctx.main_root);
    if wt.is_some() {
        pg_get(&["worktree", "remove", "--force", &full], &ctx.main_root)?;
    }
    path_safety::remove_directory(Path::new(&full)).map_err(refusal)?;
    if wt.is_none() {
        let _ = pg(&["worktree", "prune"], &ctx.main_root);
    }
    say(&if wt.is_some() {
        format!("видалено scratch-дерево {full}")
    } else {
        format!("{full}: це вже не worktree; теку видалено")
    });
    say_next("none");
    Ok(0)
}

// ---------------------------------------------------------------------------------------------
// bin/kit.exe: оновлення головного checkout без застрягання (#236)

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v[7] = v[6];
            v[6] = v[5];
            v[5] = v[4];
            v[4] = v[3].wrapping_add(t1);
            v[3] = v[2];
            v[2] = v[1];
            v[1] = v[0];
            v[0] = t1.wrapping_add(t2);
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

enum Ff {
    /// Не вийшло, але нічого не зламано: рядок для людини.
    Skip(String),
    /// Зупинка: стан дерева не довірений.
    Stop(String),
}

/// Відсуває `bin/kit.exe` убік (працюючий exe Windows дозволяє перейменувати); повертає нове ім'я.
fn move_kit_exe_aside(exe: &str) -> Result<String, String> {
    let dir = sdd::parent(exe).to_string();
    let mut last = String::new();
    for suffix in ["", "1", "2", "3", "4", "5", "6", "7", "8", "9"] {
        let old = format!("{dir}\\kit.old{suffix}");
        if Path::new(&old).exists() && fs::remove_file(&old).is_err() {
            continue;
        }
        match fs::rename(exe, &old) {
            Ok(()) => return Ok(old),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

fn blob_of(root: &str, base_ref: &str) -> Result<Vec<u8>, String> {
    let spec = format!("{base_ref}:{KIT_EXE}");
    let o = git::run(Path::new(root), &["show", &spec], None, true).map_err(|e| e.to_string())?;
    if o.code != 0 {
        return Err(format!(
            "git show {spec}: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(o.stdout)
}

fn verify_kit_exe(root: &str, base_ref: &str, exe: &str) -> Result<(), String> {
    let want = sha256_hex(&blob_of(root, base_ref)?);
    let got = fs::read(exe)
        .map(|b| sha256_hex(&b))
        .map_err(|e| format!("{exe}: {e}"))?;
    if want != got {
        return Err(format!(
            "sha256 {KIT_EXE} ({got}) не збігається з {base_ref} ({want})"
        ));
    }
    Ok(())
}

/// fast-forward головного checkout до origin/<base>. Коли PR змінює bin/kit.exe — старий файл відсувається
/// вбік до злиття; якщо git усе ж не записав, а розходиться лише цей файл — рецепт з #236.
fn ff_main(ctx: &Ctx, base_ref: &str) -> Result<Option<String>, Ff> {
    let root = ctx.main_root.as_str();
    let exe = format!("{}\\bin\\kit.exe", root.trim_end_matches('\\'));
    let touches = pg(&["diff", "--name-only", "HEAD", base_ref], root)
        .out
        .lines()
        .any(|l| l.trim() == KIT_EXE);
    let mut aside: Option<String> = None;
    let mut note: Option<String> = None;
    if touches && Path::new(&exe).exists() {
        match move_kit_exe_aside(&exe) {
            Ok(old) => aside = Some(old),
            Err(e) => note = Some(format!("{KIT_EXE} не відсунуто ({e})")),
        }
    }
    let r = pg(&["merge", "-q", "--ff-only", base_ref], root);
    let restore = |aside: &Option<String>| {
        if let Some(old) = aside
            && !Path::new(&exe).exists()
        {
            let _ = fs::rename(old, &exe);
        }
    };
    if r.ok {
        if touches && let Err(e) = verify_kit_exe(root, base_ref, &exe) {
            return Err(Ff::Stop(e));
        }
        return Ok(aside.map(|old| {
            format!(
                "{KIT_EXE}: старий відсунуто в {}, sha256 збігається з {base_ref}",
                sdd::leaf(&old)
            )
        }));
    }
    if aside.is_none() {
        return Err(Ff::Skip(match note {
            Some(n) => format!("{} ({n})", r.err),
            None => r.err,
        }));
    }
    // Merge не записав: рецепт — лише коли розходиться тільки bin/kit.exe.
    let names = non_empty_lines(&pg(&["diff", "--name-only", base_ref], root).out);
    // reset --soft знімає локальні коміти, яких немає в base_ref: без них — лише коли HEAD уже предок base_ref.
    let ancestor = pg(&["merge-base", "--is-ancestor", "HEAD", base_ref], root).ok;
    if names.len() == 1 && names[0] == KIT_EXE && ancestor {
        let recipe = (|| -> Result<(), String> {
            pg_get(&["reset", "--soft", base_ref], root).map_err(|f| f.message)?;
            pg_get(&["reset", "-q"], root).map_err(|f| f.message)?;
            fs::write(&exe, blob_of(root, base_ref)?).map_err(|e| format!("{exe}: {e}"))?;
            verify_kit_exe(root, base_ref, &exe)
        })();
        return match recipe {
            Ok(()) => Ok(Some(format!(
                "{KIT_EXE}: git не записав файл ({}); виконано рецепт відновлення, sha256 збігається з {base_ref}",
                r.err
            ))),
            Err(e) => Err(Ff::Stop(format!("рецепт відновлення {KIT_EXE}: {e}"))),
        };
    }
    restore(&aside);
    Err(Ff::Stop(format!(
        "git merge --ff-only не вдався ({}), а розходиться не лише {KIT_EXE}: {}",
        r.err,
        names.join(", ")
    )))
}

// ---------------------------------------------------------------------------------------------
// land

const STEPS: [&str; 7] = [
    "ready",
    "merge",
    "update",
    "after-merge",
    "cleanup",
    "branch",
    "prune",
];

struct Land<'a> {
    ctx: &'a Ctx,
    step: &'static str,
    done: Vec<String>,
    left: Vec<String>,
    rerun: String,
}

impl Land<'_> {
    fn step_say(&self, line: &str) {
        say(&format!("{}: {line}", self.step));
    }

    fn stop(&self, why: &str, next: &str, code: i32) -> Fail {
        self.step_say(&format!("ЗБІЙ {why}"));
        let idx = STEPS.iter().position(|s| *s == self.step).unwrap_or(0);
        say(&format!(
            "зроблено: {}; не зроблено: {}",
            if self.done.is_empty() {
                "нічого".to_string()
            } else {
                self.done.join(", ")
            },
            STEPS[idx..].join(", ")
        ));
        say_next(next);
        Fail {
            code,
            message: format!("land: крок {}: {why}", self.step),
            stopped: true,
        }
    }

    /// Чекає зелених перевірок голови PR (за `pr.ci.required`). Повертає свіжий PR і ознаку, що стан
    /// `none` пропущено через `-AllowNoCi`. fail — код 1 з іменами; pending до стелі — код 3; none — код 3
    /// після короткого чекання (CI міг ще не стартувати), якщо немає `-AllowNoCi`.
    fn wait_ci(&mut self, pr: &str, fields: &[&str], first: Pr) -> R<(Pr, bool)> {
        let ctx = self.ctx;
        let n = first.number();
        self.step = "merge";
        let ceiling = ctx.ci_timeout;
        let none_grace = ceiling.min(CI_NONE_GRACE);
        let began = Instant::now();
        let mut p = first;
        loop {
            let (st, failed, total) = ci_state(p.v.get("statusCheckRollup"));
            let waited = began.elapsed().as_secs_f64();
            match st {
                Ci::Pass => {
                    self.step_say(&format!("CI pass ({total})"));
                    return Ok((p, false));
                }
                Ci::Fail => {
                    let why = format!("CI red: {}", failed.join(", "));
                    let next = format!("gh pr checks {n}, виправ, потім {}", self.rerun);
                    return Err(self.stop(&why, &next, 1));
                }
                Ci::None if waited >= none_grace => {
                    if ctx.allow_no_ci {
                        return Ok((p, true));
                    }
                    let why = format!(
                        "перевірок CI немає після {none_grace} с (workflow не стартував чи фільтр paths у workflow)"
                    );
                    let next = format!("{} -AllowNoCi", self.rerun);
                    return Err(self.stop(&why, &next, 3));
                }
                Ci::Pending if waited >= ceiling => {
                    let why = format!("CI не завершено після {ceiling} с");
                    let next = self.rerun.clone();
                    return Err(self.stop(&why, &next, 3));
                }
                _ => {}
            }
            let limit = if st == Ci::None { none_grace } else { ceiling };
            let left = Duration::from_secs_f64((limit - waited).max(0.0));
            // Період опитування — шоста частина стелі в межах 1..15 с: коротка стеля не чекає зайвого.
            let poll = Duration::from_secs_f64((ceiling / 6.0).clamp(1.0, CI_POLL_MAX));
            std::thread::sleep(left.min(poll));
            p = get_pr(ctx, Some(pr), fields)?;
        }
    }

    fn body(&mut self, pr: &str, method: &str, timeout: f64) -> R<i32> {
        let ctx = self.ctx;
        let root = ctx.main_root.as_str();
        let base = ctx.base.as_str();
        let shared = ctx.mode.as_deref() == Some("shared");
        let mut fields: Vec<&str> = MERGE_FIELDS.to_vec();
        fields.push("mergeCommit");
        if ctx.ci_required {
            fields.push("statusCheckRollup");
        }
        let mut p = get_pr(ctx, Some(pr), &fields)?;
        // Межі злиття (форк, storage/*) — до будь-якої дії над PR, зокрема до позначки ready.
        if p.s("state") == "OPEN"
            && (p.cross()
                || p.s("baseRefName").starts_with("storage/")
                || p.s("headRefName").starts_with("storage/"))
        {
            let why = if p.cross() {
                "PR з форка: pr-gate такі не зливає; злий сам після рев'ю: gh pr merge".to_string()
            } else {
                format!(
                    "base {}, head {}: дзеркало сховища storage/* дописує лише kit sync",
                    p.s("baseRefName"),
                    p.s("headRefName")
                )
            };
            return Err(refusal(format!("НЕ ЗЛИТО #{}: {why}", p.number())));
        }

        // 1. Draft: land робить його ready і мерджить.
        if p.s("state") == "OPEN" && p.b("isDraft") {
            self.step = "ready";
            gh_run(ctx, &["pr", "ready", &p.number()])?;
            self.step_say("позначено готовим до рев'ю");
            self.done.push("ready".into());
        }

        // 2. Злиття: UNKNOWN — GitHub ще рахує, чекаємо; конфлікт — одразу стоп.
        self.step = "merge";
        if p.s("state") == "MERGED" {
            self.step_say(&format!(
                "уже злито як {}",
                p.merge_oid()
                    .map_or_else(|| "?".to_string(), |o| short7(&o))
            ));
            // Збій міг статися між злиттям і видаленням гілки на origin.
            if !p.cross() {
                let mut lines: Vec<String> = Vec::new();
                let prot = protected(ctx, &[&p.s("baseRefName")])?;
                let removed = remove_remote_branch(
                    ctx,
                    &p.s("headRefName"),
                    &p.s("headRefOid"),
                    &prot,
                    &mut |l| lines.push(l.to_string()),
                )?;
                if removed {
                    lines.push(format!("видалено віддалену гілку {}", p.s("headRefName")));
                }
                for l in lines {
                    self.step_say(&l);
                }
            }
        } else if p.s("state") != "OPEN" {
            return Err(self.stop(
                &format!("PR #{} має стан {}", p.number(), p.s("state")),
                &format!("gh pr view {}", p.number()),
                1,
            ));
        } else {
            let until = Instant::now() + Duration::from_secs_f64(timeout);
            p = get_pr(ctx, Some(pr), &fields)?;
            while p.s("mergeable") == "UNKNOWN" && !p.conflict && Instant::now() < until {
                let left = until.saturating_duration_since(Instant::now());
                std::thread::sleep(left.min(Duration::from_millis(5000)));
                p = get_pr(ctx, Some(pr), &fields)?;
            }
            if p.conflict {
                let next =
                    conflict_next(ctx, &p.s("headRefName"), &p.s("baseRefName"), &self.rerun)?;
                return Err(self.stop(
                    &format!("PR #{} у конфлікті з {}", p.number(), p.s("baseRefName")),
                    &next,
                    1,
                ));
            }
            if p.s("mergeable") == "UNKNOWN" {
                return Err(self.stop(
                    &format!("GitHub досі рахує mergeable після {timeout} с"),
                    &self.rerun.clone(),
                    3,
                ));
            }
            // CI (#316): лише за pr.ci.required. Стан і голова — з однієї відповіді gh.
            let mut no_ci_waived = false;
            if ctx.ci_required {
                let (np, waived) = self.wait_ci(pr, &fields, p)?;
                p = np;
                no_ci_waived = waived;
            }
            let mut lines: Vec<String> = Vec::new();
            if let Err(e) = merge_checked(ctx, &p, method, &mut |l| lines.push(l.to_string())) {
                let why = format!(
                    "{}{}",
                    first_line(&e.message),
                    if lines.is_empty() {
                        String::new()
                    } else {
                        format!("; {}", lines.join("; "))
                    }
                );
                let next = if e.code == 3 {
                    self.rerun.clone()
                } else {
                    format!("gh pr view {}, виправ, потім {}", p.number(), self.rerun)
                };
                return Err(self.stop(&why, &next, e.code));
            }
            self.step_say(&lines.join("; "));
            if no_ci_waived {
                self.step_say("CI none — злито з -AllowNoCi");
            }
        }
        self.done.push("merge".into());

        // 3. Головний checkout: fetch + ff-only, лише чистий і на base. У shared HEAD не зсуваємо.
        self.step = "update";
        let ff = format!("git -C {root} merge --ff-only origin/{base}");
        pg_get(&["fetch", "-q", "origin"], root)?;
        if shared {
            self.step_say(&format!(
                "пропущено: workspace.mode = shared, головне дерево {root} спільне, HEAD не зсуваємо"
            ));
            // Гілка PR у самому головному дереві (shared): людині — повернутись на base і прибрати гілку.
            let cur = pg_get(&["branch", "--show-current"], root)?;
            if cur == p.s("headRefName") {
                self.left.push(format!(
                    "git -C {root} switch {base} && {ff} && git -C {root} branch -d {}",
                    p.s("headRefName")
                ));
            } else {
                self.left.push(ff.clone());
            }
        } else {
            let mut cur = pg_get(&["branch", "--show-current"], root)?;
            let dirty = pg_get(&["status", "--porcelain", "--untracked-files=no"], root)?;
            // Гілка PR могла лишитись у головному checkout (поза pr-gate start); після злиття — назад на base.
            if cur == p.s("headRefName") && dirty.is_empty() {
                pg_get(&["switch", "-q", base], root)?;
                self.step_say(&format!("головний checkout перемкнено з {cur} на {base}"));
                cur = base.to_string();
            }
            if cur != base {
                self.step_say(&format!(
                    "пропущено: головний checkout {root} на {}, не на {base}",
                    if cur.is_empty() {
                        "відокремленому HEAD"
                    } else {
                        &cur
                    }
                ));
                self.left
                    .push(format!("git -C {root} switch {base} && {ff}"));
            } else if !dirty.is_empty() {
                self.step_say(&format!(
                    "пропущено: у головному checkout {root} є незакомічені зміни"
                ));
                self.left
                    .push(format!("закоміть або прибери їх, потім {ff}"));
            } else if pg(
                &[
                    "merge-base",
                    "--is-ancestor",
                    &format!("origin/{base}"),
                    "HEAD",
                ],
                root,
            )
            .ok
            {
                self.step_say(&format!(
                    "головний checkout уже на origin/{base} ({})",
                    pg_get(&["rev-parse", "--short", "HEAD"], root)?
                ));
                self.done.push("update".into());
            } else {
                match ff_main(ctx, &format!("origin/{base}")) {
                    Ok(note) => {
                        self.step_say(&format!(
                            "головний checkout переведено на origin/{base} ({})",
                            pg_get(&["rev-parse", "--short", "HEAD"], root)?
                        ));
                        if let Some(n) = note {
                            self.step_say(&n);
                        }
                        self.done.push("update".into());
                    }
                    Err(Ff::Skip(err)) => {
                        self.step_say(&format!("пропущено: {err}"));
                        self.left.push(format!("{ff} ({err})"));
                    }
                    Err(Ff::Stop(why)) => {
                        return Err(self.stop(&why, &format!("git -C {root} status"), 1));
                    }
                }
            }
        }

        // 4. after-merge: виконується раз; позначка — у головному checkout.
        self.step = "after-merge";
        let out_dir = ctx
            .out_dir
            .clone()
            .unwrap_or_else(|| format!("{root}\\.agents\\out"));
        let mark = format!("{out_dir}\\pr-gate\\land-{}.json", p.number());
        let marked = fs::read_to_string(&mark)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok())
            .and_then(|v| {
                v.get("afterMerge")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .is_some_and(|s| s.eq_ignore_ascii_case("ok"));
        if marked {
            self.step_say("виконано раніше");
        } else {
            let full = get_pr(
                ctx,
                Some(&p.number()),
                &["number", "state", "baseRefName", "headRefName", "files"],
            )?;
            let mut lines: Vec<String> = Vec::new();
            let code = after_merge_report(ctx, &full, &mut |l| lines.push(l.to_string()))?;
            if code != 0 {
                say(&lines
                    .iter()
                    .map(|l| format!("  {l}"))
                    .collect::<Vec<_>>()
                    .join("\n"));
                return Err(self.stop(
                    "команда pr.afterMerge впала (вище)",
                    &format!("виправ її, потім {}", self.rerun),
                    1,
                ));
            }
            // Підсумок — рядком кроку; поради сусідам і команди профілю — під ним.
            let summary = lines
                .iter()
                .find(|l| l.contains("мають злити") || l.contains("не торкається"))
                .cloned()
                .unwrap_or_default();
            self.step_say(&summary);
            for l in &lines {
                if *l != summary {
                    say(&format!("  {l}"));
                }
            }
            let _ = fs::create_dir_all(sdd::parent(&mark));
            fs::write(&mark, "{\"afterMerge\":\"ok\"}")
                .map_err(|e| refusal(format!("не записано {mark}: {e}")))?;
        }
        self.done.push("after-merge".into());

        // 5. Worktree гілки PR: видалення разом із журналом.
        self.step = "cleanup";
        let mut cd_hint: Option<String> = None;
        let head = p.s("headRefName");
        let wt = worktrees(root)?
            .into_iter()
            .find(|w| w.branch.as_deref() == Some(head.as_str()) && !same(&w.path, root));
        match wt {
            None => self.step_say(&format!("worktree гілки {head} немає")),
            Some(wt) => {
                let mut lines: Vec<String> = Vec::new();
                match remove_worktree(ctx, &wt, &mut |l| lines.push(l.to_string())) {
                    Ok(inside) => {
                        self.step_say(&lines.join("; "));
                        if inside {
                            cd_hint = Some(format!("cd {root}"));
                        }
                    }
                    Err(e) if e.stopped => return Err(e),
                    Err(e) => {
                        return Err(self.stop(
                            &format!("{}: {}", wt.path, first_line(&e.message)),
                            &format!(
                                "закоміть або прибери зміни в {} (git -C {} status), потім {}",
                                wt.path, wt.path, self.rerun
                            ),
                            1,
                        ));
                    }
                }
            }
        }
        self.done.push("cleanup".into());

        // 6. Локальна гілка.
        self.step = "branch";
        let mut lines: Vec<String> = Vec::new();
        remove_merged_branch(ctx, &head, Some(&p.s("headRefOid")), &mut |l| {
            lines.push(l.to_string())
        })?;
        self.step_say(&lines.join("; "));
        self.done.push("branch".into());

        // 7. Інші вже злиті локальні гілки.
        self.step = "prune";
        let mut lines: Vec<String> = Vec::new();
        let pr_res = prune(ctx, &mut |l| lines.push(l.to_string()))?;
        let deleted: Vec<String> = lines
            .iter()
            .filter(|l| l.starts_with("видалено local "))
            .filter_map(|l| l.split(' ').nth(2).map(str::to_string))
            .collect();
        self.step_say(&format!(
            "{}{}",
            if deleted.is_empty() {
                "видаляти нічого".to_string()
            } else {
                format!("видалено {}", deleted.join(", "))
            },
            if pr_res.not_checked > 0 {
                " (частину гілок не перевірено)"
            } else {
                ""
            }
        ));
        self.done.push("prune".into());

        if !self.left.is_empty() {
            say(&format!(
                "посаджено #{}; лишилось: {} крок(ів)",
                p.number(),
                self.left.len()
            ));
            say_next(&format!(
                "{}{}",
                self.left.join("; "),
                cd_hint.as_ref().map_or(String::new(), |c| format!("; {c}"))
            ));
            if shared {
                return Ok(0);
            }
            let mut e = refusal(format!(
                "land: PR #{} злито, але лишилось {} крок(ів) (вище)",
                p.number(),
                self.left.len()
            ));
            e.stopped = true;
            return Err(e);
        }
        say(&format!("посаджено #{}", p.number()));
        say_next(&match cd_hint {
            Some(c) => format!("{c} (цього worktree вже немає)"),
            None => "none".to_string(),
        });
        Ok(0)
    }
}

fn land(ctx: &Ctx, pr: &str, method: &str, timeout: f64) -> R<i32> {
    if pr.is_empty() {
        return Err(usage_err("land: назви номер PR"));
    }
    let mut st = Land {
        ctx,
        step: "merge",
        done: Vec::new(),
        left: Vec::new(),
        rerun: format!("pr-gate land {pr}"),
    };
    match st.body(pr, method, timeout) {
        Ok(c) => Ok(c),
        Err(f) if f.stopped => Err(f),
        // Звичайна відмова кроку (git, gh): той самий формат збою з точною наступною командою.
        Err(f) => {
            let rerun = st.rerun.clone();
            Err(st.stop(first_line(&f.message), &rerun, f.code))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// watch

const WATCH_FIELDS: &str = "number,state,isDraft,headRefName,headRefOid,mergeable";
/// Те саме плюс стан перевірок (`pr.ci.required`, #316): усе ще один `gh pr list` на прохід.
const WATCH_FIELDS_CI: &str =
    "number,state,isDraft,headRefName,headRefOid,mergeable,statusCheckRollup";

/// Число секунд параметра watch: `None` — не задано.
fn watch_secs(v: Option<&str>, name: &str, min: f64) -> R<Option<f64>> {
    let Some(v) = v else { return Ok(None) };
    v.trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= min && *n <= 86400.0)
        .map(Some)
        .ok_or_else(|| usage_err(format!("{name}: потрібне число секунд від {min} до 86400")))
}

/// Рядок PR потоку `watch`: стан, draft, голова, за `ci` — колонка CI (`pass|fail|pending|none`), конфлікт злиття.
fn watch_line(p: &Value, ci: bool) -> Option<(u64, String)> {
    let n = p.get("number")?.as_u64()?;
    let state = p
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    let draft = if p.get("isDraft").and_then(Value::as_bool) == Some(true) {
        "draft"
    } else {
        "ready"
    };
    let head = short7(p.get("headRefOid").and_then(Value::as_str).unwrap_or(""));
    let conflict = if p.get("mergeable").and_then(Value::as_str) == Some("CONFLICTING") {
        " conflict"
    } else {
        ""
    };
    let ci_col = if ci {
        format!(" {}", ci_state(p.get("statusCheckRollup")).0.word())
    } else {
        String::new()
    };
    Some((n, format!("#{n} {state} {draft} {head}{ci_col}{conflict}")))
}

/// Потік змін PR серії: перший прохід — open і підсумок, далі лише змінені рядки. Збій gh цикл не
/// обриває й не мовчить: рядок на нову причину, `gh ok` на відновлення.
fn watch(cwd: &Path, o: &Opts) -> R<i32> {
    let matches: Box<dyn Fn(&str) -> bool> = match (o.sessions.as_deref(), o.branch_re.as_deref()) {
        (Some(f), None) => {
            let set: HashSet<String> = session_board::session_branches(f)
                .map_err(|(c, m)| fail(c, format!("watch: -Sessions {f}: {m}")))?
                .into_iter()
                .collect();
            Box::new(move |b| set.contains(b))
        }
        (None, Some(re)) => {
            let r = Regex::new(re).map_err(|e| usage_err(format!("watch: -BranchRe: {e}")))?;
            Box::new(move |b| r.is_match(b))
        }
        _ => {
            return Err(usage_err(
                "watch: дай рівно один із -Sessions <файл> або -BranchRe <вираз>",
            ));
        }
    };
    // Профіль watch читає лише заради pr.ci.required; не прочитався (не git, зламаний шар) — ключ вимкнено.
    let ci = profile::Profile::load(cwd)
        .ok()
        .and_then(|p| value(&p, "pr.ci.required").and_then(Value::as_bool))
        .unwrap_or(false);
    let fields = if ci { WATCH_FIELDS_CI } else { WATCH_FIELDS };
    let interval = watch_secs(o.interval.as_deref(), "-Interval", 1.0)?.unwrap_or(60.0);
    let until = watch_secs(o.timeout.as_deref(), "-Timeout", 0.0)?
        .map(|t| Instant::now() + Duration::from_secs_f64(t));

    let mut seen: HashMap<u64, String> = HashMap::new();
    let mut failing: Option<String> = None;
    let mut baselined = false;
    loop {
        let args = [
            "pr", "list", "--state", "all", "--limit", "100", "--json", fields,
        ];
        match gh::run_json(&args, cwd) {
            Ok(prs) => {
                if failing.take().is_some() {
                    say("gh ok");
                }
                let mut mine: Vec<(&Value, u64, String)> = prs
                    .iter()
                    .filter(|p| matches(p.get("headRefName").and_then(Value::as_str).unwrap_or("")))
                    .filter_map(|p| watch_line(p, ci).map(|(n, l)| (p, n, l)))
                    .collect();
                mine.sort_by_key(|(_, n, _)| *n);
                let mut open = 0usize;
                for (p, n, line) in &mine {
                    let is_open = p.get("state").and_then(Value::as_str) == Some("OPEN");
                    if is_open {
                        open += 1;
                    }
                    // Базовий прохід мовчить про старі merged/closed: у Monitor кожен рядок — подія.
                    let quiet = !baselined && !is_open;
                    if seen.get(n) != Some(line) {
                        seen.insert(*n, line.clone());
                        if !quiet {
                            say(line);
                        }
                    }
                }
                if !baselined {
                    baselined = true;
                    say(&if mine.is_empty() {
                        "no matching PRs".to_string()
                    } else {
                        format!(
                            "watching {open} open PR(s), {} merged/closed not shown",
                            mine.len() - open
                        )
                    });
                }
            }
            Err(e) => {
                let why = match e {
                    gh::GhError::Unavailable(m)
                    | gh::GhError::Failed(m)
                    | gh::GhError::BadJson(m) => first_line(&m).to_string(),
                };
                if failing.as_deref() != Some(why.as_str()) {
                    say(&format!("gh failing: {why}"));
                }
                failing = Some(why);
            }
        }
        let mut wait = Duration::from_secs_f64(interval);
        if let Some(u) = until {
            let now = Instant::now();
            if now >= u {
                return Ok(0);
            }
            wait = wait.min(u - now);
        }
        std::thread::sleep(wait);
    }
}

// ---------------------------------------------------------------------------------------------
// вхід

fn seconds(value: &str) -> R<f64> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 86400.0)
        .ok_or_else(|| usage_err("-MergeableTimeout: потрібне число секунд (до 86400)"))
}

fn value<'a>(p: &'a profile::Profile, path: &str) -> Option<&'a Value> {
    p.value(path).filter(|v| !v.is_null())
}

/// `pr-gate <крок> …` у теці `cwd`. Друкує сам; повертає код виходу.
pub fn run(cwd: &Path, pos: &[String], o: &Opts) -> R<i32> {
    let step = pos.first().map(String::as_str);
    let arg = pos.get(1).map(String::as_str);
    let extra = pos.get(2).map(String::as_str);
    if step == Some("help") {
        if let Some(a) = arg
            && a != "profile"
        {
            return Err(usage_err("help: очікувалось нічого або \"profile\""));
        }
        say(if arg == Some("profile") {
            PROFILE_USAGE
        } else {
            DETAIL_USAGE
        });
        return Ok(0);
    }
    let Some(step) = step.filter(|s| {
        [
            "start", "open", "ready", "land", "cleanup", "scratch", "watch",
        ]
        .contains(s)
    }) else {
        return Err(usage_err(match pos.first() {
            Some(s) if !s.is_empty() => format!("невідома підкоманда \"{s}\""),
            _ => "потрібна підкоманда".to_string(),
        }));
    };
    // Лишні позиційні — помилка виклику, а не мовчки відкинуте.
    let max = if step == "start" || step == "scratch" {
        3
    } else {
        2
    };
    if pos.len() > max {
        return Err(usage_err(format!("зайвий аргумент \"{}\"", pos[max])));
    }
    if let Some(a) = arg
        && (step == "ready" || step == "land")
        && (a.is_empty() || !a.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(usage_err(format!("<pr> має бути числом, отримано \"{a}\"")));
    }
    if step == "open" && arg.is_some() {
        return Err(usage_err("open не приймає позиційних аргументів"));
    }
    if step == "scratch" && !matches!(arg, Some("add") | Some("rm")) {
        return Err(usage_err("scratch: очікувалось add або rm"));
    }
    if step == "land" && arg.is_none_or(str::is_empty) {
        return Err(usage_err("land: назви номер PR"));
    }
    if o.squash && o.merge {
        return Err(usage_err("використай -Squash або -Merge, не обидва"));
    }
    if step != "land" && (o.ci_timeout.is_some() || o.allow_no_ci) {
        return Err(usage_err("-CiTimeout і -AllowNoCi приймає лише land"));
    }
    let ci_override = o
        .ci_timeout
        .as_deref()
        .map(|v| ci_seconds(v, "-CiTimeout"))
        .transpose()?;
    if step == "watch" {
        if let Some(a) = arg {
            return Err(usage_err(format!(
                "watch не приймає позиційних аргументів, отримано \"{a}\""
            )));
        }
        return watch(cwd, o);
    }

    let prof = profile::Profile::load(cwd).map_err(|e| fail(e.code, e.message))?;
    let main_root = profile::main_root(cwd)
        .map_err(|e| fail(e.code, e.message))?
        .to_string_lossy()
        .to_string();
    let base = value(&prof, "pr.base").map_or_else(|| "main".to_string(), profile::ps_string);
    let wt_root_raw =
        value(&prof, "worktrees.root").map_or_else(|| ".worktrees".to_string(), profile::ps_string);
    let wt_root = resolve_inside_path(&wt_root_raw, "worktrees.root")?;
    // workspace.mode читають лише кроки, що від нього залежать; поля не вгадуємо (код 3 з назвою поля).
    let mode = if step == "start" || step == "land" {
        Some(assert_workspace_mode(value(&prof, "workspace.mode"))?)
    } else {
        None
    };
    let mut after_merge = Value::Array(Vec::new());
    // #316: pr.ci.* читають land і ready; ключа немає — вимкнено, поведінка без змін.
    let mut ci_required = false;
    let mut ci_timeout = CI_DEFAULT_TIMEOUT;
    if step == "land" || step == "ready" {
        ci_required = ci_required_of(value(&prof, "pr.ci.required"))?;
        if let Some(t) = value(&prof, "pr.ci.timeout") {
            ci_timeout = t
                .as_f64()
                .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 86400.0)
                .ok_or_else(|| {
                    not_checked("pr.ci.timeout має бути числом секунд від 0 до 86400".to_string())
                })?;
        }
    }
    if let Some(v) = ci_override {
        ci_timeout = v;
    }
    if step == "land" {
        let (entries, rf, ignored, ci_committed) =
            reviewed_after_merge(&main_root, value(&prof, "pr.afterMerge"))?;
        after_merge = entries;
        if ci_committed && !ci_required {
            say(&format!(
                "pr.ci.required береться з .agents/kit.profile.json на {rf}: true; значення з шарів профілю чи гілки задачі його не вимикає"
            ));
        }
        ci_required = ci_required || ci_committed;
        if ignored {
            say(&format!(
                "pr.afterMerge береться лише з .agents/kit.profile.json на {rf}; значення з локального чи машинного профілю або з гілки задачі ігнорується"
            ));
        }
    }
    let out_dir = if step == "land" {
        Some(
            profile::agents_out_dir(cwd, true)
                .map_err(|e| fail(e.code, e.message))?
                .to_string_lossy()
                .to_string(),
        )
    } else {
        None
    };
    let ctx = Ctx {
        root: prof.root.to_string_lossy().to_string(),
        main_root,
        base,
        wt_root,
        mode,
        after_merge,
        out_dir,
        ci_required,
        ci_timeout,
        allow_no_ci: o.allow_no_ci,
    };

    let mut method = String::new();
    if step == "land" {
        method = if o.squash {
            "squash".to_string()
        } else if o.merge {
            "merge".to_string()
        } else {
            value(&prof, "pr.mergeMethod").map_or_else(String::new, profile::ps_string)
        };
        if method != "squash" && method != "merge" {
            return Err(usage_err(format!(
                "pr.mergeMethod має бути \"squash\" або \"merge\", отримано \"{method}\""
            )));
        }
    }
    let cwd_s = cwd.to_string_lossy().to_string();
    match step {
        "start" => start(&ctx, arg.unwrap_or(""), extra, o.resume),
        "open" => {
            // gh працює в головному checkout, а відносний -BodyFile задано від теки виклику (worktree задачі).
            let mut o = o.clone();
            o.body_file = o
                .body_file
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|b| sdd::full_path(b, &cwd_s));
            open(&ctx, &o)
        }
        "ready" => ready(&ctx, arg),
        "land" => {
            let timeout = match o.mergeable_timeout.as_deref() {
                Some(v) => seconds(v)?,
                None => 120.0,
            };
            land(&ctx, arg.unwrap_or(""), &method, timeout)
        }
        "cleanup" => cleanup(&ctx, arg, &cwd_s),
        _ => {
            if arg == Some("add") {
                scratch_add(&ctx, extra.filter(|s| !s.is_empty()).unwrap_or("HEAD"))
            } else {
                scratch_rm(&ctx, extra, &cwd_s)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orphan_branch_follows_start_naming() {
        assert_eq!(orphan_branch("56-fix-x").as_deref(), Some("issue-56-fix-x"));
        assert_eq!(orphan_branch("notes"), None);
        assert_eq!(orphan_branch("x-1"), None);
        assert_eq!(orphan_branch("56-"), None);
        assert_eq!(orphan_branch("-a"), None);
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn slug_follows_the_original_rules() {
        assert_eq!(slug_of("Fix thing: details"), "fix-thing");
        assert_eq!(slug_of("Перенос команди"), "task");
        assert_eq!(slug_of("Café Déjà vu"), "cafe-deja-vu");
        assert_eq!(
            slug_of("aaaaaaaaaa bbbbbbbbbb cccccccccc dddddddddd"),
            "aaaaaaaaaa-bbbbbbbbbb"
        );
    }

    #[test]
    fn glob_regex_matches_double_star_and_question() {
        let re = |g: &str| Regex::new(&glob_regex(g)).unwrap();
        assert!(re("**").is_match("a/b/c.txt"));
        assert!(re("src/**/*.rs").is_match("src/a/b.rs"));
        assert!(re("src/**/*.rs").is_match("src/b.rs"));
        assert!(!re("*.rs").is_match("a/b.rs"));
        assert!(re("a?c").is_match("abc"));
        assert!(!re("a?c").is_match("a/c"));
    }

    #[test]
    fn inside_path_rejects_escapes() {
        assert_eq!(
            resolve_inside_path(".worktrees/", "f").unwrap(),
            ".worktrees"
        );
        assert_eq!(resolve_inside_path("./a\\b", "f").unwrap(), "a/b");
        for bad in ["", "../x", "a/../b", "C:/x", "/x", "a//b"] {
            assert_eq!(resolve_inside_path(bad, "f").unwrap_err().code, 3, "{bad}");
        }
    }

    #[test]
    fn ci_state_classifies_rollup() {
        let st = |j: &str| ci_state(Some(&serde_json::from_str::<Value>(j).unwrap()));
        assert_eq!(st("[]").0, Ci::None);
        assert_eq!(ci_state(None).0, Ci::None);
        assert_eq!(
            st(r#"[{"name":"a","status":"COMPLETED","conclusion":"SUCCESS"},{"name":"b","status":"COMPLETED","conclusion":"SKIPPED"}]"#).0,
            Ci::Pass
        );
        assert_eq!(
            st(r#"[{"name":"a","status":"COMPLETED","conclusion":"SUCCESS"},{"name":"b","status":"IN_PROGRESS","conclusion":""}]"#).0,
            Ci::Pending
        );
        // Червоне перемагає незавершене; ім'я — name або context.
        let (s, names, total) = st(
            r#"[{"name":"build","status":"COMPLETED","conclusion":"FAILURE"},{"context":"lint","state":"ERROR"},{"name":"x","status":"QUEUED","conclusion":""}]"#,
        );
        assert_eq!((s, total), (Ci::Fail, 3));
        assert_eq!(names, vec!["build", "lint"]);
        assert_eq!(st(r#"[{"context":"c","state":"PENDING"}]"#).0, Ci::Pending);
    }

    #[test]
    fn ref_path_encodes_each_segment() {
        assert_eq!(ref_path("feat/a#b%c"), "feat/a%23b%25c");
    }
}
