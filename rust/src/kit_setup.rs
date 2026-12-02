// `kit kit-setup` — перенос tools/commands/kit-setup.psm1. Разове підключення проєкту до процесу v8storagekit.
//
// Права НЕ автоматизуються (рішення власника 2026-11-23): команда НІКОЛИ не пише `.claude/settings.json` — лише
// звіт про відхилення від `templates/settings.json` (ADR-0017). Решту файлів (.gitignore, профіль,
// .worktreeinclude) вона лише доповнює; запис — один помічник `write_files` (перевірка можливості запису до першої
// заміни, тимчасовий файл поруч із ціллю, заміна перейменуванням). `-DryRun` друкує точний diff власним кодом.
//
// Відомі відмінності від PowerShell-версії: тексти системних помилок вводу-виводу; порядок сортування імен у
// `.claude/**` і `.agents/**` — простий порівняльний (без культури); кінці рядків JSON-виводу — LF (PowerShell
// на Windows писав CRLF); діалект регулярних виразів — Rust (ADR-0025 п. 3), lookaround розібрано вручну.

use crate::changelog::{self, Entry, Source};
use crate::git;
use crate::ojson::{self, J};
use crate::profile::{self, Profile};
use regex::Regex;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

pub const COMMAND: &str = "kit-setup";

const TEMPLATE_REL: &str = "templates/settings.json";
const PERM_LISTS: [&str; 3] = ["allow", "ask", "deny"];
const UNICA_RULE_PREFIX: &str = "mcp__plugin_unica_unica__";
const SETTINGS_FILE: &str = ".claude/settings.json";
const LOCAL_SETTINGS_FILE: &str = ".claude/settings.local.json";
const PROFILE_REL: &str = ".agents/kit.profile.json";
const LOCAL_PROFILE_REL: &str = ".agents/kit.profile.local.json";
const INCLUDE_FILE: &str = ".worktreeinclude";
const INCLUDE_LINES: [&str; 2] = [
    ".claude/settings.local.json",
    ".agents/kit.profile.local.json",
];
const SET_VERSION_NOTE: &str =
    "v8storagekit.version немає — запише `kit-setup -SetVersion` останнім комітом PR";
const DEFAULT_WORKTREES_ROOT: &str = ".worktrees";
const DEFAULT_PRIVATE_DIR: &str = ".agents/private";
const REVIEW_EXCLUDE_1C: [&str; 2] = ["**/ConfigDumpInfo.xml", "**/DumpFilesIndex.txt"];
const MAX_FILE: u64 = 512 * 1024;
const TEXT_EXT: [&str; 13] = [
    ".md", ".json", ".jsonc", ".txt", ".yml", ".yaml", ".toml", ".ps1", ".psm1", ".sh", ".py",
    ".mjs", ".js",
];

// Широкі правила старих налаштувань: не прибираємо — кажемо власнику, чим замінити.
const BROAD_OLD: [(&str, &str); 6] = [
    (
        "Bash(pr-gate:*)",
        "дозволяє й майбутні підкоманди pr-gate без рішення; заміни на Bash(pr-gate start:*), Bash(pr-gate cleanup:*), Bash(pr-gate scratch:*), Bash(pr-gate open:*), Bash(pr-gate ready:*), Bash(pr-gate land:*); прибери вручну (вузькі правила покривають безпечні кроки)",
    ),
    (
        "PowerShell(pr-gate:*)",
        "дозволяє й майбутні підкоманди pr-gate без рішення; заміни на PowerShell(pr-gate start:*), PowerShell(pr-gate cleanup:*), PowerShell(pr-gate scratch:*), PowerShell(pr-gate open:*), PowerShell(pr-gate ready:*), PowerShell(pr-gate land:*); прибери вручну (вузькі правила покривають безпечні кроки)",
    ),
    (
        "Bash(track:*)",
        "команди track більше немає (скіл v8storagekit:track кличе gh напряму); прибери правило вручну",
    ),
    (
        "PowerShell(track:*)",
        "команди track більше немає (скіл v8storagekit:track кличе gh напряму); прибери правило вручну",
    ),
    (
        "Bash(git branch:*)",
        "пропускає й git branch -D/-f, зокрема на storage/*; заміни на Bash(git branch --list:*), Bash(git branch --show-current); прибери вручну (вузькі правила покривають безпечні кроки)",
    ),
    (
        "PowerShell(git branch:*)",
        "пропускає й git branch -D/-f, зокрема на storage/*; прибери вручну. Вузької PowerShell-форми шаблон не має (читальні git-правила — лише Bash): після цього читання гілок інструментом PowerShell піде з питанням, а без питання — через Bash(git branch --list:*), Bash(git branch --show-current)",
    ),
];

pub fn usage() -> String {
    format!(
        "kit-setup [-DryRun] [-Json] [-NoPermissions] [-NoGitignore] [-NoProfile] [-NoWorktreeInclude]
kit-setup -SetVersion [-DryRun]

Разове підключення поточного репозиторію до процесу v8storagekit й оновлення після нової версії
плагіна. Ідемпотентно: другий запуск нічого не змінює.

  permissions  ЗВІТ (лише читання) про {SETTINGS_FILE} і {LOCAL_SETTINGS_FILE} відносно {TEMPLATE_REL}
               плагіна (правило в будь-якому з двох файлів не вважається відсутнім; звіт називає правила, знайдені
               лише в локальному). kit ці файли не пише НІКОЛИ (права не автоматизуються): показує, що додати чи прибрати, а правки —
               людина чи агент штатними засобами Claude Code, за згодою людини. Класи звіту:
                 - правила шаблону, яких немає в allow/ask/deny проєкту (allow Уніки — лише в
                   репозиторії 1С: v8storagekit.yaml чи v8project.yaml); підклас: у проєкті є ask/deny
                   на перший токен команди — такі правила allow додавати лише свідомо;
                 - точні застарілі імена Уніки в allow/ask (tools/assets/obsolete-names.json);
                 - старий шим hooks.SessionStart (pwsh -NoProfile -File .claude/hooks/session-start.ps1);
                 - широкі правила pr-gate:*, track:*, git branch:*;
                 - відсутні pr-gate open|ready|land (ADR-0017)
  gitignore    дописати .agents/out/, .agents/sdd/, <private.dir>/, .agents/briefs/,
               {LOCAL_PROFILE_REL}; у режимі worktree ще й <worktrees.root>/
  profile      створити {PROFILE_REL} зі знайденими значеннями й TODO-маркерами обов'язкових
               полів, лише якщо його немає; docs.specs/docs.plans без знайденої теки — без поля. Новий
               профіль — БЕЗ v8storagekit.version: її пише -SetVersion останнім комітом PR. Наявний профіль не
               змінюється: відсутню чи нижчу v8storagekit.version команда називає (оновлення — /v8storagekit:onboarding)
  worktreeinclude  лише в режимі worktree: дописати {inc} до
               {INCLUDE_FILE} (гітігноровані файли, що копіюються в кожен новий worktree)
  report       звіт підключення (лише читання; колишній kit-scan), після звіту про файли й permissions:
                 - Kit version: v8storagekit.version проєкту проти версії плагіна; коли проєкт відстав — чеклісти
                   CHANGELOG.md усіх версій після версії проєкту, найстаріша першою (рядки V1…Vn);
                 - Obsolete names: застарілі імена з tools/assets/obsolete-names.json (скіли, прибрані команди й
                   інструменти Уніки) у CLAUDE.md, AGENTS.md, .claude/, .agents/ (без вивід-тек і без private.dir
                   профілю), .gitignore, .gitattributes: файл:рядок, стара назва, заміна. Права в
                   .claude/settings*.json — лише у звіті permissions
  -DryRun      надрукувати точний diff кожного файла, нічого не писати
  -Json        вивести результат одним JSON-об'єктом (для агента): файли й звіт permissions
  -NoPermissions  без звіту про {SETTINGS_FILE} (і без розділу permissions у -Json)
  -SetVersion  окремий режим: v8storagekit.version у наявному {PROFILE_REL} = версія плагіна, решта
               профілю без змін; читає лише сам цей файл (не {LOCAL_PROFILE_REL} і не машинний шар).
               З ним — лише -DryRun. Профілю немає — код 1 (спершу kit-setup); профіль не JSON-об'єкт —
               код 3, не записано; v8storagekit.version новіша за плагін — код 1 (онови плагін)

Режим workspace.mode: з наявного профілю; інакше shared, якщо в корені є v8storagekit.yaml або будь-де
v8project.yaml, інакше worktree.
Вихід: 0 готово (або нічого міняти); 1 -SetVersion не виконано (профілю немає, v8storagekit.version новіша за
плагін, репозиторій самого плагіна); 2 помилка виклику; 3 не git-репозиторій, файл проєкту чи
плагіна (шаблон, застарілі імена) не читається або результат не розбирається (зокрема невалідний
{SETTINGS_FILE}: звіт не перевірено) — тоді не записано нічого.",
        inc = INCLUDE_LINES.join(", ")
    )
}

