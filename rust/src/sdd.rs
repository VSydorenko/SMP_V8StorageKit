// `kit sdd` — механіка виконання плану для скіла `execute` (порт tools/commands/sdd.psm1, ADR-0027 п. 3).
// Формат журналу, тексти рядків і `next:` — побайтно ті самі, що в PowerShell-версії: журнали читають інші
// команди й люди, а журнали, початі під SDD чи старою збіркою, мусять працювати далі. Розбір журналу й плану —
// `sdd_ledger`, `sdd_plan`; пакет рецензії — `review_pack`.

use crate::changelog::decode_text;
use crate::git;
use crate::profile::{self, Profile};
use crate::review_pack;
use crate::sdd_ledger::{self as L, Parsed, Range, Row, RowFields};
use crate::sdd_plan::{self as P, HeadingRe};
use regex::Regex;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::LazyLock;

pub const COMMAND: &str = "sdd";

pub const USAGE: &str = r##"sdd <підкоманда> [<plan.md>] <задача> …

<plan.md> необов'язковий після `sdd init <plan.md>` у цьому checkout: sdd бере єдиний відкритий
журнал, прив'язаний до нього (кілька — помилка зі списком). Номери задач: 3, 1c, 5b, 3.2.

Цикл задачі (стан живе в журналі):
  sdd dispatch <N> [-Model m] [-Weight w] [-Note "…"]
                     бриф (якщо немає) + рядок "dispatched" з BASE = HEAD; відкриває вікно;
                     друкує шлях брифу і шлях звіту. Повторний dispatch незавершеної задачі
                     (пауза, відповідь на розвилку) — відновлення: BASE лишається, відкривається нове вікно
  sdd review <N>     пакет рецензії за вікнами задачі (раунд виправлень — вікна після останньої
                     рецензії) → шлях пакета; рядок "review"; перед цим закриває вікно (HEAD)
  sdd fix <N> [-Note "…"] [-Type patch|redesign] [-ApprovedBy <хто>]
             [-Source controller -Note "<знахідка>"]
                     наступний раунд виправлень, відкриває вікно; ліміт 2, ще один раунд —
                     за -ApprovedBy; -Source controller: раунд без пакета рецензії; попередній
                     раунд із нотаткою "security:" → підказка про незалежний аудит
  sdd done <N> [-Review clean|controller] [-Note "…"]
                     закриває вікно; рядок "complete" з комітами задачі

  sdd ruling <N> "<що> — <чому> — <ціна помилки> — вплив на спеку: <немає|…>"
                     рішення класу A; sdd close їх перелічує

Вікна виконання: dispatch і fix записують HEAD, час і довжину звіту в байтах
("Window (task N): open …"); review і done записують HEAD ("… close …"; якщо після вікна вже відкрито
інше вікно будь-якої задачі, воно закінчується там і явно не закривається). Коміти задачі —
об'єднання її вікон; коміти між ними (мердж бази, інша задача) задачі не належать. Журнали без
вікон рахують BASE..HEAD, як раніше. Коміти origin/<pr.base>, влиті в гілку й посеред вікна, задачі
теж не належать — як у пакеті рев'ю.

План і журнал:
  sdd init <plan.md>   робоча тека .agents/sdd/<план>/ у ГОЛОВНОМУ checkout + журнал; план, чий
                       журнал ще в .superpowers/sdd/, лишається там; прив'язує план до цього checkout
  sdd brief <N>        задача N → task-N-brief.md: секція задачі, секції плану з профілю й
                       «Команди» (рівні tests.levels профілю — лише коли вони є)
  sdd status           задача | стан | вага | модель | коміти | рев'ю | раунди
  sdd close            позначає закритим; коміти задач за вікнами; Rulings; раунди redesign;
                       рядок report: для архітектора
                       (повторюваний; після close ruling і status ще знаходять журнал)

Стани в журналі: dispatched review fix complete blocked needs-context fork skipped (журнали зі станами code і parked читаються далі).
Формат журналу — портований SDD 7.0.1 (перший рядок "# SDD ledger — plan: <план>", рядки
"Task N: …"), тож журнали, початі під SDD, працюють далі.
Профіль .agents/kit.profile.json:
  plans.taskHeading    регулярний вираз; група 2 = номер задачі, група 3 = кінець діапазону
                       (типово: Задача|Task N, Tasks N–M)
  plans.briefSections  тексти заголовків, що копіюються в кожен бриф
                       (типово: Global Constraints, Глобальні обмеження, Рішення, Decisions, Інтерфейси, Interfaces)
  tests.levels         рівні тестів із командами в блоці «Команди» брифу (немає — немає й блоку)
Вивід: успіх закінчується "next: <команда>"; будь-яка помилка чи відмова — один перший рядок
stderr "sdd: ERROR …". Код: 0 ок; 1 провал чи відмова; 2 виклик; 3 не перевірено (таймаут, профіль)."##;

/// Ліміт раундів — рішення власника; поза ним латки ховають структурну проблему.
const FIX_LIMIT: u64 = 2;
/// Після close блок ще приймають: архітектор повертає правки, і їхні рішення мають лягти в той самий журнал.
const AFTER_CLOSE: [&str; 3] = ["close", "ruling", "status"];

#[derive(Debug, Default, Clone)]
pub struct Opts {
    pub commits: Option<String>,
    pub model: Option<String>,
    pub review: Option<String>,
    pub round: Option<String>,
    pub weight: Option<String>,
    pub note: Option<String>,
    pub kind: Option<String>,
    pub source: Option<String>,
    pub approved_by: Option<String>,
}

impl Opts {
    fn get(o: &Option<String>) -> &str {
        o.as_deref().unwrap_or("")
    }
}

#[derive(Debug)]
pub struct Fail {
    pub code: i32,
    pub message: String,
}

fn refusal(m: impl Into<String>) -> Fail {
    Fail {
        code: 1,
        message: m.into(),
    }
}
fn usage_err(m: impl Into<String>) -> Fail {
    Fail {
        code: 2,
        message: m.into(),
    }
}
impl From<profile::ProfileError> for Fail {
    fn from(e: profile::ProfileError) -> Fail {
        Fail {
            code: e.code,
            message: e.message,
        }
    }
}
impl From<review_pack::Stop> for Fail {
    fn from(e: review_pack::Stop) -> Fail {
        Fail {
            code: e.code,
            message: e.message,
        }
    }
}

type R<T> = Result<T, Fail>;

/// Вивід команди: рядки stdout, рядки stderr (попередження, нотатка про стару теку) і зупинка, якщо була.
#[derive(Debug, Default)]
pub struct Outcome {
    pub out: Vec<String>,
    pub err: Vec<String>,
    pub fail: Option<Fail>,
}

// ---------- шляхи (Windows, як у PowerShell) ----------

pub(crate) fn bs(s: &str) -> String {
    s.replace('/', "\\")
}

fn jn(base: &str, rel: &str) -> String {
    format!("{}\\{}", base.trim_end_matches(['\\', '/']), bs(rel))
}

pub(crate) fn normalize(abs: &str) -> String {
    let b = abs.as_bytes();
    let (root, rest) = if let Some(unc) = abs.strip_prefix("\\\\") {
        let mut it = unc.splitn(3, '\\');
        let server = it.next().unwrap_or("");
        let share = it.next().unwrap_or("");
        (format!("\\\\{server}\\{share}\\"), it.next().unwrap_or(""))
    } else if b.len() >= 2 && b[1] == b':' {
        (
            format!("{}\\", &abs[..2]),
            abs[2..].trim_start_matches('\\'),
        )
    } else {
        (String::new(), abs)
    };
    let mut segs: Vec<&str> = Vec::new();
    for s in rest.split('\\') {
        match s {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            x => segs.push(x),
        }
    }
    format!("{root}{}", segs.join("\\"))
}

/// `[IO.Path]::GetFullPath(path, base)`.
pub(crate) fn full_path(path: &str, base: &str) -> String {
    let p = bs(path);
    let pb = p.as_bytes();
    let abs = if p.starts_with("\\\\") || (pb.len() >= 2 && pb[1] == b':') {
        p
    } else if p.starts_with('\\') {
        format!("{}{}", base.get(..2).unwrap_or(""), p)
    } else {
        format!("{}\\{}", base.trim_end_matches('\\'), p)
    };
    normalize(&abs)
}