/// Збій команди: код виходу (1 — зупинка, 2 — помилка виклику, 3 — не перевірено) і текст причини.
#[derive(Debug)]
pub struct Fail {
    pub code: i32,
    pub message: String,
}

fn not_checked<T>(m: impl Into<String>) -> Result<T, Fail> {
    Err(Fail {
        code: 3,
        message: m.into(),
    })
}

fn refusal<T>(m: impl Into<String>) -> Result<T, Fail> {
    Err(Fail {
        code: 1,
        message: m.into(),
    })
}

#[derive(Debug, Default)]
pub struct Args {
    pub positional: Vec<String>,
    pub dry: bool,
    pub json: bool,
    pub no_permissions: bool,
    pub no_gitignore: bool,
    pub no_profile: bool,
    pub no_worktree_include: bool,
    pub set_version: bool,
}

// ---------- допоміжне ----------

fn read_setup_text(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    Some(String::from_utf8_lossy(body).into_owned())
}

fn newline_of(text: Option<&str>) -> &'static str {
    match text {
        Some(t) if t.contains("\r\n") => "\r\n",
        _ => "\n",
    }
}

/// Рядки тексту без кінцевого порожнього.
fn text_lines(text: Option<&str>) -> Vec<String> {
    let Some(t) = text.filter(|t| !t.is_empty()) else {
        return Vec::new();
    };
    let mut l: Vec<String> = t
        .split('\n')
        .map(|s| s.strip_suffix('\r').unwrap_or(s).to_string())
        .collect();
    if l.last().is_some_and(|s| s.is_empty()) {
        l.pop();
    }
    l
}

/// Дописує блок із коментарем у кінець тексту, зберігаючи його кінці рядків.
fn add_lines(before: Option<&str>, lines: &[String], comment: &str) -> String {
    let nl = newline_of(before);
    let head = match before {
        None => String::new(),
        Some(b) if b.is_empty() || b.ends_with('\n') => b.to_string(),
        Some(b) => format!("{b}{nl}"),
    };
    format!("{head}# {comment}{nl}{}{nl}", lines.join(nl))
}

/// Текст JSON-файла kit-setup: LF, кінцевий перевід рядка; кінці рядків наявного файла (CRLF) зберігаються.
fn json_text(data: &J, before: Option<&str>) -> String {
    let text = format!("{}\n", ojson::to_text(data));
    if newline_of(before) == "\r\n" {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

fn parse_setup_json(text: &str) -> Result<J, String> {
    changelog::parse_json_file_text(text)
}

// ---------- diff ----------

/// Unified diff власним кодом: спільні початок і кінець відкидаються, середина — LCS; контекст 3 рядки.
fn unified_diff(rel: &str, before: Option<&str>, after: &str) -> String {
    let a = text_lines(before);
    let b = text_lines(Some(after));
    let mut p = 0;
    while p < a.len() && p < b.len() && a[p] == b[p] {
        p += 1;
    }
    let mut s = 0;
    while s < a.len() - p && s < b.len() - p && a[a.len() - 1 - s] == b[b.len() - 1 - s] {
        s += 1;
    }
    let n = a.len() - p - s;
    let m = b.len() - p - s;
    let mut lcs = vec![vec![0i32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[p + i] == b[p + j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut ops: Vec<(char, &str)> = Vec::new();
    for l in a.iter().take(p) {
        ops.push((' ', l));
    }
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && a[p + i] == b[p + j] {
            ops.push((' ', &a[p + i]));
            i += 1;
            j += 1;
        } else if j < m && (i >= n || lcs[i][j + 1] >= lcs[i + 1][j]) {
            ops.push(('+', &b[p + j]));
            j += 1;
        } else {
            ops.push(('-', &a[p + i]));
            i += 1;
        }
    }
    for k in 0..s {
        ops.push((' ', &a[a.len() - s + k]));
    }
    let changed: Vec<usize> = (0..ops.len()).filter(|&k| ops[k].0 != ' ').collect();
    if changed.is_empty() {
        return String::new();
    }
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &c in &changed {
        let st = c.saturating_sub(3);
        let en = (ops.len() - 1).min(c + 3);
        match ranges.last_mut() {
            Some(last) if st <= last.1 + 1 => last.1 = en,
            _ => ranges.push((st, en)),
        }
    }
    let mut out: Vec<String> = vec![
        format!(
            "--- {}",
            if before.is_none() {
                "/dev/null".to_string()
            } else {
                format!("a/{rel}")
            }
        ),
        format!("+++ b/{rel}"),
    ];
    for (r0, r1) in ranges {
        let old_before = ops[..r0].iter().filter(|o| o.0 != '+').count();
        let new_before = ops[..r0].iter().filter(|o| o.0 != '-').count();
        let old_len = ops[r0..=r1].iter().filter(|o| o.0 != '+').count();
        let new_len = ops[r0..=r1].iter().filter(|o| o.0 != '-').count();
        let old_start = old_before + usize::from(old_len > 0);
        let new_start = new_before + usize::from(new_len > 0);
        out.push(format!(
            "@@ -{old_start},{old_len} +{new_start},{new_len} @@"
        ));
        for o in &ops[r0..=r1] {
            out.push(format!("{}{}", o.0, o.1));
        }
    }
    out.join("\n")
}

// ---------- факти про проєкт ----------

struct Ctx {
    root: PathBuf,
    plugin_root: PathBuf,
    profile: Option<Profile>,
}

fn truthy(v: &serde_json::Value) -> bool {
    use serde_json::Value as V;
    match v {
        V::Null => false,
        V::Bool(b) => *b,
        V::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        V::String(s) => !s.is_empty(),
        V::Array(a) => !a.is_empty(),
        V::Object(o) => !o.is_empty(),
    }
}

impl Ctx {
    fn field_text(&self, path: &str) -> Option<String> {
        let v = self.profile.as_ref()?.value(path)?;
        truthy(v).then(|| profile::ps_string(v))
    }

    fn is_1c(&self) -> bool {
        if self.root.join("v8storagekit.yaml").is_file() {
            return true;
        }
        let Ok(out) = git::run(
            &self.root,
            &[
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "--",
                "*v8project.yaml",
            ],
            None,
            true,
        ) else {
            return false;
        };
        if out.code != 0 {
            return false;
        }
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|l| l.replace('\\', "/").rsplit('/').next() == Some("v8project.yaml"))
    }

    /// Режим робочої копії: з наявного профілю, інакше з факту (shared у 1С-репо з базою агента).
    fn mode(&self) -> String {
        if let Some(v) = self
            .profile
            .as_ref()
            .and_then(|p| p.value("workspace.mode"))
            && let Some(s) = v.as_str()
            && (s.eq_ignore_ascii_case("shared") || s.eq_ignore_ascii_case("worktree"))
        {
            return s.to_string();
        }
        if self.is_1c() { "shared" } else { "worktree" }.to_string()
    }

    fn default_branch(&self) -> Option<String> {
        let g = |args: &[&str]| -> Option<String> {
            let o = git::run(&self.root, args, None, true).ok()?;
            if o.code != 0 {
                return None;
            }
            let t = String::from_utf8_lossy(&o.stdout).into_owned();
            (!t.trim().is_empty()).then_some(t)
        };
        if let Some(t) = g(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]) {
            let first = t.lines().next().unwrap_or("").trim().to_string();
            if !first.is_empty() {
                return Some(first.strip_prefix("origin/").unwrap_or(&first).to_string());
            }
        }
        for b in ["main", "master"] {
            if g(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{b}"),
            ])
            .is_some()
            {
                return Some(b.to_string());
            }
        }
        None
    }

    fn is_plugin_repo(&self) -> bool {
        changelog::is_plugin_repo(&self.root, &self.plugin_root)
    }

    fn inside_field(&self, field: &str, default: &str) -> String {
        self.field_text(field)
            .and_then(|v| resolve_inside(&v))
            .unwrap_or_else(|| default.to_string())
    }
}

/// Відносний шлях усередині головного checkout: без '..', не абсолютний (`Resolve-KitInsidePath`).
fn resolve_inside(value: &str) -> Option<String> {
    let mut clean = value.trim().replace('\\', "/");
    while clean.ends_with('/') {
        clean.pop();
    }
    if let Some(r) = clean.strip_prefix("./") {
        clean = r.to_string();
    }
    let b = clean.as_bytes();
    let rooted =
        clean.starts_with('/') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':');
    if clean.is_empty()
        || rooted
        || clean
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == "..")
    {
        return None;
    }
    Some(clean)
}

// ---------- правила дозволів ----------

fn has_rule(list: &[String], rule: &str) -> bool {
    list.iter().any(|x| x == rule)
}

/// Перший токен команди правила оболонки (D13). None — не правило оболонки (MCP тощо).
fn shell_token(rule: &str) -> Option<String> {
    let lower = rule.to_lowercase();
    let t = lower.trim_start();
    let is_shell = ["bash", "powershell"].iter().any(|p| {
        t.strip_prefix(p)
            .is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
    });
    if !is_shell {
        return None;
    }
    let prefix = ["bash(", "powershell("]
        .iter()
        .find(|p| lower.starts_with(**p))
        .map(|p| p.len());
    let Some(plen) = prefix.filter(|_| rule.ends_with(')')) else {
        return Some("*".to_string());
    };
    if rule.len() < plen + 1 {
        return Some("*".to_string());
    }
    let body = rule[plen..rule.len() - 1].trim();
    let tok: String = body
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != ':')
        .collect();
    Some(if tok.is_empty() { "*".to_string() } else { tok })
}

/// Чи зачіпає правило шаблону `rule` якесь правило `by` — вхідних ask і deny проєкту (D13). Повертає ключ групи.
fn allow_block(rule: &str, by: &[String]) -> Option<String> {
    let t = shell_token(rule);
    for c in by {
        let Some(t) = &t else {
            if c == rule {
                return Some(rule.to_string());
            }
            continue;
        };
        let Some(s) = shell_token(c) else { continue };
        if t.contains('*') {
            return Some(t.clone());
        }
        match s.find('*') {
            Some(star) => {
                if t.to_lowercase().starts_with(&s[..star].to_lowercase()) {
                    return Some(t.clone());
                }
            }
            None => {
                if t.to_lowercase() == s.to_lowercase() {
                    return Some(t.clone());
                }
            }
        }
    }
    None
}

fn template_rules(ctx: &Ctx, is_1c: bool) -> Result<[Vec<String>; 3], Fail> {
    let path = ctx.plugin_root.join("templates").join("settings.json");
    let shown = path.display().to_string().replace('/', "\\");
    let Some(text) = read_setup_text(&path) else {
        return not_checked(format!("немає шаблону дозволів {shown}"));
    };
    let t = match parse_setup_json(&text) {
        Ok(t) => t,
        Err(e) => return not_checked(format!("не читається шаблон {shown}: {e}")),
    };
    let perm = match t.get("permissions") {
        Some(p) if p.is_obj() => p,
        _ => return not_checked(format!("шаблон {shown}: permissions — не об'єкт")),
    };
    let mut rules: [Vec<String>; 3] = Default::default();
    for (i, l) in PERM_LISTS.iter().enumerate() {
        let Some(J::Arr(a)) = perm.get(l) else {
            return not_checked(format!("шаблон {shown}: permissions.{l} — не масив"));
        };
        rules[i] = a.iter().map(j_text).collect();
    }
    if !is_1c {
        rules[0].retain(|r| !r.starts_with(UNICA_RULE_PREFIX));
    }
    Ok(rules)
}

fn j_text(j: &J) -> String {
    match j {
        J::Str(s) | J::Num(s) => s.clone(),
        J::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        _ => String::new(),
    }
}

struct PermFile {
    absent: bool,
    data: J,
    lists: [Vec<String>; 3],
}

fn read_perm_file(root: &Path, rel: &str) -> Result<PermFile, String> {
    let before = read_setup_text(&root.join(rel));
    let absent = before.is_none();
    let mut data = J::Obj(Vec::new());
    if let Some(b) = &before {
        data = parse_setup_json(b)
            .map_err(|e| format!("звіт дозволів не перевірено: не читається {rel}: {e}"))?;
        if !data.is_obj() {
            return Err(format!(
                "звіт дозволів не перевірено: {rel} — не JSON-об'єкт"
            ));
        }
    }
    let perm = match data.get("permissions") {
        None | Some(J::Null) => None,
        Some(p) if p.is_obj() => Some(p),
        Some(_) => {
            return Err(format!(
                "звіт дозволів не перевірено: {rel}: permissions — не об'єкт"
            ));
        }
    };
    let mut lists: [Vec<String>; 3] = Default::default();
    for (i, l) in PERM_LISTS.iter().enumerate() {
        match perm.and_then(|p| p.get(l)) {
            None | Some(J::Null) => {}
            Some(J::Arr(a)) => {
                lists[i] = a
                    .iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            }
            Some(_) => {
                return Err(format!(
                    "звіт дозволів не перевірено: {rel}: permissions.{l} — не масив"
                ));
            }
        }
    }
    Ok(PermFile {
        absent,
        data,
        lists,
    })
}

struct Report {
    absent: bool,
    missing: [Vec<String>; 3],
    held: Vec<(String, Vec<String>)>,
    pr_gate: Vec<String>,
    obsolete_allow: Vec<String>,
    obsolete_ask: Vec<String>,
    shim: Vec<String>,
    broad: Vec<(String, String)>,
    in_local: [Vec<String>; 3],
}

impl Report {
    fn clean(&self) -> bool {
        self.missing.iter().all(Vec::is_empty)
            && self.held.is_empty()
            && self.pr_gate.is_empty()
            && self.obsolete_allow.is_empty()
            && self.obsolete_ask.is_empty()
            && self.shim.is_empty()
            && self.broad.is_empty()
    }
}