pub(crate) fn same_path(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let n = |p: &str| {
        normalize(&bs(p))
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_lowercase()
    };
    n(a) == n(b)
}

fn rel_path(from: &str, to: &str) -> String {
    let split = |p: &str| -> Vec<String> {
        normalize(&bs(p))
            .split('\\')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    };
    let (f, t) = (split(from), split(to));
    if f.first().map(|s| s.to_lowercase()) != t.first().map(|s| s.to_lowercase()) {
        return to.to_string();
    }
    let common = f
        .iter()
        .zip(&t)
        .take_while(|(a, b)| a.to_lowercase() == b.to_lowercase())
        .count();
    let mut parts: Vec<String> = vec!["..".to_string(); f.len() - common];
    parts.extend(t[common..].iter().cloned());
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("\\")
    }
}

fn is_rooted(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with('\\') || p.starts_with('/') || (b.len() >= 2 && b[1] == b':')
}

/// Шлях з регістром кожного наявного сегмента, як на диску.
fn on_disk_path(path: &str) -> String {
    let full = normalize(&bs(path));
    let root_len = if full.starts_with("\\\\") {
        full.match_indices('\\')
            .nth(3)
            .map_or(full.len(), |(i, _)| i + 1)
    } else {
        3.min(full.len())
    };
    let mut cur = full[..root_len].to_string();
    for seg in full[root_len..].split('\\').filter(|s| !s.is_empty()) {
        let hit = if !seg.contains(['*', '?']) && Path::new(&cur).is_dir() {
            fs::read_dir(&cur).ok().and_then(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .find(|n| n.to_lowercase() == seg.to_lowercase())
            })
        } else {
            None
        };
        cur = jn(&cur, hit.as_deref().unwrap_or(seg));
    }
    cur
}

pub(crate) fn leaf(p: &str) -> &str {
    p.rsplit('\\').next().unwrap_or(p)
}

pub(crate) fn parent(p: &str) -> &str {
    p.rsplit_once('\\').map_or("", |(h, _)| h)
}

fn read_text(path: &str) -> std::io::Result<String> {
    Ok(decode_text(&fs::read(path)?))
}

fn write_text(path: &str, text: &str) -> R<()> {
    fs::write(path, text.as_bytes())
        .map_err(|e| refusal(format!("не вдалось записати {path}: {e}")))
}

fn short(sha: &str) -> String {
    if sha.is_empty() {
        "?".to_string()
    } else {
        sha.chars().take(8).collect()
    }
}

fn kb(bytes: f64) -> String {
    format!("{:.1} КБ", (bytes / 1024.0 * 10.0).round() / 10.0)
}

fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn now_iso() -> String {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (y, m, day) = civil(secs.div_euclid(86_400));
    let t = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        t / 3600,
        t % 3600 / 60,
        t % 60,
        d.subsec_millis()
    )
}

fn today() -> String {
    now_iso()[..10].to_string()
}

// ---------- git ----------