fn shim_regex() -> Regex {
    let dir = r"(?:CLAUDE_PROJECT_DIR|\{CLAUDE_PROJECT_DIR\})";
    let tail = r"\.claude[/\\]hooks[/\\]session-start\.ps1";
    let pre = format!(r"(?:\.[/\\]|\${dir}[/\\])?");
    let a = format!(r#"(?:{pre}{tail}|"{pre}{tail}"|'{pre}{tail}')"#);
    let b = format!(r#""\${dir}"[/\\]{tail}"#);
    Regex::new(&format!(r"\Apwsh -NoProfile -File (?:{a}|{b})\z")).expect("regex")
}

fn permission_report(ctx: &Ctx, is_1c: bool) -> Result<Report, Fail> {
    let main = read_perm_file(&ctx.root, SETTINGS_FILE).or_else(not_checked)?;
    let local = read_perm_file(&ctx.root, LOCAL_SETTINGS_FILE).or_else(not_checked)?;
    let cur: Vec<Vec<String>> = (0..3)
        .map(|i| [main.lists[i].clone(), local.lists[i].clone()].concat())
        .collect();
    let stricter: Vec<String> = [cur[1].clone(), cur[2].clone()].concat();
    let tpl = template_rules(ctx, is_1c)?;
    let names = changelog::obsolete_names(&ctx.plugin_root).or_else(not_checked)?;
    let pr_gate_rx =
        Regex::new(r"^(?:Bash|PowerShell)\(pr-gate (?:open|ready|land):").expect("regex");

    let mut missing: [Vec<String>; 3] = Default::default();
    let mut in_local: [Vec<String>; 3] = Default::default();
    let mut held: Vec<(String, Vec<String>)> = Vec::new();
    let mut pr_gate = Vec::new();
    for l in 0..3 {
        for r in &tpl[l] {
            if has_rule(&cur[l], r) {
                if !has_rule(&main.lists[l], r) {
                    in_local[l].push(r.clone());
                }
                continue;
            }
            if l == 0 {
                if let Some(key) = allow_block(r, &stricter) {
                    match held.iter_mut().find(|(k, _)| *k == key) {
                        Some(e) => e.1.push(r.clone()),
                        None => held.push((key, vec![r.clone()])),
                    }
                    continue;
                }
                if pr_gate_rx.is_match(r) {
                    pr_gate.push(r.clone());
                    continue;
                }
            }
            missing[l].push(r.clone());
        }
    }
    let obsolete = |l: usize| -> Vec<String> {
        cur[l]
            .iter()
            .filter(|x| names.unica_tools.contains(x))
            .cloned()
            .collect()
    };
    let mut shim = Vec::new();
    let rx = shim_regex();
    if let Some(J::Arr(groups)) = main.data.get("hooks").and_then(|h| h.get("SessionStart")) {
        for g in groups {
            if let Some(J::Arr(inner)) = g.get("hooks") {
                for h in inner {
                    if let Some(J::Str(c)) = h.get("command")
                        && rx.is_match(c.trim())
                    {
                        shim.push(c.trim().to_string());
                    }
                }
            }
        }
    }
    let broad = BROAD_OLD
        .iter()
        .filter(|(k, _)| cur[0].iter().any(|x| x.to_lowercase() == k.to_lowercase()))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    Ok(Report {
        absent: main.absent,
        missing,
        held,
        pr_gate,
        obsolete_allow: obsolete(0),
        obsolete_ask: obsolete(1),
        shim,
        broad,
        in_local,
    })
}

fn format_report(r: &Report) -> Vec<String> {
    let mut out = vec![format!(
        "  {SETTINGS_FILE} — звіт про відхилення від {TEMPLATE_REL}; kit цього файла не змінює (правки — людина чи агент штатними засобами Claude Code, за згодою людини){}",
        if r.absent {
            "; файла немає"
        } else {
            ""
        }
    )];
    for (i, l) in PERM_LISTS.iter().enumerate() {
        if !r.in_local[i].is_empty() {
            out.push(format!(
                "    у {LOCAL_SETTINGS_FILE} (не в спільному файлі) є правила шаблону з {l} ({}): {}",
                r.in_local[i].len(),
                r.in_local[i].join(", ")
            ));
        }
    }
    if r.clean() {
        out.push("    відхилень від шаблону немає".to_string());
        return out;
    }
    for (i, l) in PERM_LISTS.iter().enumerate() {
        if !r.missing[i].is_empty() {
            out.push(format!(
                "    немає в {l} проєкту, є в шаблоні ({}): {}",
                r.missing[i].len(),
                r.missing[i].join(", ")
            ));
        }
    }
    for (k, v) in &r.held {
        out.push(format!(
            "    у проєкті є ask/deny на `{k}` — {} правил шаблону для allow не пропонуються автоматично (додавати лише свідомо): {}",
            v.len(),
            v.join(", ")
        ));
    }
    if !r.pr_gate.is_empty() {
        out.push(format!(
            "    правила pr-gate open|ready|land (ADR-0017) відсутні в allow: {}",
            r.pr_gate.join(", ")
        ));
    }
    for (l, list) in [("allow", &r.obsolete_allow), ("ask", &r.obsolete_ask)] {
        if !list.is_empty() {
            out.push(format!(
                "    застарілі імена Уніки в {l}: {} — прибрати (інструмента вже немає)",
                list.join(", ")
            ));
        }
    }
    if !r.shim.is_empty() {
        out.push(format!(
            "    старий шим у hooks.SessionStart ({}): {} — прибрати (хук поставляє плагін; файл шима прибрати з git окремо)",
            r.shim.len(),
            r.shim.join("; ")
        ));
    }
    for (k, v) in &r.broad {
        out.push(format!("    власнику: {k} ширше за потрібне — {v}"));
    }
    out
}

fn strs(v: &[String]) -> J {
    J::strs(v.iter().cloned())
}

fn report_json(r: &Report) -> J {
    let lists = |a: &[Vec<String>; 3]| {
        J::Obj(
            PERM_LISTS
                .iter()
                .enumerate()
                .map(|(i, l)| (l.to_string(), strs(&a[i])))
                .collect(),
        )
    };
    J::obj(vec![
        ("file", J::str(SETTINGS_FILE)),
        ("absent", J::Bool(r.absent)),
        ("clean", J::Bool(r.clean())),
        ("missing", lists(&r.missing)),
        (
            "heldByAskDeny",
            J::Obj(r.held.iter().map(|(k, v)| (k.clone(), strs(v))).collect()),
        ),
        ("prGate", strs(&r.pr_gate)),
        (
            "obsolete",
            J::obj(vec![
                ("allow", strs(&r.obsolete_allow)),
                ("ask", strs(&r.obsolete_ask)),
            ]),
        ),
        ("foundOnlyInLocal", lists(&r.in_local)),
        ("shim", strs(&r.shim)),
        (
            "broad",
            J::Obj(
                r.broad
                    .iter()
                    .map(|(k, v)| (k.clone(), J::str(v.clone())))
                    .collect(),
            ),
        ),
    ])
}

// ---------- плани файлів ----------

struct Plan {
    path: PathBuf,
    rel: String,
    before: Option<String>,
    after: Option<String>,
    note: String,
    json: bool,
}

impl Plan {
    fn changed(&self) -> bool {
        self.before != self.after
    }
}

fn gitignore_plan(ctx: &Ctx, mode: &str) -> Plan {
    let path = ctx.root.join(".gitignore");
    let before = read_setup_text(&path);
    let have: std::collections::HashSet<String> = text_lines(before.as_deref())
        .iter()
        .map(|l| l.trim().trim_start_matches('/').to_string())
        .collect();
    let private = ctx.inside_field("private.dir", DEFAULT_PRIVATE_DIR);
    let wt_root = ctx.inside_field("worktrees.root", DEFAULT_WORKTREES_ROOT);
    let mut wanted: Vec<String> = vec![
        ".agents/out/".to_string(),
        ".agents/sdd/".to_string(),
        format!("{private}/"),
        ".agents/briefs/".to_string(),
        LOCAL_PROFILE_REL.to_string(),
    ];
    if mode.eq_ignore_ascii_case("worktree") {
        wanted.push(format!("{wt_root}/"));
    }
    let added: Vec<String> = wanted
        .into_iter()
        .filter(|w| !have.contains(w) && !have.contains(w.trim_end_matches('/')))
        .collect();
    if added.is_empty() {
        return Plan {
            path,
            rel: ".gitignore".to_string(),
            after: before.clone(),
            before,
            note: "уже ігнорується".to_string(),
            json: false,
        };
    }
    Plan {
        path,
        rel: ".gitignore".to_string(),
        after: Some(add_lines(before.as_deref(), &added, "v8storagekit: процес")),
        before,
        note: format!("+{} рядків", added.len()),
        json: false,
    }
}

fn worktree_include_plan(ctx: &Ctx, mode: &str) -> Plan {
    let path = ctx.root.join(INCLUDE_FILE);
    let before = read_setup_text(&path);
    let mk = |after: Option<String>, note: String, before: Option<String>| Plan {
        path: path.clone(),
        rel: INCLUDE_FILE.to_string(),
        before,
        after,
        note,
        json: false,
    };
    if !mode.eq_ignore_ascii_case("worktree") {
        return mk(
            before.clone(),
            "не потрібен у режимі shared".to_string(),
            before,
        );
    }
    let have: std::collections::HashSet<String> = text_lines(before.as_deref())
        .iter()
        .map(|l| l.trim().trim_start_matches('/').to_string())
        .collect();
    let added: Vec<String> = INCLUDE_LINES
        .iter()
        .filter(|l| !have.contains(**l))
        .map(|l| l.to_string())
        .collect();
    if added.is_empty() {
        return mk(
            before.clone(),
            "уже містить локальні файли".to_string(),
            before,
        );
    }
    let after = add_lines(
        before.as_deref(),
        &added,
        "v8storagekit: гітігноровані файли, що копіюються в кожен новий worktree",
    );
    mk(Some(after), format!("+{} рядків", added.len()), before)
}

fn dir_exists(root: &Path, rel: &str) -> bool {
    root.join(rel).is_dir()
}

fn file_exists(root: &Path, rel: &str) -> bool {
    root.join(rel).is_file()
}

/// Каркас профілю: лише знайдені значення, решта — явні TODO. Повертає текст і поля TODO.
fn profile_skeleton(ctx: &Ctx, mode: &str) -> (String, Vec<String>) {
    let base = ctx.default_branch();
    let mut prof: Vec<(String, J)> = vec![
        (
            "pr".to_string(),
            J::obj(vec![
                (
                    "base",
                    J::str(base.unwrap_or_else(|| "TODO: головна гілка".to_string())),
                ),
                ("mergeMethod", J::str("TODO: squash або merge")),
            ]),
        ),
        (
            "workspace".to_string(),
            J::obj(vec![("mode", J::str(mode))]),
        ),
    ];
    let mut docs: Vec<(&str, J)> = Vec::new();
    for kind in ["specs", "plans"] {
        let found = [format!("docs/superpowers/{kind}"), format!("docs/{kind}")]
            .into_iter()
            .find(|c| dir_exists(&ctx.root, c));
        if let Some(f) = found {
            docs.push((kind, J::str(f)));
        }
    }
    let has_docs = dir_exists(&ctx.root, "docs");
    if has_docs {
        docs.push(("docs", J::str("docs")));
    }
    if !docs.is_empty() {
        prof.push(("docs".to_string(), J::obj(docs)));
    }
    let mut corpus: Vec<String> = ["AGENTS.md", "CLAUDE.md", "README.md"]
        .iter()
        .filter(|f| file_exists(&ctx.root, f))
        .map(|f| f.to_string())
        .collect();
    if has_docs {
        corpus.push("docs/**/*.md".to_string());
    }
    for d in [".agents/skills", ".claude/skills"] {
        if dir_exists(&ctx.root, d) {
            corpus.push(format!("{d}/*/SKILL.md"));
        }
    }
    if !corpus.is_empty() {
        prof.push((
            "research".to_string(),
            J::obj(vec![("corpus", strs(&corpus))]),
        ));
    }
    if ctx.is_1c() {
        prof.push((
            "review".to_string(),
            J::obj(vec![("exclude", J::strs(REVIEW_EXCLUDE_1C))]),
        ));
    }
    let data = J::Obj(prof);
    let mut todo = Vec::new();
    todo_fields(&data, "", &mut todo);
    (json_text(&data, None), todo)
}

/// Поля профілю зі значенням «TODO…»: шляхи через крапку.
fn todo_fields(v: &J, path: &str, out: &mut Vec<String>) {
    match v {
        J::Str(s) => {
            let rx = Regex::new(r"^TODO\b").expect("regex");
            if rx.is_match(s) {
                out.push(path.to_string());
            }
        }
        J::Obj(p) => {
            for (k, x) in p {
                let np = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                todo_fields(x, &np, out);
            }
        }
        _ => {}
    }
}

fn cmp_err<T>(r: Result<T, String>) -> Result<T, Fail> {
    r.map_err(|m| Fail {
        code: 1,
        message: m,
    })
}

/// Примітка про версію наявного профілю: команда його не міняє.
fn version_note(ctx: &Ctx, plugin: &str) -> Result<String, Fail> {
    if ctx.is_plugin_repo() {
        return Ok(String::new());
    }
    let p = changelog::project_version(&ctx.root);
    match p.source {
        Source::Invalid => return Ok(format!("; {}", p.error.unwrap_or_default())),
        Source::Default => return Ok(format!("; {SET_VERSION_NOTE}")),
        _ => {}
    }
    let Some(v) = p.version else {
        return Ok(String::new());
    };
    if cmp_err(changelog::compare(&v, plugin))? != Ordering::Less {
        return Ok(String::new());
    }
    Ok(format!(
        "; v8storagekit.version {v} < плагін {plugin} — оновлення: /v8storagekit:onboarding (kit-setup -DryRun покаже кроки)"
    ))
}

fn profile_plan(ctx: &Ctx, mode: &str, plugin: &str) -> Result<Plan, Fail> {
    let path = ctx.root.join(PROFILE_REL);
    let before = read_setup_text(&path);
    if before.is_some() {
        return Ok(Plan {
            path,
            rel: PROFILE_REL.to_string(),
            after: before.clone(),
            before,
            note: format!("уже є, не змінено{}", version_note(ctx, plugin)?),
            json: false,
        });
    }
    let (text, todo) = profile_skeleton(ctx, mode);
    let version = if ctx.is_plugin_repo() {
        String::new()
    } else {
        format!("; {SET_VERSION_NOTE}")
    };
    Ok(Plan {
        path,
        rel: PROFILE_REL.to_string(),
        before: None,
        after: Some(text),
        note: format!(
            "створено каркас — заповни {} TODO-полів: {}{version}",
            todo.len(),
            todo.join(", ")
        ),
        json: true,
    })
}

// ---------- запис ----------

static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn tmp_token() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{nanos:x}{:x}{seq:x}", std::process::id())
}

/// Єдиний запис файлів kit-setup (D13). Етапи — від дешевого до незворотного: розбір JSON з пам'яті; перевірка
/// запису в кожну наявну ціль; тимчасові файли поруч із цілями; заміна перейменуванням. Збій на етапах 1–3 —
/// жодну ціль не змінено; збій на етапі 4 називає записані й незаписані файли. Будь-який збій — «не перевірено».
fn write_files(plans: &[&Plan]) -> Result<(), Fail> {
    use std::os::windows::fs::OpenOptionsExt;
    for p in plans {
        if p.json
            && let Some(after) = &p.after
            && let Err(e) = parse_setup_json(after)
        {
            return not_checked(format!(
                "{}: результат не розбирається як JSON — не записано нічого: {e}",
                p.rel
            ));
        }
    }
    for p in plans {
        if !p.path.is_file() {
            continue;
        }
        if let Err(e) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&p.path)
        {
            return not_checked(format!(
                "{} недоступний для запису — не записано нічого: {e}",
                p.rel
            ));
        }
    }
    let mut staged: Vec<(PathBuf, PathBuf, String)> = Vec::new();
    let mut made_dirs: Vec<PathBuf> = Vec::new();
    let mut done: Vec<String> = Vec::new();
    let result = (|| -> Result<(), Fail> {
        for p in plans {
            let dir = p.path.parent().unwrap_or(Path::new(".")).to_path_buf();
            let mut stage = || -> std::io::Result<()> {
                let mut d = Some(dir.as_path());
                while let Some(x) = d {
                    if x.is_dir() || x.as_os_str().is_empty() {
                        break;
                    }
                    made_dirs.push(x.to_path_buf());
                    d = x.parent();
                }
                std::fs::create_dir_all(&dir)?;
                let leaf = p
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file");
                let tmp = dir.join(format!(".{leaf}.kit-setup-{}.tmp", tmp_token()));
                staged.push((tmp.clone(), p.path.clone(), p.rel.clone()));
                std::fs::write(&tmp, p.after.as_deref().unwrap_or("").as_bytes())
            };
            if let Err(e) = stage() {
                return not_checked(format!(
                    "{}: тимчасовий файл не записано — не записано нічого: {e}",
                    p.rel
                ));
            }
        }
        for i in 0..staged.len() {
            let (tmp, target, rel) = &staged[i];
            if let Err(e) = std::fs::rename(tmp, target) {
                let rest: Vec<&str> = staged[i..].iter().map(|s| s.2.as_str()).collect();
                let written = if done.is_empty() {
                    "нічого".to_string()
                } else {
                    done.join(", ")
                };
                let why = e.to_string();
                let why = why.trim_end_matches(['.', ' ']);
                let tail = if target.is_dir() {
                    format!("{rel} — це тека: прибери її вручну, потім повтори kit-setup")
                } else {
                    "повторний kit-setup допише решту".to_string()
                };
                return not_checked(format!(
                    "запис перервано на {rel}: {why}. Уже записано: {written}; не записано: {}. {tail}",
                    rest.join(", ")
                ));
            }
            done.push(rel.clone());
        }
        Ok(())
    })();
    for (tmp, _, _) in &staged {
        if tmp.exists() {
            let _ = std::fs::remove_file(tmp);
        }
    }
    if result.is_err() {
        for d in &made_dirs {
            if d.is_dir() && std::fs::read_dir(d).is_ok_and(|mut r| r.next().is_none()) {
                let _ = std::fs::remove_dir(d);
            }
        }
    }
    result
}

// ---------- -SetVersion ----------

fn set_version(ctx: &Ctx, dry: bool) -> Result<Vec<String>, Fail> {
    let rel = PROFILE_REL;
    if ctx.is_plugin_repo() {
        return refusal(format!(
            "це сам репозиторій плагіна — версії проєкту немає, {rel} не змінено"
        ));
    }
    let path = ctx.root.join(rel);
    let Some(before) = read_setup_text(&path) else {
        return refusal(format!(
            "{rel} немає — спершу kit-setup (створить профіль), v8storagekit.version — останнім комітом PR"
        ));
    };
    let data = match parse_setup_json(&before) {
        Ok(d) => d,
        Err(e) => {
            return not_checked(format!(
                "{rel} не розбирається як JSON — не записано нічого: {e}"
            ));
        }
    };
    let J::Obj(mut pairs) = data else {
        return not_checked(format!("{rel} не JSON-об'єкт — не записано нічого"));
    };
    let ns = pairs
        .iter()
        .position(|(k, _)| k.eq_ignore_ascii_case("v8storagekit"));
    if let Some(i) = ns
        && !pairs[i].1.is_obj()
    {
        return not_checked(format!(
            "{rel}: поле v8storagekit не об'єкт — не записано нічого"
        ));
    }
    let info = changelog::plugin_info(&ctx.plugin_root).or_else(not_checked)?;
    let plugin = info.version;
    let cur = changelog::project_version(&ctx.root);
    let old = if cur.source == Source::Profile {
        cur.version
    } else {
        None
    };
    let own_set = ns.is_some_and(|i| match &pairs[i].1 {
        J::Obj(p) => p.iter().any(|(k, _)| k.eq_ignore_ascii_case("version")),
        _ => false,
    });
    if own_set && old.as_deref() == Some(plugin.as_str()) {
        return Ok(vec![format!(
            "kit-setup -SetVersion: {rel}: v8storagekit.version уже {plugin} (плагін {plugin}) — нічого міняти"
        )]);
    }
    if let Some(o) = &old
        && changelog::is_semver(o)
        && cmp_err(changelog::compare(o, &plugin))? == Ordering::Greater
    {
        return refusal(format!(
            "{rel}: версія проєкту {o} новіша за плагін {plugin} — не понижую; онови плагін (claude plugin update v8storagekit)"
        ));
    }
    if let Some(i) = ns {
        if let J::Obj(inner) = &mut pairs[i].1 {
            match inner
                .iter_mut()
                .find(|(k, _)| k.eq_ignore_ascii_case("version"))
            {
                Some(slot) => slot.1 = J::str(plugin.clone()),
                None => inner.push(("version".to_string(), J::str(plugin.clone()))),
            }
        }
    } else {
        // Секція v8storagekit — після kit (чи першою), решта ключів — у тому самому порядку з тими самими значеннями.
        let section = || {
            (
                "v8storagekit".to_string(),
                J::obj(vec![("version", J::str(plugin.clone()))]),
            )
        };
        let mut new: Vec<(String, J)> = Vec::new();
        let mut placed = false;
        for (k, v) in pairs.iter().cloned() {
            let is_kit = k.eq_ignore_ascii_case("kit");
            new.push((k, v));
            if !placed && is_kit {
                new.push(section());
                placed = true;
            }
        }
        if !placed {
            new.insert(0, section());
        }
        pairs = new;
    }
    let after = json_text(&J::Obj(pairs), Some(&before));
    let plan = Plan {
        path,
        rel: rel.to_string(),
        before: Some(before.clone()),
        after: Some(after.clone()),
        note: String::new(),
        json: true,
    };
    let mut out = Vec::new();
    if dry {
        out.push(unified_diff(rel, Some(&before), &after));
    } else {
        write_files(&[&plan])?;
    }
    let was = old.unwrap_or_else(|| "немає".to_string());
    out.push(format!(
        "kit-setup -SetVersion{}: {rel}: v8storagekit.version {was} → {plugin} (плагін {plugin}); kit.version не змінено; решта профілю без змін",
        if dry { " -DryRun (нічого не записано)" } else { "" }
    ));
    Ok(out)
}