fn try_git(root: &str, args: &[&str]) -> Option<String> {
    let o = git::run(Path::new(root), args, None, true).ok()?;
    (o.code == 0).then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn git_ok(root: &str, args: &[&str]) -> R<String> {
    let o = git::run(Path::new(root), args, None, true)
        .map_err(|e| refusal(format!("git {}: {e}", args.join(" "))))?;
    if o.code != 0 {
        return Err(refusal(format!(
            "git {} завершився з кодом {}: {}",
            args.join(" "),
            o.code,
            String::from_utf8_lossy(&o.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

// ---------- стан запуску ----------

struct Ctx {
    plan: String,
    checkout: String,
    prefix: String,
    repo_root: String,
}

struct Led {
    dir: String,
    file: String,
    created: bool,
}

struct PlanInfo {
    id: String,
    path: String,
    checkout: String,
}

struct Ws {
    dir: Option<String>,
    id: String,
    legacy: bool,
}

struct Settings {
    profile: Profile,
    re: HeadingRe,
    pattern: String,
    sections: Vec<String>,
}

struct S {
    out: Vec<String>,
    err: Vec<String>,
    legacy_noted: bool,
    base_cache: Option<String>,
}

fn is_ws_free(s: &str) -> bool {
    !s.chars().any(char::is_whitespace)
}

impl S {
    fn say(&mut self, s: impl Into<String>) {
        self.out.push(s.into());
    }

    fn next(&mut self, s: impl AsRef<str>) {
        self.out.push(format!("next: {}", s.as_ref()));
    }

    fn legacy_note(&mut self) {
        if !self.legacy_noted {
            self.legacy_noted = true;
            self.err.push(
                "note: стара тека журналів .superpowers/sdd/; нові плани пишуть у .agents/sdd/"
                    .to_string(),
            );
        }
    }

    fn pr_base(&mut self, root: &str) -> R<String> {
        if let Some(b) = &self.base_cache {
            return Ok(b.clone());
        }
        let p = Profile::load(Path::new(root))?;
        let b = p
            .value("pr.base")
            .map(profile::ps_string)
            .unwrap_or_else(|| "main".to_string());
        self.base_cache = Some(b.clone());
        Ok(b)
    }

    /// `--not <T>`, де T — merge-base `to` з origin/<pr.base>: основна гілка, влита в гілку задачі, задачі не належить.
    fn not_main(&mut self, root: &str, to: &str) -> R<Vec<String>> {
        let base = self.pr_base(root)?;
        let t = try_git(root, &["merge-base", to, &format!("origin/{base}")]);
        let head = try_git(
            root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{to}^{{commit}}"),
            ],
        );
        match t {
            Some(t) if Some(&t) != head.as_ref() => Ok(vec!["--not".to_string(), t]),
            _ => Ok(Vec::new()),
        }
    }

    fn count(&mut self, root: &str, from: &str, to: &str) -> R<Option<String>> {
        let mut args = vec![
            "rev-list".to_string(),
            "--count".to_string(),
            format!("{from}..{to}"),
        ];
        args.extend(self.not_main(root, to)?);
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(try_git(root, &a))
    }

    fn head(&self, root: &str) -> R<String> {
        git_ok(root, &["rev-parse", "HEAD"])
    }

    // ---------- план і журнал ----------

    fn plan_info(&self, plan: &str) -> R<PlanInfo> {
        let abs = on_disk_path(plan);
        let dir = parent(&abs).to_string();
        let checkout = profile::checkout_root(Path::new(&dir))?
            .to_string_lossy()
            .into_owned();
        let prefix = git_ok(&dir, &["rev-parse", "--show-prefix"])?;
        let id = format!("{prefix}{}", leaf(&abs));
        let path = full_path(&jn(&checkout, &id), &checkout);
        Ok(PlanInfo { id, path, checkout })
    }

    fn main_root(&self, p: &str) -> R<String> {
        Ok(profile::main_root(Path::new(p))?
            .to_string_lossy()
            .into_owned())
    }

    fn workspace(&mut self, plan: &str, create: bool) -> R<Ws> {
        let info = self.plan_info(plan)?;
        let plan_dir = parent(&info.path).to_string();
        let main = self.main_root(&plan_dir)?;
        let base = jn(&main, ".agents/sdd");
        let legacy = jn(&main, ".superpowers/sdd");
        let lf = leaf(&info.path).to_string();
        let slug = lf.strip_suffix(".md").unwrap_or(&lf).to_string();
        let par = leaf(&plan_dir).to_string();
        let mut cands = vec![slug.clone(), format!("{slug}-{par}")];
        for n in 2..50 {
            cands.push(format!("{slug}-{par}-{n}"));
        }
        // Тека цього плану в `b`: маркер із тим самим id, або стара тека SDD без маркера на першому вільному місці.
        let find = |b: &str| -> Option<(String, Option<String>)> {
            for c in &cands {
                let dir = jn(b, c);
                let marker = jn(&dir, "plan-path");
                if Path::new(&marker).is_file() {
                    let mid = read_text(&marker).unwrap_or_default().trim().to_string();
                    if mid.to_lowercase() == info.id.to_lowercase() {
                        return Some((dir, Some(mid)));
                    }
                    continue;
                }
                if Path::new(&dir).is_dir() {
                    return Some((dir, None));
                }
                return None;
            }
            None
        };
        if let Some((dir, mid)) = find(&base) {
            return Ok(Ws {
                dir: Some(dir),
                id: mid.unwrap_or_else(|| info.id.clone()),
                legacy: false,
            });
        }
        if let Some((dir, mid)) = find(&legacy) {
            return Ok(Ws {
                dir: Some(dir),
                id: mid.unwrap_or_else(|| info.id.clone()),
                legacy: true,
            });
        }
        let free = cands
            .iter()
            .map(|c| jn(&base, c))
            .find(|d| !Path::new(d).exists());
        let Some(free) = free else {
            return Err(refusal(format!(
                "немає вільного місця для робочої теки {}",
                info.id
            )));
        };
        if !create {
            return Ok(Ws {
                dir: None,
                id: info.id,
                legacy: false,
            });
        }
        // Тека `.agents/sdd` із `.gitignore` на `*` — журнал не потрапить у коміт.
        fs::create_dir_all(&base).map_err(|e| refusal(format!("не створено {base}: {e}")))?;
        let ig = jn(&base, ".gitignore");
        if !Path::new(&ig).exists() {
            write_text(&ig, "*\n")?;
        }
        fs::create_dir_all(&free).map_err(|e| refusal(format!("не створено {free}: {e}")))?;
        write_text(&jn(&free, "plan-path"), &format!("{}\n", info.id))?;
        Ok(Ws {
            dir: Some(free),
            id: info.id,
            legacy: false,
        })
    }

    fn ledger(&mut self, plan: &str, create: bool) -> R<Led> {
        let ws = self.workspace(plan, create)?;
        let Some(dir) = ws.dir else {
            return Err(refusal(format!(
                "немає робочої теки для {0}: виконай sdd init {0}",
                ws.id
            )));
        };
        if ws.legacy {
            self.legacy_note();
        }
        let file = jn(&dir, L::LEDGER_NAME);
        let expected = format!("{}{}", L::LEDGER_HEAD, ws.id);
        let mk = |created| Led {
            dir: dir.clone(),
            file: file.clone(),
            created,
        };
        if !Path::new(&file).is_file() {
            if !create {
                return Err(refusal(format!(
                    "немає журналу в {dir}: виконай sdd init {}",
                    ws.id
                )));
            }
            write_text(&file, &format!("{expected}\n"))?;
            return Ok(mk(true));
        }
        let text = read_text(&file).map_err(|e| refusal(format!("не читається {file}: {e}")))?;
        let head = text.split('\n').next().unwrap_or("").trim_end_matches('\r');
        // Шлях плану на Windows нечутливий до регістру: шапка з іншим написанням того самого id — свій журнал.
        if head.to_lowercase() != expected.to_lowercase() {
            return Err(refusal(format!(
                "{file} належить іншому плану (\"{head}\"); залиш його й перевір шлях плану"
            )));
        }
        Ok(mk(false))
    }

    fn read_ledger(&self, l: &Led) -> R<Parsed> {
        let t = read_text(&l.file).map_err(|e| refusal(format!("не читається {}: {e}", l.file)))?;
        Ok(L::parse_ledger(&t))
    }

    fn add_row(&mut self, l: &Led, row: &str, quiet: bool) -> R<()> {
        let mut f = fs::OpenOptions::new()
            .append(true)
            .open(&l.file)
            .map_err(|e| refusal(format!("не вдалось дописати {}: {e}", l.file)))?;
        f.write_all(format!("{row}\n").as_bytes())
            .map_err(|e| refusal(format!("не вдалось дописати {}: {e}", l.file)))?;
        if !quiet {
            self.say(row);
        }
        Ok(())
    }

    /// Прив'язані до checkout журнали: (план, розібраний журнал). Нова тека першою, потім стара.
    fn bound(&self, checkout: &str) -> R<Vec<(String, Parsed)>> {
        let main = self.main_root(checkout)?;
        let mut found = Vec::new();
        for base in [jn(&main, ".agents/sdd"), jn(&main, ".superpowers/sdd")] {
            let Ok(rd) = fs::read_dir(&base) else {
                continue;
            };
            let mut dirs: Vec<String> = rd
                .flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            dirs.sort_by_key(|n| n.to_lowercase());
            for d in dirs {
                let dir = jn(&base, &d);
                let bind = jn(&dir, L::BIND_FILE);
                let file = jn(&dir, L::LEDGER_NAME);
                if !Path::new(&bind).is_file() || !Path::new(&file).is_file() {
                    continue;
                }
                let bound_to = read_text(&bind).unwrap_or_default();
                if !same_path(bound_to.trim(), checkout) {
                    continue;
                }
                let parsed = L::parse_ledger(&read_text(&file).unwrap_or_default());
                let plan = parsed
                    .head
                    .as_ref()
                    .map(|h| full_path(&jn(checkout, h), checkout))
                    .unwrap_or_default();
                found.push((plan, parsed));
            }
        }
        Ok(found)
    }

    fn bound_plans(&self, checkout: &str, closed: bool) -> R<Vec<(String, Parsed)>> {
        let mut out: Vec<(String, Parsed)> = Vec::new();
        for (plan, p) in self.bound(checkout)? {
            if p.head.is_none() || p.closed.is_some() != closed {
                continue;
            }
            if out.iter().any(|(x, _)| same_path(x, &plan)) {
                continue;
            }
            out.push((plan, p));
        }
        Ok(out)
    }

    fn current_plan(&self, command: &str, repo_root: &str) -> R<String> {
        let checkout = profile::checkout_root(Path::new(repo_root))?
            .to_string_lossy()
            .into_owned();
        let mut found = self.bound_plans(&checkout, false)?;
        if found.is_empty() && AFTER_CLOSE.contains(&command) {
            found = self.bound_plans(&checkout, true)?;
        }
        if found.len() == 1 {
            return Ok(found.remove(0).0);
        }
        if found.is_empty() {
            // Закритий журнал — не «план не прив'язано»: повторний init його не відкриває.
            let closed = self.bound_plans(&checkout, true)?;
            if !closed.is_empty() {
                let list = closed
                    .iter()
                    .map(|(p, parsed)| {
                        format!(
                            "{} (# closed {})",
                            rel_path(&checkout, p).replace('\\', "/"),
                            parsed.closed.clone().unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(usage_err(format!(
                    "журнал плану закрито: {list}; після close працюють лише {}; sdd init журнал не відкриває наново",
                    AFTER_CLOSE.join(", ")
                )));
            }
            return Err(usage_err(format!(
                "немає відкритого журналу, прив'язаного до {checkout}: вкажи шлях плану або виконай sdd init <plan.md>"
            )));
        }
        let list = found
            .iter()
            .map(|(p, _)| rel_path(&checkout, p).replace('\\', "/"))
            .collect::<Vec<_>>()
            .join(", ");
        Err(usage_err(format!(
            "відкритих журналів, прив'язаних до {checkout}: {}; вкажи шлях плану: {list}",
            found.len()
        )))
    }

    fn context(&self, plan_arg: &str, command: &str, repo_root: &str) -> R<Ctx> {
        let plan = if plan_arg.is_empty() {
            self.current_plan(command, repo_root)?
        } else {
            full_path(plan_arg, repo_root)
        };
        if !Path::new(&plan).is_file() {
            return Err(usage_err(format!(
                "немає файлу плану: {}",
                if plan_arg.is_empty() { &plan } else { plan_arg }
            )));
        }
        let info = self.plan_info(&plan)?;
        let cwd_checkout = profile::checkout_root(Path::new(repo_root))?
            .to_string_lossy()
            .into_owned();
        let cwd_prefix = git_ok(repo_root, &["rev-parse", "--show-prefix"])?;
        let cwd_canon = full_path(&jn(&cwd_checkout, &cwd_prefix), &cwd_checkout);
        let bound = self.bound_plans(&cwd_checkout, false)?;
        // План не пишемо, якщо він і так поточний для цього checkout.
        let rel = rel_path(&cwd_canon, &info.path).replace('\\', "/");
        let prefix = if bound.len() == 1 && same_path(&bound[0].0, &info.path) {
            String::new()
        } else if rel.starts_with("..") || is_rooted(&rel) {
            info.path.clone()
        } else {
            rel
        };
        Ok(Ctx {
            plan: info.path,
            checkout: info.checkout,
            prefix,
            repo_root: repo_root.to_string(),
        })
    }

    fn cmd(&self, c: &Ctx, rest: &str) -> String {
        let parts: Vec<&str> = rest.split(' ').collect();
        let prefix = if is_ws_free(&c.prefix) {
            c.prefix.clone()
        } else {
            format!("\"{}\"", c.prefix)
        };
        let mut v: Vec<String> = vec!["sdd".to_string(), parts[0].to_string(), prefix];
        v.extend(parts[1..].iter().map(|s| s.to_string()));
        v.retain(|s| !s.is_empty());
        v.join(" ")
    }

    fn read_plan(&self, c: &Ctx) -> R<String> {
        read_text(&c.plan).map_err(|e| refusal(format!("не читається {}: {e}", c.plan)))
    }

    fn settings(&self, c: &Ctx) -> R<Settings> {
        let profile = Profile::load(Path::new(&c.checkout))?;
        let pattern = profile.value("plans.taskHeading").map(profile::ps_string);
        let re = HeadingRe::new(pattern.as_deref()).map_err(|m| Fail {
            code: 3,
            message: format!("plans.taskHeading — недійсний регулярний вираз: {m}"),
        })?;
        let sections = match profile.value("plans.briefSections") {
            None | Some(serde_json::Value::Null) => P::DEFAULT_BRIEF_SECTIONS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            Some(serde_json::Value::Array(a)) => a.iter().map(profile::ps_string).collect(),
            Some(v) => vec![profile::ps_string(v)],
        };
        Ok(Settings {
            profile,
            re,
            pattern: pattern.unwrap_or_else(|| P::DEFAULT_TASK_HEADING.to_string()),
            sections,
        })
    }

    fn all_ids(&self, c: &Ctx, rows: &Parsed) -> R<Vec<String>> {
        let s = self.settings(c)?;
        let mut ids: Vec<String> = Vec::new();
        for i in P::plan_task_ids(&self.read_plan(c)?, &s.re)
            .into_iter()
            .chain(rows.rows.iter().map(|r| r.n.clone()))
        {
            if !ids.contains(&i) {
                ids.push(i);
            }
        }
        Ok(P::sorted_ids(ids))
    }

    fn next_for(&self, c: &Ctx, r: &Row) -> String {
        match r.state.as_str() {
            "dispatched" | "fix" | "code" => self.cmd(c, &format!("review {}", r.n)),
            "review" | "parked" => format!(
                "{}   (blocker чи major: {})",
                self.cmd(c, &format!("done {} -Review clean", r.n)),
                self.cmd(c, &format!("fix {}", r.n))
            ),
            "fork" => format!(
                "{}   (після відповіді архітектора)",
                self.cmd(c, &format!("dispatch {}", r.n))
            ),
            _ => self.cmd(c, &format!("dispatch {}", r.n)),
        }
    }

    /// Наступна команда за журналом: перша незакінчена задача або перша без рядка.
    fn next_command(&self, c: &Ctx, p: &Parsed) -> R<String> {
        for n in self.all_ids(c, p)? {
            match p.row(&n) {
                None => return Ok(self.cmd(c, &format!("dispatch {n} -Model <m> -Weight <w>"))),
                Some(r) if !L::is_done(r) => return Ok(self.next_for(c, r)),
                _ => {}
            }
        }
        Ok(format!(
            "review-pack -Branch, потім скіл v8storagekit:review на цьому пакеті; після його виправлень: {}",
            self.cmd(c, "close")
        ))
    }

    // ---------- бриф ----------

    fn commands_section(&self, profile: &Profile) -> (String, Vec<String>) {
        let Some(serde_json::Value::Object(levels)) = profile.value("tests.levels") else {
            return (String::new(), Vec::new());
        };
        if levels.is_empty() {
            return (String::new(), Vec::new());
        }
        let mut lines: Vec<String> = vec![
            "## Команди".into(),
            String::new(),
            "Тести — лише цими командами; інших способів запуску не вигадуй.".into(),
            String::new(),
        ];
        let mut names: Vec<String> = levels.keys().cloned().collect();
        names.sort();
        for name in &names {
            let cmd = match levels.get(name) {
                Some(serde_json::Value::Object(o)) => {
                    o.get("command").map(profile::ps_string).unwrap_or_default()
                }
                _ => String::new(),
            };
            lines.push(if cmd.is_empty() {
                format!("- `{name}`: (команду в профілі не задано)")
            } else {
                format!("- `{name}`: `{cmd}`")
            });
        }
        (lines.join("\n"), names)
    }

    fn write_brief(&mut self, c: &Ctx, n: &str) -> R<String> {
        let s = self.settings(c)?;
        let ws = self.workspace(&c.plan, true)?;
        if ws.legacy {
            self.legacy_note();
        }
        let (cmds, levels) = self.commands_section(&s.profile);
        let b = P::brief(&self.read_plan(c)?, n, &s.re, &s.sections, &ws.id, &cmds).ok_or_else(
            || {
                refusal(format!(
                    "задачі {n} немає в {} (шаблон заголовка: {})",
                    ws.id, s.pattern
                ))
            },
        )?;
        let dir = ws.dir.unwrap_or_default();
        let file = jn(&dir, &format!("task-{n}-brief.md"));
        write_text(&file, &b.text)?;
        self.say(format!(
            "{file}  {}  \"{}\"{}",
            kb(b.text.len() as f64),
            b.title,
            b.range
                .as_ref()
                .map(|r| format!(" (спільна для задач {r})"))
                .unwrap_or_default()
        ));
        if b.found.is_empty() {
            self.say(format!(
                "розділи: немає (шукав: {}; plans.briefSections профілю)",
                b.missing.join(", ")
            ));
        } else {
            self.say(format!("розділи: {}", b.found.join(" | ")));
        }
        self.say(format!(
            "команди: {}",
            if levels.is_empty() {
                "немає (у профілі немає tests.levels)".to_string()
            } else {
                levels.join(", ")
            }
        ));
        Ok(file)
    }

    // ---------- вікна ----------

    fn open_window(&mut self, c: &Ctx, l: &Led, n: &str, by: &str) -> R<String> {
        let head = self.head(&c.checkout)?;
        let report = jn(&l.dir, &format!("task-{n}-report.md"));
        let size = fs::metadata(&report).map_or(0, |m| m.len() as i64);
        self.add_row(
            l,
            &L::format_window(n, true, &head, &now_iso(), size, by),
            false,
        )?;
        Ok(head)
    }

    /// Закриває останнє вікно задачі, якщо воно відкрите й після нього не відкрито жодного іншого.
    fn close_window(&mut self, c: &Ctx, l: &Led, n: &str, by: &str) -> R<String> {
        let head = self.head(&c.checkout)?;
        let p = self.read_ledger(l)?;
        let w = p.row(n).and_then(|r| r.windows.last());
        if let Some(w) = w {
            let later = p.windows.iter().filter(|x| x.line > w.line).count();
            if w.close.is_none() && later == 0 {
                self.add_row(
                    l,
                    &L::format_window(n, false, &head, &now_iso(), 0, by),
                    false,
                )?;
            }
        }
        Ok(head)
    }

    fn ranges(&self, p: &Parsed, n: &str, head: &str) -> Vec<Range> {
        match L::task_ranges(p, n, head, -1) {
            Some(r) => r,
            None => p
                .row(n)
                .and_then(|r| r.base.clone())
                .map(|b| {
                    vec![Range {
                        from: b,
                        to: head.to_string(),
                    }]
                })
                .unwrap_or_default(),
        }
    }

    fn range_text(&mut self, ranges: &[Range], root: &str) -> R<String> {
        let mut v = Vec::new();
        for r in ranges {
            let cnt = self.count(root, &r.from, &r.to)?;
            v.push(format!(
                "{}..{} ({})",
                short(&r.from),
                short(&r.to),
                cnt.unwrap_or_else(|| "немає в git".to_string())
            ));
        }
        Ok(v.join(", "))
    }

    // ---------- підкоманди ----------

    fn init(&mut self, plan_arg: &str, repo_root: &str) -> R<()> {
        if plan_arg.is_empty() {
            return Err(usage_err("init: вкажи файл плану"));
        }
        let plan = full_path(plan_arg, repo_root);
        if !Path::new(&plan).is_file() {
            return Err(usage_err(format!("немає файлу плану: {plan_arg}")));
        }
        let info = self.plan_info(&plan)?;
        let l = self.ledger(&info.path, true)?;
        write_text(&jn(&l.dir, L::BIND_FILE), &format!("{}\n", info.checkout))?;
        let p = self.read_ledger(&l)?;
        if l.created {
            self.say(format!("створено {}", l.dir));
        } else {
            self.say(format!(
                "відновлено {}: задач у журналі: {}{}",
                l.dir,
                p.rows.len(),
                p.closed
                    .as_ref()
                    .map(|c| format!(", закрито {c}"))
                    .unwrap_or_default()
            ));
        }
        if let Some(c) = &p.closed {
            self.say(format!(
                "журнал закрито {c}: init його не відкриває наново; працюють лише {}",
                AFTER_CLOSE.join(", ")
            ));
        }
        self.say(format!(
            "прив'язано до {}: аргумент плану тут необов'язковий",
            info.checkout
        ));
        // План без жодної задачі за шаблоном заголовка — не мовчазне «0/0»: журнал створено, але наступної команди немає.
        let c0 = Ctx {
            plan: info.path.clone(),
            checkout: info.checkout.clone(),
            prefix: String::new(),
            repo_root: repo_root.to_string(),
        };
        let s = self.settings(&c0)?;
        let ids = P::plan_task_ids(&self.read_plan(&c0)?, &s.re);
        if ids.is_empty() && p.rows.is_empty() {
            self.err.push(format!(
                "sdd: WARNING у плані немає жодної задачі за шаблоном заголовка ({}): задача — заголовок `## Задача N` (N — цифри; таблиця задач не рахується); виправ план чи plans.taskHeading профілю, повтор sdd init безпечний",
                s.pattern
            ));
            return Ok(());
        }
        if p.closed.is_none() {
            let c = self.context(plan_arg, "init", repo_root)?;
            let nx = self.next_command(&c, &p)?;
            self.next(nx);
        }
        Ok(())
    }

    fn test_options(&self, o: &Opts) -> R<()> {
        static COMMITS: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^[0-9a-f]{7,40}\.\.[0-9a-f]{7,40}(?:,[0-9a-f]{7,40}\.\.[0-9a-f]{7,40})*$")
                .unwrap()
        });
        let commits = Opts::get(&o.commits);
        if !commits.is_empty() && !COMMITS.is_match(commits) {
            return Err(usage_err(
                "-Commits: очікується <base>..<head> SHA (кілька: a..b,c..d)",
            ));
        }
        let round = Opts::get(&o.round);
        if !round.is_empty() && !round.bytes().all(|b| b.is_ascii_digit()) {
            return Err(usage_err("-Round: число"));
        }
        let weight = Opts::get(&o.weight);
        if !weight.is_empty() && !["trivial", "standard", "risky"].contains(&weight) {
            return Err(usage_err("-Weight: trivial, standard або risky"));
        }
        let review = Opts::get(&o.review);
        if !review.is_empty()
            && !review
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(usage_err("-Review: одне слово (clean, controller)"));
        }
        Ok(())
    }

    fn state(&mut self, c: &Ctx) -> R<(Led, Parsed)> {
        let l = self.ledger(&c.plan, false)?;
        let p = self.read_ledger(&l)?;
        Ok((l, p))
    }

    fn dispatch(&mut self, c: &Ctx, n: &str, o: &Opts) -> R<()> {
        self.test_options(o)?;
        let (l, p) = self.state(c)?;
        let r = p.row(n);
        if let Some(r) = r
            && L::is_done(r)
        {
            return Err(refusal(format!(
                "задача {n} вже {}: завершену задачу ніколи не диспетчеризують повторно (sdd status)",
                r.state
            )));
        }
        let brief = jn(&l.dir, &format!("task-{n}-brief.md"));
        let report = jn(&l.dir, &format!("task-{n}-report.md"));
        let head = self.head(&c.checkout)?;
        // Повторний dispatch (пауза, свіжий implementer) не зсуває BASE: done має покрити всі коміти задачі.
        let had_base = r.is_some_and(|r| r.base.is_some());
        let base = if had_base {
            String::new()
        } else {
            head.clone()
        };
        if Path::new(&brief).is_file() {
            let size = fs::metadata(&brief).map_or(0.0, |m| m.len() as f64);
            self.say(format!(
                "{brief}  {}  (лишено; sdd brief {n} перебудовує)",
                kb(size)
            ));
        } else {
            self.write_brief(c, n)?;
        }
        let row = L::format_row(
            n,
            "dispatched",
            &RowFields {
                base: &base,
                model: Opts::get(&o.model),
                weight: Opts::get(&o.weight),
                note: Opts::get(&o.note),
                ..Default::default()
            },
        );
        self.add_row(&l, &row, false)?;
        self.open_window(c, &l, n, "dispatch")?;
        let shown = r.and_then(|r| r.base.clone()).unwrap_or(head);
        self.say(format!(
            "base {}{}",
            short(&shown),
            if base.is_empty() {
                " (лишено з першого dispatch)"
            } else {
                ""
            }
        ));
        self.say(format!("звіт: {report}  (останній рядок \"Status: …\")"));
        let nx = self.cmd(c, &format!("review {n}"));
        self.next(nx);
        Ok(())
    }

    fn pack_lines(&mut self, root: &str, from: &str, to: &str, file: &str) -> R<()> {
        let a = review_pack::Args {
            positional: vec![from.to_string(), to.to_string()],
            out: Some(file.to_string()),
            ..Default::default()
        };
        let r = review_pack::pack(Path::new(root), &a).map_err(|e| {
            refusal(format!(
                "review-pack {} {} не вдався: {}",
                short(from),
                short(to),
                e.message.split(['\r', '\n']).next().unwrap_or("")
            ))
        })?;
        for f in &r.files {
            self.say(format!(
                "записано {}: {:.1} КБ, ~{} токенів",
                f.path.display(),
                f.kb,
                review_pack::thousands(f.tokens)
            ));
        }
        self.say(format!(
            "діапазон {}: комітів {}, файлів {}, +{}/-{}",
            r.range, r.commits, r.file_count, r.plus, r.minus
        ));
        Ok(())
    }

    fn review(&mut self, c: &Ctx, n: &str) -> R<()> {
        let (l, p) = self.state(c)?;
        let Some(r) = p.row(n) else {
            return Err(refusal(format!(
                "у задачі {n} немає рядка в журналі: спершу {}",
                self.cmd(c, &format!("dispatch {n}"))
            )));
        };
        if L::is_done(r) {
            return Err(refusal(format!("задача {n} вже {}", r.state)));
        }
        if r.base.is_none() && r.windows.is_empty() {
            return Err(refusal(format!(
                "у задачі {n} немає BASE у журналі (почато до sdd dispatch): виконай review-pack <BASE> вручну"
            )));
        }
        // Запис закриття вікна — після всіх відмов: відмова не змінює журнал.
        let head = self.head(&c.checkout)?;
        let ranges: Vec<Range> = if !r.windows.is_empty() {
            if r.rounds > 0 && r.review_line.is_none() {
                self.say(format!(
                    "warn: для задачі {n} не записано рецензії; пакет охоплює всі її вікна"
                ));
            }
            let after = if r.rounds > 0 {
                r.review_line.map_or(-1, |x| x as i64)
            } else {
                -1
            };
            L::task_ranges(&p, n, &head, after).unwrap_or_default()
        } else {
            // Журнал до вікон: від BASE, раунд — від голови, яку бачила попередня рецензія.
            let base = r.base.clone().unwrap_or_default();
            let from = match (&r.reviewed, r.rounds > 0) {
                (Some(rv), true) => rv.clone(),
                _ => base,
            };
            if r.rounds > 0 && r.reviewed.is_none() {
                self.say(format!(
                    "warn: для задачі {n} не записано переглянутої голови; пакет охоплює всю задачу від BASE"
                ));
            }
            if head.starts_with(&from) {
                Vec::new()
            } else {
                vec![Range {
                    from,
                    to: head.clone(),
                }]
            }
        };
        if ranges.is_empty() {
            return Err(refusal(format!(
                "задача {n}: у її вікнах немає комітів після останньої рецензії; рецензувати нічого"
            )));
        }
        let rounds = r.rounds;
        let pack = jn(
            &l.dir,
            &format!(
                "task-{n}-review{}.md",
                if rounds > 0 {
                    format!("-round{rounds}")
                } else {
                    String::new()
                }
            ),
        );
        if ranges.len() == 1 {
            self.pack_lines(&c.checkout, &ranges[0].from, &ranges[0].to, &pack)?;
        } else {
            // Пакет рецензії бере один діапазон: пакет на вікно, склеєний в один файл.
            let mut parts: Vec<String> = Vec::new();
            for (i, x) in ranges.iter().enumerate() {
                let file = format!("{}-window{}.md", pack.trim_end_matches(".md"), i + 1);
                let a = review_pack::Args {
                    positional: vec![x.from.clone(), x.to.clone()],
                    out: Some(file.clone()),
                    ..Default::default()
                };
                review_pack::pack(Path::new(&c.checkout), &a).map_err(|e| {
                    refusal(format!(
                        "review-pack {} {} не вдався: {}",
                        short(&x.from),
                        short(&x.to),
                        e.message.split(['\r', '\n']).next().unwrap_or("")
                    ))
                })?;
                let text =
                    read_text(&file).map_err(|e| refusal(format!("не читається {file}: {e}")))?;
                let _ = fs::remove_file(&file);
                parts.push(format!(
                    "## Вікно {}: {}..{}\n\n{text}",
                    i + 1,
                    short(&x.from),
                    short(&x.to)
                ));
            }
            let text = format!(
                "# Пакет рецензії задачі {n}: вікон {}\n\nКоміти між вікнами належать іншій роботі й тут їх немає.\n\n{}",
                ranges.len(),
                parts.join("\n")
            );
            write_text(&pack, &text)?;
            let units = text.encode_utf16().count();
            let tokens =
                units / 4 + usize::from(units % 4 > 2 || (units % 4 == 2 && (units / 4) % 2 == 1));
            let rt = self.range_text(&ranges, &c.checkout)?;
            self.say(format!(
                "{pack}  {}  ~{tokens} токенів  вікна {rt}",
                kb(text.len() as f64)
            ));
        }
        self.close_window(c, &l, n, "review")?;
        let row = L::format_row(
            n,
            "review",
            &RowFields {
                commits: &L::format_ranges(&ranges),
                round: &if rounds > 0 {
                    rounds.to_string()
                } else {
                    String::new()
                },
                ..Default::default()
            },
        );
        self.add_row(&l, &row, false)?;
        self.say(format!("пакет: {pack}"));
        let nx = format!(
            "{}   (blocker чи major: {})",
            self.cmd(c, &format!("done {n} -Review clean")),
            self.cmd(c, &format!("fix {n}"))
        );
        self.next(nx);
        Ok(())
    }

    fn fix(&mut self, c: &Ctx, n: &str, o: &Opts) -> R<()> {
        let (l, p) = self.state(c)?;
        let Some(r) = p.row(n) else {
            return Err(refusal(format!("у задачі {n} немає рядка в журналі")));
        };
        if L::is_done(r) {
            return Err(refusal(format!("задача {n} вже {}", r.state)));
        }
        let kind = if o.kind.is_some() {
            Opts::get(&o.kind)
        } else {
            "patch"
        };
        if !["patch", "redesign"].contains(&kind) {
            return Err(usage_err("-Type: patch або redesign"));
        }
        if o.source.is_some() && Opts::get(&o.source) != "controller" {
            return Err(usage_err(
                "-Source: лише \"controller\" (знахідка без пакета рецензії)",
            ));
        }
        let controller = o.source.is_some();
        let note = Opts::get(&o.note);
        if controller && note.trim().is_empty() {
            return Err(usage_err("-Source controller: вкажи знахідку в -Note"));
        }
        let approved = Opts::get(&o.approved_by).trim().to_string();
        if o.approved_by.is_some() && approved.is_empty() {
            return Err(usage_err("-ApprovedBy: хто схвалив додатковий раунд"));
        }
        // Ліміт знімає лише явне рішення архітектора, і лише на один раунд: воно лягає в журнал.
        if r.rounds >= FIX_LIMIT && approved.is_empty() {
            return Err(refusal(format!(
                "задача {n}: досягнуто ліміт раундів виправлень ({FIX_LIMIT}) — ескалюй архітектору як розвилку класу B; більше жодних латок (додатковий раунд за рішенням: -ApprovedBy <хто>)"
            )));
        }
        if !controller && r.reviewed.is_none() && r.state != "review" {
            return Err(refusal(format!(
                "задача {n}: рецензії ще не було; спершу {} (власна знахідка: -Source controller -Note \"…\")",
                self.cmd(c, &format!("review {n}"))
            )));
        }
        let round = r.rounds + 1;
        let last_fix_note = r.fixes.last().map(|f| f.note.clone());
        let row = L::format_row(
            n,
            "fix",
            &RowFields {
                round: &round.to_string(),
                kind,
                source: if controller { "controller" } else { "" },
                approved: &approved,
                note,
                ..Default::default()
            },
        );
        self.add_row(&l, &row, false)?;
        self.open_window(c, &l, n, "fix")?;
        let report = jn(&l.dir, &format!("task-{n}-report.md"));
        self.say(format!(
            "раунд {round}/{FIX_LIMIT}{}, {kind}: віднови того самого implementer із знахідками дослівно; він дописує \"Status round {round}: …\" у {report}",
            if round > FIX_LIMIT {
                format!(" (понад ліміт, схвалив {approved})")
            } else {
                String::new()
            }
        ));
        // Повторний security-major на тій самій зоні: незалежна модель до наступного раунду (не блокує).
        if last_fix_note.is_some_and(|nt| nt.to_lowercase().starts_with("security:")) {
            self.say("підказка: попередній раунд мав нотатку \"security:\" — до цього раунду зроби незалежний аудит цієї зони скілом v8storagekit:codex-audit (якщо на машині налаштовано Codex CLI); перевір кожну знахідку й внеси підтверджені в бриф раунду");
        }
        let nx = self.cmd(c, &format!("review {n}"));
        self.next(nx);
        Ok(())
    }

    fn done(&mut self, c: &Ctx, n: &str, o: &Opts) -> R<()> {
        self.test_options(o)?;
        let (l, p) = self.state(c)?;
        let Some(r) = p.row(n) else {
            return Err(refusal(format!("у задачі {n} немає рядка в журналі")));
        };
        if L::is_done(r) {
            return Err(refusal(format!("задача {n} вже {}", r.state)));
        }
        if r.base.is_none() && r.windows.is_empty() {
            return Err(refusal(format!(
                "у задачі {n} немає BASE у журналі (почато до sdd dispatch): {}",
                self.cmd(c, &format!("log {n} complete -Commits <BASE>..<HEAD>"))
            )));
        }
        let head = self.head(&c.checkout)?;
        let ranges = self.ranges(&p, n, &head);
        for x in &ranges {
            let anc = git::run(
                Path::new(&c.checkout),
                &["merge-base", "--is-ancestor", &x.from, &x.to],
                None,
                true,
            )
            .map_err(|e| refusal(format!("git merge-base: {e}")))?;
            if anc.code != 0 {
                return Err(refusal(format!(
                    "початок вікна {} задачі {n} не предок {} (rebase?); запиши діапазон вручну",
                    short(&x.from),
                    short(&x.to)
                )));
            }
        }
        let (reviewed, rounds) = (r.reviewed.is_some(), r.rounds);
        self.close_window(c, &l, n, "done")?;
        let mut count: i64 = 0;
        for x in &ranges {
            let mut args = vec![
                "rev-list".to_string(),
                "--count".to_string(),
                format!("{}..{}", x.from, x.to),
            ];
            args.extend(self.not_main(&c.checkout, &x.to)?);
            let a: Vec<&str> = args.iter().map(String::as_str).collect();
            count += git_ok(&c.checkout, &a)?.parse::<i64>().unwrap_or(0);
        }
        // Без -Review: була рецензія — clean; не було — дифф читав контролер.
        let review_opt = Opts::get(&o.review);
        let review = if !review_opt.is_empty() {
            review_opt
        } else if reviewed {
            "clean"
        } else {
            "controller"
        };
        let row = L::format_row(
            n,
            "complete",
            &RowFields {
                commits: &if count != 0 {
                    L::format_ranges(&ranges)
                } else {
                    String::new()
                },
                review,
                round: &if rounds > 0 {
                    rounds.to_string()
                } else {
                    String::new()
                },
                note: Opts::get(&o.note),
                ..Default::default()
            },
        );
        self.add_row(&l, &row, false)?;
        if count == 0 {
            self.say(format!("warn: у вікнах задачі {n} немає комітів"));
        } else if ranges.len() == 1 {
            self.say(format!(
                "комітів: {count}, {}..{}",
                short(&ranges[0].from),
                short(&ranges[0].to)
            ));
        } else {
            let rt = self.range_text(&ranges, &c.checkout)?;
            self.say(format!(
                "комітів: {count} у вікнах: {}: {rt}; коміти між ними не належать цій задачі",
                ranges.len()
            ));
        }
        let p2 = self.read_ledger(&l)?;
        let nx = self.next_command(c, &p2)?;
        self.next(nx);
        Ok(())
    }

    fn ruling(&mut self, c: &Ctx, n: &str, text: &str) -> R<()> {
        if text.trim().is_empty() {
            return Err(usage_err(
                "ruling: вкажи текст: \"<що> — <чому> — <ціна помилки> — вплив на спеку: <немає|…>\"",
            ));
        }
        let (l, p) = self.state(c)?;
        // Рішення приймання після close позначене: видно, що його ухвалено вже після звіту.
        let row = L::format_ruling(
            n,
            &format!(
                "{}{}",
                if p.closed.is_some() {
                    "after close: "
                } else {
                    ""
                },
                text.trim()
            ),
        );
        self.add_row(&l, &row, false)?;
        let lower = text.to_lowercase();
        if !lower.contains("spec impact") && !lower.contains("вплив на спеку") {
            self.say("warn: у рішенні немає \"вплив на спеку\"; рішення класу A закінчується \"вплив на спеку: немає\"");
        }
        let nx = match p.row(n) {
            Some(r) if !L::is_done(r) => self.next_for(c, r),
            _ => self.next_command(c, &p)?,
        };
        self.next(nx);
        Ok(())
    }

    fn commits_cell(&mut self, ranges: &str, root: &str) -> R<String> {
        if ranges.is_empty() {
            return Ok(String::new());
        }
        let mut v = Vec::new();
        for part in ranges.split(',') {
            let (a, b) = part.split_once("..").unwrap_or((part, ""));
            let b = b.split("..").next().unwrap_or("");
            let cnt = self.count(root, a, b)?;
            v.push(format!(
                "{}..{} ({})",
                a.chars().take(7).collect::<String>(),
                b.chars().take(7).collect::<String>(),
                cnt.unwrap_or_else(|| "немає в git".to_string())
            ));
        }
        Ok(v.join(", "))
    }

    fn status(&mut self, c: &Ctx) -> R<()> {
        let (_, p) = self.state(c)?;
        let all = self.all_ids(c, &p)?;
        let mut t: Vec<Vec<String>> = vec![
            [
                "задача",
                "стан",
                "вага",
                "модель",
                "коміти",
                "рев'ю",
                "раунди",
            ]
            .map(String::from)
            .to_vec(),
        ];
        for n in &all {
            match p.row(n) {
                Some(r) => {
                    let cell =
                        self.commits_cell(r.commits.as_deref().unwrap_or(""), &c.checkout)?;
                    t.push(vec![
                        n.clone(),
                        r.state.clone(),
                        r.weight.clone().unwrap_or_default(),
                        r.model.clone().unwrap_or_default(),
                        cell,
                        r.review.clone().unwrap_or_default(),
                        if r.rounds > 0 {
                            r.rounds.to_string()
                        } else {
                            String::new()
                        },
                    ]);
                }
                None => t.push(
                    [n.as_str(), "—", "", "", "", "", ""]
                        .map(String::from)
                        .to_vec(),
                ),
            }
        }
        let w: Vec<usize> = (0..7)
            .map(|i| {
                t.iter()
                    .map(|r| r[i].encode_utf16().count())
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        for r in &t {
            let line: Vec<String> = r
                .iter()
                .enumerate()
                .map(|(i, s)| format!("{s}{}", " ".repeat(w[i] - s.encode_utf16().count())))
                .collect();
            self.say(line.join("  ").trim_end().to_string());
        }
        let n_done = all
            .iter()
            .filter(|n| p.row(n).is_some_and(L::is_done))
            .count();
        let open: Vec<String> = all
            .iter()
            .filter_map(|n| {
                p.row(n)
                    .filter(|r| L::is_open(r))
                    .map(|r| format!("{n} {}", r.state))
            })
            .collect();
        self.say(format!(
            "{n_done}/{} complete{}{}",
            all.len(),
            if open.is_empty() {
                String::new()
            } else {
                format!("; відкриті: {}", open.join(", "))
            },
            p.closed
                .as_ref()
                .map(|c| format!("; закрито {c}"))
                .unwrap_or_default()
        ));
        // Закритий журнал — нічого робити: `next: sdd close` вів би по колу.
        if p.closed.is_some() {
            self.say("закрито: далі нічого (close-block прибирає журнал разом із блоком)");
        } else {
            let nx = self.next_command(c, &p)?;
            self.say(format!("next: {nx}"));
        }
        Ok(())
    }

    fn file_list(dir: &str) -> Vec<u64> {
        fn walk(d: &Path, out: &mut Vec<u64>) {
            if let Ok(rd) = fs::read_dir(d) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        walk(&p, out);
                    } else if let Ok(m) = e.metadata() {
                        out.push(m.len());
                    }
                }
            }
        }
        let mut v = Vec::new();
        walk(Path::new(dir), &mut v);
        v
    }

    fn close(&mut self, c: &Ctx) -> R<()> {
        let (l, p) = self.state(c)?;
        if let Some(cl) = &p.closed {
            self.say(format!("вже закрито {cl}"));
        } else {
            let mut f = fs::OpenOptions::new()
                .append(true)
                .open(&l.file)
                .map_err(|e| refusal(format!("не вдалось дописати {}: {e}", l.file)))?;
            f.write_all(format!("# closed {}\n", today()).as_bytes())
                .map_err(|e| refusal(format!("не вдалось дописати {}: {e}", l.file)))?;
        }
        let open: Vec<&Row> = p.rows.iter().filter(|r| !L::is_done(r)).collect();
        if !open.is_empty() {
            self.say(format!(
                "warn: задач не завершено: {}: {}",
                open.len(),
                open.iter()
                    .map(|r| format!("{} {}", r.n, r.state))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let all = Self::file_list(&l.dir);
        let main = self.main_root(&c.repo_root)?;
        let rel_dir = rel_path(&main, &l.dir).replace('\\', "/");
        self.say(format!(
            "робоча тека лишається в головному checkout ({rel_dir}): файлів {}, {}",
            all.len(),
            kb(all.iter().sum::<u64>() as f64)
        ));
        self.say("журнал — частина блоку: close-block читає його борг, а тоді прибирає теку; pr-gate cleanup його не чіпає");
        // pr-gate cleanup видаляє лише ignored-каталоги самого worktree, без архіву.
        if same_path(&c.checkout, &self.main_root(&c.checkout)?) {
            self.say("план у головному checkout: worktree для прибирання немає");
        } else {
            let arch: Vec<String> = [".agents/out", ".agents/sdd", ".superpowers"]
                .iter()
                .filter_map(|d| {
                    let n = Self::file_list(&jn(&c.checkout, d)).len();
                    (n > 0).then(|| format!("{d}/ (файлів: {n})"))
                })
                .collect();
            self.say(format!(
                "pr-gate cleanup {} видалить: {}",
                c.checkout,
                if arch.is_empty() {
                    "нічого".to_string()
                } else {
                    arch.join(", ")
                }
            ));
        }
        // Коміти задач — за вікнами: діапазон BASE..HEAD задачі міг би покрити чужі коміти.
        let ids = P::sorted_ids(
            p.rows
                .iter()
                .filter(|r| r.commits.is_some() && L::is_done(r))
                .map(|r| r.n.clone())
                .collect(),
        );
        if !ids.is_empty() {
            self.say("коміти задач (об'єднання вікон виконання):");
            for n in &ids {
                let cell = self.commits_cell(
                    p.row(n).and_then(|r| r.commits.as_deref()).unwrap_or(""),
                    &c.checkout,
                )?;
                self.say(format!("  Task {n}: {cell}"));
            }
        }
        self.say("");
        self.say("## Rulings");
        self.say("");
        if p.rulings.is_empty() {
            self.say("None.");
        }
        for (i, r) in p.rulings.iter().enumerate() {
            self.say(format!("{}. Task {}: {}", i + 1, r.n, r.text));
        }
        self.say("");
        // Редизайн — не латка: архітектор бачить, де план не витримав.
        let redesigns: Vec<(&str, &L::Fix)> = p
            .rows
            .iter()
            .flat_map(|r| {
                r.fixes
                    .iter()
                    .filter(|f| f.kind == "redesign")
                    .map(move |f| (r.n.as_str(), f))
            })
            .collect();
        self.say("## Redesign rounds");
        self.say("");
        if redesigns.is_empty() {
            self.say("None.");
        }
        for (i, (n, f)) in redesigns.iter().enumerate() {
            self.say(format!(
                "{}. Task {n} round {}{}{}: {}",
                i + 1,
                f.round,
                f.approved
                    .as_ref()
                    .filter(|a| !a.is_empty())
                    .map(|a| format!(" (approved by {a})"))
                    .unwrap_or_default(),
                if f.source == "controller" {
                    " (controller finding)"
                } else {
                    ""
                },
                if f.note.is_empty() { "—" } else { &f.note }
            ));
        }
        self.say("");
        let forks = p
            .rows
            .iter()
            .filter(|r| r.state == "fork" || r.notes.iter().any(|n| has_word_fork(n)))
            .count();
        let head_now = try_git(&c.checkout, &["rev-parse", "HEAD"]).unwrap_or_default();
        self.say(format!(
            "report: готово: <PR>, HEAD {}, gates <ok|red: list>, {} розвилок (<K> за принципом), <M> відхилень",
            short(&head_now),
            p.rulings.len() + forks
        ));
        self.say(format!(
            "  ({} рішень + {forks} задач із розвилкою; заповни <PR>, gates, <K> за принципом і <M> відхилень)",
            p.rulings.len()
        ));
        self.next("pr-gate open -Title \"…\" -BodyFile <тіло PR із розділом Rulings>");
        Ok(())
    }

    fn task_id(n: Option<&String>, command: &str) -> R<String> {
        let Some(n) = n.filter(|n| !n.is_empty()) else {
            return Err(usage_err(format!(
                "{command}: вкажи номер задачі (3, 1c, 3.2)"
            )));
        };
        if !P::is_task_id(n) {
            return Err(usage_err(format!(
                "{command}: \"{n}\" не номер задачі (очікується 3, 1c, 5b, 3.2)"
            )));
        }
        Ok(n.clone())
    }

    fn looks_like_plan(s: &str, cwd: &str) -> bool {
        !s.is_empty()
            && !P::is_task_id(s)
            && (s.ends_with(".md")
                || s.contains('/')
                || s.contains('\\')
                || Path::new(&full_path(s, cwd)).exists())
    }

    fn command(&mut self, cwd: &str, pos: &[String], o: &Opts) -> R<()> {
        let cmd = pos.first().cloned().unwrap_or_default();
        let mut args: Vec<String> = pos.iter().skip(1).cloned().collect();
        if cmd == "init" {
            if args.len() > 1 {
                return Err(usage_err(format!("init: зайвий аргумент \"{}\"", args[1])));
            }
            return self.init(args.first().map_or("", String::as_str), cwd);
        }
        let arity = match cmd.as_str() {
            "brief" => 1,
            "status" => 0,
            "close" => 0,
            "dispatch" => 1,
            "review" => 1,
            "fix" => 1,
            "done" => 1,
            "ruling" => 2,
            _ => return Err(usage_err(format!("невідома підкоманда \"{cmd}\""))),
        };
        let mut plan_arg = String::new();
        if args.first().is_some_and(|a| Self::looks_like_plan(a, cwd)) {
            plan_arg = args.remove(0);
        }
        if args.len() > arity {
            return Err(usage_err(format!(
                "{cmd}: зайвий аргумент \"{}\"",
                args[arity]
            )));
        }
        let n = if arity > 0 {
            Self::task_id(args.first(), &cmd)?
        } else {
            String::new()
        };
        let c = self.context(&plan_arg, &cmd, cwd)?;
        match cmd.as_str() {
            "brief" => {
                self.write_brief(&c, &n)?;
                let nx = self.cmd(&c, &format!("dispatch {n} -Model <m> -Weight <w>"));
                self.next(nx);
                Ok(())
            }
            "status" => self.status(&c),
            "close" => self.close(&c),
            "dispatch" => self.dispatch(&c, &n, o),
            "review" => self.review(&c, &n),
            "fix" => self.fix(&c, &n, o),
            "done" => self.done(&c, &n, o),
            _ => self.ruling(&c, &n, args.get(1).map_or("", String::as_str)),
        }
    }
}

/// `(?<![A-Za-z0-9_])fork(?![A-Za-z0-9_])` без урахування регістру ASCII.
fn has_word_fork(s: &str) -> bool {
    let b = s.to_ascii_lowercase();
    let bytes = b.as_bytes();
    b.match_indices("fork").any(|(i, _)| {
        let pw = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        (i == 0 || !pw(bytes[i - 1])) && !bytes.get(i + 4).is_some_and(|c| pw(*c))
    })
}

/// Виконує підкоманду `sdd` у теці `cwd`.
pub fn run(cwd: &Path, positional: &[String], o: &Opts) -> Outcome {
    let mut s = S {
        out: Vec::new(),
        err: Vec::new(),
        legacy_noted: false,
        base_cache: None,
    };
    let cwd_s = cwd.to_string_lossy().into_owned();
    let r = s.command(&cwd_s, positional, o);
    Outcome {
        out: s.out,
        err: s.err,
        fail: r.err(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kb_rounds_half_away_from_zero_like_dotnet() {
        assert_eq!(kb(256.0), "0.3 КБ");
        assert_eq!(kb(1280.0), "1.3 КБ");
        assert_eq!(kb(0.0), "0.0 КБ");
    }

    #[test]
    fn paths_normalize_like_getfullpath() {
        assert_eq!(full_path(r"docs\..\a/b.md", r"C:\r"), r"C:\r\a\b.md");
        assert_eq!(rel_path(r"C:\r\x", r"C:\r\x\docs\p.md"), r"docs\p.md");
        assert_eq!(rel_path(r"C:\r\x", r"C:\r\y"), r"..\y");
        assert!(same_path(r"C:\R\X\", "c:/r/x"));
    }
}