// ---------- звіт підключення: версія й застарілі імена ----------

struct VerEntry {
    version: String,
    date: String,
    changes: Vec<String>,
    steps: Vec<String>,
    no_action: bool,
}

struct ConnVersion {
    status: &'static str,
    plugin: String,
    project: Option<String>,
    source: Option<String>,
    versions: Vec<VerEntry>,
    steps: usize,
    note: Option<String>,
    has_profile: Option<bool>,
}

impl ConnVersion {
    fn new(status: &'static str, plugin: &str) -> ConnVersion {
        ConnVersion {
            status,
            plugin: plugin.to_string(),
            project: None,
            source: None,
            versions: Vec::new(),
            steps: 0,
            note: None,
            has_profile: None,
        }
    }

    fn set_pending(&mut self, entries: &[Entry], from: &str, to: &str) -> Result<(), Fail> {
        let pending = cmp_err(changelog::pending_entries(entries, from, to))?;
        self.versions = pending
            .iter()
            .map(|e| VerEntry {
                version: e.version.clone().unwrap_or_default(),
                date: e.date.clone().unwrap_or_default(),
                changes: e.changes.clone(),
                steps: e.steps.clone(),
                no_action: e.no_action,
            })
            .collect();
        self.steps = self.versions.iter().map(|v| v.steps.len()).sum();
        Ok(())
    }

    fn to_json(&self) -> J {
        let opt = |s: &Option<String>| s.clone().map_or(J::Null, J::Str);
        let mut o = vec![
            ("status", J::str(self.status)),
            ("plugin", J::str(self.plugin.clone())),
            ("project", opt(&self.project)),
            ("source", opt(&self.source)),
            (
                "versions",
                J::Arr(
                    self.versions
                        .iter()
                        .map(|v| {
                            J::obj(vec![
                                ("version", J::str(v.version.clone())),
                                ("date", J::str(v.date.clone())),
                                ("changes", strs(&v.changes)),
                                ("steps", strs(&v.steps)),
                                ("noAction", J::Bool(v.no_action)),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("steps", J::Num(self.steps.to_string())),
            ("note", opt(&self.note)),
        ];
        if let Some(h) = self.has_profile {
            o.push(("hasProfile", J::Bool(h)));
        }
        J::obj(o)
    }
}

fn conn_version(ctx: &Ctx) -> Result<ConnVersion, Fail> {
    let info = changelog::plugin_info(&ctx.plugin_root).or_else(not_checked)?;
    let plugin = info.version.clone();
    if !info.problems.is_empty() {
        let mut v = ConnVersion::new("changelog-broken", &plugin);
        v.note = Some(format!(
            "CHANGELOG.md плагіна: {}",
            info.problems
                .iter()
                .map(|p| format!("рядок {}: {}", p.line, p.what))
                .collect::<Vec<_>>()
                .join("; ")
        ));
        return Ok(v);
    }
    if ctx.is_plugin_repo() {
        return Ok(ConnVersion::new("kit-repo", &plugin));
    }
    let p = changelog::project_version(&ctx.root);
    let mut x = ConnVersion::new("", &plugin);
    x.project = p.version.clone();
    x.source = Some(p.source.name().to_string());
    if p.source == Source::Invalid {
        x.note = p.error.clone();
        x.status = "invalid";
        return Ok(x);
    }
    if matches!(p.source, Source::None | Source::Default) {
        let m = changelog::manifest_version(&ctx.root);
        if m.present {
            x.source = Some("manifest".to_string());
            x.has_profile = Some(p.source == Source::Default);
            x.project = Some(m.value.clone());
            if !changelog::is_semver(&m.value) {
                x.project = None;
                x.note = Some(format!(
                    "kitVersion \"{}\" у v8storagekit.yaml не є x.y.z",
                    m.value
                ));
                x.status = "invalid";
                return Ok(x);
            }
            if cmp_err(changelog::compare(&m.value, &plugin))? == Ordering::Less {
                x.set_pending(&info.entries, &m.value, &plugin)?;
            }
            x.status = "connected-before";
            return Ok(x);
        }
        match p.source {
            Source::None => {
                x.status = "no-profile";
                return Ok(x);
            }
            _ => {
                x.project = None;
                x.status = "no-version";
                return Ok(x);
            }
        }
    }
    let pv = p.version.clone().unwrap_or_default();
    match cmp_err(changelog::compare(&pv, &plugin))? {
        Ordering::Equal => x.status = "current",
        Ordering::Greater => x.status = "ahead",
        Ordering::Less => {
            x.set_pending(&info.entries, &pv, &plugin)?;
            x.status = "behind";
        }
    }
    Ok(x)
}

fn push_versions(out: &mut Vec<String>, v: &ConnVersion, n: &mut usize) {
    for e in &v.versions {
        out.push(String::new());
        out.push(format!("### {} — {}", e.version, e.date));
        out.push(String::new());
        if e.steps.is_empty() {
            out.push("- дій у проєкті немає".to_string());
        }
        for s in &e.steps {
            *n += 1;
            out.push(format!("- [ ] V{n} {s}"));
        }
    }
}

fn conn_version_lines(v: &ConnVersion) -> Vec<String> {
    let project = v.project.clone().unwrap_or_default();
    let head = format!(
        "проєкт {project}{}, плагін {}",
        if v.source.as_deref() == Some("default") {
            " (у профілі немає v8storagekit.version — підключено до появи версій)"
        } else {
            ""
        },
        v.plugin
    );
    let note = v.note.clone().unwrap_or_default();
    match v.status {
        "kit-repo" => {
            return vec![format!(
                "це сам репозиторій плагіна (плагін {}) — версії проєкту немає",
                v.plugin
            )];
        }
        "changelog-broken" => return vec![note],
        "no-profile" => {
            return vec![format!(
                "немає .agents/kit.profile.json — перше підключення; {SET_VERSION_NOTE} (плагін {})",
                v.plugin
            )];
        }
        "no-version" => {
            return vec![format!(
                "{SET_VERSION_NOTE} (плагін {}); кроків оновлення від 0.1.0 не перелічено",
                v.plugin
            )];
        }
        "connected-before" => {
            let mut o = vec![
                format!(
                    "підключено раніше ({project}), {}; плагін {}",
                    if v.has_profile == Some(true) {
                        "у профілі немає v8storagekit.version"
                    } else {
                        "профілю немає"
                    },
                    v.plugin
                ),
                "- відхилення контуру від поточних правил: `kit check -RepoRoot .`".to_string(),
            ];
            if !v.versions.is_empty() {
                o.push(format!(
                    "- версій у журналі після {project}: {}, кроків оновлення {} — кожен крок є рядком звіту підключення",
                    v.versions.len(),
                    v.steps
                ));
                let mut n = 0;
                push_versions(&mut o, v, &mut n);
                o.push(String::new());
            }
            o.push(format!("- {SET_VERSION_NOTE}"));
            return o;
        }
        "invalid" => {
            return vec![format!(
                "{note} — виправ (версія, до якої проєкт востаннє підключено чи оновлено)"
            )];
        }
        "current" => return vec![format!("{head} — up to date")],
        "ahead" => {
            return vec![format!(
                "{head} — проєкт новіший за цей плагін: онови плагін (claude plugin update v8storagekit)"
            )];
        }
        _ => {}
    }
    let mut out = vec![format!(
        "{head}: версій {}, кроків оновлення {} — кожен крок є рядком звіту підключення",
        v.versions.len(),
        v.steps
    )];
    let mut n = 0;
    push_versions(&mut out, v, &mut n);
    out.push(String::new());
    out.push(format!(
        "останній крок того ж PR: kit-setup -SetVersion (запише v8storagekit.version {} у .agents/kit.profile.json; що змінилось — CHANGELOG.md плагіна)",
        v.plugin
    ));
    out
}

// ---------- застарілі імена ----------

struct ObsRow {
    item: String,
    old: String,
    replacement: String,
}

#[derive(Clone, Copy)]
enum Pc {
    Lit(char),
    Slash,
}

struct Target {
    old: String,
    new: String,
    pat: Vec<Pc>,
    /// Символи, що не можуть стояти перед збігом / після нього.
    before: fn(char) -> bool,
    after: fn(char) -> bool,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn word_dash(c: char) -> bool {
    is_word(c) || c == '-'
}

fn word_dot_slash_dash(c: char) -> bool {
    is_word(c) || c == '.' || c == '/' || c == '-'
}

fn lower_char(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn lits(s: &str) -> Vec<Pc> {
    s.chars().map(|c| Pc::Lit(lower_char(c))).collect()
}

fn line_matches(line: &[char], t: &Target) -> bool {
    let n = t.pat.len();
    if n == 0 || line.len() < n {
        return false;
    }
    'outer: for i in 0..=line.len() - n {
        for (k, p) in t.pat.iter().enumerate() {
            let c = line[i + k];
            let ok = match p {
                Pc::Lit(l) => lower_char(c) == *l,
                Pc::Slash => c == '/' || c == '\\',
            };
            if !ok {
                continue 'outer;
            }
        }
        if i > 0 && (t.before)(line[i - 1]) {
            continue;
        }
        if i + n < line.len() && (t.after)(line[i + n]) {
            continue;
        }
        return true;
    }
    false
}

fn read_conn_text(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn is_reparse_point(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_attributes() & 0x400 != 0)
}

/// Файли теки рекурсивно (до `depth` рівнів), без node_modules, .git і reparse-точок.
fn conn_files(dir: &Path, rel: &str, depth: i32, skip: &[&str], out: &mut Vec<String>) {
    if depth < 0 || !dir.is_dir() {
        return;
    }
    let mut entries: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .map(|r| {
            r.filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().to_str().map(|n| (n.to_string(), e.path())))
                .collect()
        })
        .unwrap_or_default();
    entries.sort_by_key(|(n, _)| n.to_lowercase());
    for (name, path) in entries {
        let lower = name.to_lowercase();
        if lower == "node_modules" || lower == ".git" || is_reparse_point(&path) {
            continue;
        }
        let child = format!("{rel}/{name}");
        if path.is_dir() {
            if skip.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
                continue;
            }
            conn_files(&path, &child, depth - 1, skip, out);
        } else {
            out.push(child);
        }
    }
}

fn conn_text_files(ctx: &Ctx) -> Vec<String> {
    let private = ctx
        .inside_field("private.dir", DEFAULT_PRIVATE_DIR)
        .replace('\\', "/")
        .trim_matches('/')
        .to_string();
    let mut files: Vec<String> = Vec::new();
    for f in ["CLAUDE.md", "AGENTS.md", "CLAUDE.local.md"] {
        if file_exists(&ctx.root, f) {
            files.push(f.to_string());
        }
    }
    let skip_rx = Regex::new(r"(?i)^\.agents/(out|sdd|private|briefs)/").expect("regex");
    for d in [".claude", ".agents"] {
        let mut found = Vec::new();
        conn_files(
            &ctx.root.join(d),
            d,
            6,
            &["worktrees", "projects"],
            &mut found,
        );
        for rel in found {
            if skip_rx.is_match(&rel) {
                continue;
            }
            if rel.eq_ignore_ascii_case(SETTINGS_FILE)
                || rel.eq_ignore_ascii_case(LOCAL_SETTINGS_FILE)
            {
                continue;
            }
            if !private.is_empty()
                && rel
                    .to_lowercase()
                    .starts_with(&format!("{}/", private.to_lowercase()))
            {
                continue;
            }
            let ext = Path::new(&rel)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{}", e.to_lowercase()))
                .unwrap_or_default();
            if TEXT_EXT.contains(&ext.as_str()) {
                files.push(rel);
            }
        }
    }
    files
}

fn conn_obsolete(ctx: &Ctx) -> Result<Vec<ObsRow>, Fail> {
    let names = changelog::obsolete_names(&ctx.plugin_root).or_else(not_checked)?;
    let mut targets: Vec<Target> = Vec::new();
    for (k, v) in &names.skills {
        targets.push(Target {
            old: format!("v8storagekit:{k}"),
            new: v.clone(),
            pat: lits(&format!("v8storagekit:{k}")),
            before: word_dash,
            after: word_dash,
        });
    }
    for (k, v) in &names.commands {
        // Шлях зі скісною рискою — старий виклик і з префіксом шляху, і з `\`; команда без `/` — ціле слово.
        let has_slash = k.contains('/');
        let pat: Vec<Pc> = k
            .chars()
            .map(|c| {
                if c == '/' {
                    Pc::Slash
                } else {
                    Pc::Lit(lower_char(c))
                }
            })
            .collect();
        targets.push(Target {
            old: k.clone(),
            new: v.clone(),
            pat,
            before: if has_slash {
                word_dash
            } else {
                word_dot_slash_dash
            },
            after: word_dash,
        });
    }
    for k in &names.unica_tools {
        targets.push(Target {
            old: k.clone(),
            new: "прибрати: інструмента немає в Уніці 0.16".to_string(),
            pat: lits(k),
            before: is_word,
            after: is_word,
        });
    }
    let mut files = conn_text_files(ctx);
    for f in [".gitignore", ".gitattributes"] {
        if file_exists(&ctx.root, f) {
            files.push(f.to_string());
        }
    }
    let mut rows = Vec::new();
    for rel in files {
        let Some(text) = read_conn_text(&ctx.root.join(&rel)).filter(|t| !t.is_empty() && t != "0")
        else {
            continue;
        };
        for (i, line) in text.split('\n').enumerate() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let chars: Vec<char> = line.chars().collect();
            for t in &targets {
                if line_matches(&chars, t) {
                    rows.push(ObsRow {
                        item: format!("{rel}:{}", i + 1),
                        old: t.old.clone(),
                        replacement: t.new.clone(),
                    });
                }
            }
        }
    }
    Ok(rows)
}

// ---------- команда ----------

/// Рядки stdout команди. Збій — `Fail`; запис файлів відбувається до будь-якого виводу.
pub fn run(cwd: &Path, plugin_root: &Path, a: &Args) -> Result<Vec<String>, Fail> {
    if a.set_version {
        let mut other: Vec<&str> = Vec::new();
        for (n, on) in [
            ("Json", a.json),
            ("NoGitignore", a.no_gitignore),
            ("NoPermissions", a.no_permissions),
            ("NoProfile", a.no_profile),
            ("NoWorktreeInclude", a.no_worktree_include),
        ] {
            if on {
                other.push(n);
            }
        }
        if !other.is_empty() {
            return Err(Fail {
                code: 2,
                message: format!(
                    "-SetVersion — окремий режим, з ним лише -DryRun (зайве: {})",
                    other
                        .iter()
                        .map(|n| format!("-{n}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            });
        }
    }
    let root = profile::checkout_root(cwd).map_err(|e| Fail {
        code: e.code,
        message: e.message,
    })?;
    let ctx = Ctx {
        profile: Profile::load(&root).ok(),
        root,
        plugin_root: plugin_root.to_path_buf(),
    };
    if a.set_version {
        return set_version(&ctx, a.dry);
    }
    let plugin = changelog::plugin_info(plugin_root)
        .or_else(not_checked)?
        .version;
    let is_1c = ctx.is_1c();
    let mode = ctx.mode();
    // Звіт дозволів — лише читання; не розібраний settings.json — «не перевірено» до будь-якого запису.
    let report = if a.no_permissions {
        None
    } else {
        Some(permission_report(&ctx, is_1c)?)
    };
    let mut plans: Vec<Plan> = Vec::new();
    if !a.no_gitignore {
        plans.push(gitignore_plan(&ctx, &mode));
    }
    if !a.no_profile {
        plans.push(profile_plan(&ctx, &mode, &plugin)?);
    }
    if !a.no_worktree_include {
        plans.push(worktree_include_plan(&ctx, &mode));
    }
    let changed: Vec<&Plan> = plans.iter().filter(|p| p.changed()).collect();
    // Звіт підключення (лише читання): версія проєкту проти плагіна й застарілі імена. Читається ДО запису файлів.
    let version = conn_version(&ctx)?;
    let obsolete = conn_obsolete(&ctx)?;
    if !a.dry && !changed.is_empty() {
        write_files(&changed)?;
    }
    let root_text = ctx.root.display().to_string();
    if a.json {
        let mut o = vec![
            ("root", J::str(root_text)),
            ("plugin", J::str(plugin.clone())),
            ("mode", J::str(mode.clone())),
            ("dryRun", J::Bool(a.dry)),
            (
                "files",
                J::Arr(
                    plans
                        .iter()
                        .map(|p| {
                            J::obj(vec![
                                ("path", J::str(p.rel.clone())),
                                ("changed", J::Bool(p.changed())),
                                ("note", J::str(p.note.clone())),
                            ])
                        })
                        .collect(),
                ),
            ),
            ("kitVersion", version.to_json()),
            (
                "obsoleteNames",
                J::Arr(
                    obsolete
                        .iter()
                        .map(|r| {
                            J::obj(vec![
                                ("item", J::str(r.item.clone())),
                                ("old", J::str(r.old.clone())),
                                ("replacement", J::str(r.replacement.clone())),
                            ])
                        })
                        .collect(),
                ),
            ),
        ];
        if let Some(r) = &report {
            o.push(("permissions", report_json(r)));
        }
        return Ok(vec![ojson::to_text(&J::obj(o))]);
    }
    let mut out: Vec<String> = Vec::new();
    if a.dry {
        for p in &changed {
            out.push(unified_diff(
                &p.rel,
                p.before.as_deref(),
                p.after.as_deref().unwrap_or(""),
            ));
        }
    }
    out.push(format!(
        "kit-setup{}: {root_text}; плагін {plugin}; режим {mode}",
        if a.dry {
            " -DryRun (нічого не записано)"
        } else {
            ""
        }
    ));
    for p in &plans {
        out.push(format!("  {}: {}", p.rel, p.note));
    }
    if let Some(r) = &report {
        out.extend(format_report(r));
    }
    if changed.is_empty() {
        out.push("нічого міняти у файлах".to_string());
    }
    out.push(String::new());
    out.push("## Kit version".to_string());
    out.push(String::new());
    out.extend(conn_version_lines(&version));
    out.push(String::new());
    out.push(format!("## Obsolete names ({})", obsolete.len()));
    out.push(String::new());
    if obsolete.is_empty() {
        out.push("- застарілих імен немає".to_string());
    } else {
        for r in &obsolete {
            out.push(format!("- `{}`: `{}` → {}", r.item, r.old, r.replacement));
        }
    }
    if a.dry && !changed.is_empty() {
        out.push("next: kit-setup".to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_new_file_and_context() {
        let d = unified_diff("a.txt", None, "x\ny\n");
        assert_eq!(d, "--- /dev/null\n+++ b/a.txt\n@@ -0,0 +1,2 @@\n+x\n+y");
        let d2 = unified_diff("a.txt", Some("1\n2\n3\n"), "1\nX\n3\n");
        assert_eq!(
            d2,
            "--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n 1\n+X\n-2\n 3"
        );
    }

    #[test]
    fn shell_tokens_and_blocks() {
        assert_eq!(
            shell_token("Bash(pr-gate start:*)").as_deref(),
            Some("pr-gate")
        );
        assert_eq!(shell_token("Bash").as_deref(), Some("*"));
        assert_eq!(shell_token("mcp__x"), None);
        let by = vec!["Bash(pr-gate:*)".to_string()];
        assert_eq!(
            allow_block("PowerShell(pr-gate open:*)", &by).as_deref(),
            Some("pr-gate")
        );
        assert_eq!(allow_block("Bash(git status:*)", &by), None);
    }

    #[test]
    fn shim_pattern_is_anchored_on_exact_forms() {
        let rx = shim_regex();
        assert!(rx.is_match("pwsh -NoProfile -File .claude/hooks/session-start.ps1"));
        assert!(rx.is_match(
            "pwsh -NoProfile -File \"$CLAUDE_PROJECT_DIR\"/.claude/hooks/session-start.ps1"
        ));
        assert!(rx.is_match("pwsh -NoProfile -File '.claude\\hooks\\session-start.ps1'"));
        assert!(!rx.is_match("pwsh -NoProfile -File .claude/hooks/session-start.ps1 -X"));
        assert!(!rx.is_match("pwsh -NoProfile -File \".claude/hooks/session-start.ps1'"));
    }

    #[test]
    fn inside_path_rules() {
        assert_eq!(resolve_inside(".\\a\\b/").as_deref(), Some("a/b"));
        assert_eq!(resolve_inside("../x"), None);
        assert_eq!(resolve_inside("C:/x"), None);
        assert_eq!(resolve_inside("a//b"), None);
    }
}
