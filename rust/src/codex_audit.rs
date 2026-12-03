// `kit codex-audit` — незалежний аудит чи рев'ю коду локальним Codex CLI (порт tools/commands/codex-audit.psm1,
// рішення власника 2026-12-03, #268; ADR-0027 п. 2). Штатний режим CLI (`codex exec --ignore-user-config
// --ephemeral --json`), справжність запуску — за подіями JSONL, не за прозою. Причина: `codex exec` виходить
// кодом 0 і тоді, коли модель недоступна, і тоді, коли пісочниця не дала прочитати жодного файла, — звіт у цьому
// разі має форму «знахідки», але Codex репозиторію не бачив.
//
// Windows: пісочницю задає ключ `windows.sandbox` конфігу Codex; з `--ignore-user-config` він губиться, і
// read-only пісочниця відмовляє кожному читанню, тож команда передає його явно (поле профілю
// `codex.windowsSandbox`). Команди читання в подіях обгорнуто в pwsh/cmd. Codex береться як справжній `codex.exe`
// з пакета npm, а не `codex.cmd`: cmd.exe ламає лапки аргументів. Фонового режиму немає (у Claude Code його дає
// оболонка), перевірки вільної пам'яті немає.
//
// Коди: 0 запуск перевірено; 2 помилка виклику; 3 не перевірено (поле профілю, замок, завеликий промпт, подія
// помилки, немає turn.completed, Codex не прочитав жодного файла, files_read називає відсутній файл, звіт не за
// схемою, тайм-аут).

use crate::cli::{self, Kind, Value as CliValue};
use crate::ojson::{self, J};
use crate::path_safety;
use crate::profile::{self, Profile};
use crate::{git, proc};
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const COMMAND: &str = "codex-audit";

pub const USAGE: &str = "\
codex-audit -Prompt <file> [-Embed <file>]… [-NoRepo] [-Freeze] [-Out <file>]
codex-audit review (-Commit <sha> | -Base <branch> | -Uncommitted) [-Out <file>]

One independent Codex run in the normal CLI mode (codex exec --ignore-user-config --ephemeral
--json) and a check from the JSONL events that it really happened. Verify every finding yourself;
never hand the raw report to the owner. Long run (5–15 min on high): start it in the background.

audit (default)  report is JSON {files_read: [...], findings: [{severity, location, defect, evidence}]}
  -Prompt <file> a few narrow questions, facts from the repository only
  -Embed <file>  append a document to the prompt (repeatable): uncommitted changes, a diff
  -NoRepo        the prompt is self-contained (needs -Embed): reading the repo is not required
  -Freeze        audit a frozen copy of HEAD (other sessions change the shared tree); uncommitted
                 work is not in it — pass it with -Embed
review           native code review of a commit, of the branch against a base, or of uncommitted changes
  -Out <file>    report path (default: the run folder)

Read proof (audit without -NoRepo): a completed command with exit 0 that reads a path in the tree
(Get-Content, type, Select-String, rg, git, …, also wrapped in pwsh/cmd), and every files_read
entry exists in the tree.

Profile section \"codex\" (machine profile, once per machine; a project may override it locally):
  model            required, e.g. \"gpt-5.6-sol\"
  reasoningEffort  required, e.g. \"high\" (model defaults can be \"low\")
  sandbox          default \"read-only\"
  windowsSandbox   default \"unelevated\" (without it the read-only sandbox refuses every read)
  bin              default: codex.exe of the npm package, then codex.exe on PATH
  extraArgs        default []; passed to both modes
  timeoutMinutes   default 30; a hung run is killed with its process tree
  maxPromptBytes   default 200000

Run folder: <main checkout>/<private.dir>/codex/<stamp>-<name>/ with prompt.md, events.jsonl,
codex.log, report.json|report.md, status.json. One Codex per machine (lock in TEMP).
Exit: 0 run checked; 2 bad arguments; 3 not checked (profile field, lock held, prompt too big,
error event, no turn.completed, Codex read no file, files_read names a missing file, report missing
or not by the schema, timeout).";

// Дописується до промпту аудиту: без нього Codex шукав у вебі й висів чверть години.
const GUARD: &str = "

## Audit rules (added by codex-audit)

- NEVER use web search. If a question needs facts that are not in this prompt or the repository, answer OUT OF SCOPE for that question.
- Read only the files you need; do not survey the whole repository.
- List in files_read every repository file you actually read.
- One finding per defect: severity BLOCKER, MAJOR or MINOR; location is the place in the audited document or code; evidence is path:line in the repository. No defects — an empty findings list.";

const SEVERITIES: [&str; 3] = ["BLOCKER", "MAJOR", "MINOR"];

// Команди, що читають файли або дерево. Інші (echo, Write-Output) — ні: успішний `echo` не доказ. Переліки —
// рядками, а не масивом літералів: лексичний запобіжник «git лише в модулі git» бачить у слові git назву програми.
const READERS: &str = "get-content gc cat type more select-string sls findstr get-childitem gci ls dir rg grep git     head tail sed awk wc find tree test-path resolve-path get-item gi measure-object";
// Без шляху ці читають поточну теку (-C) — теж читання.
const CWD_READERS: &str = "get-childitem gci ls dir rg git tree find";

fn is_in(list: &str, verb: &str) -> bool {
    list.split_whitespace().any(|w| w == verb)
}

/// Зупинка команди: код виходу й текст без префікса `codex-audit: ERROR`.
#[derive(Debug)]
pub struct Stop {
    pub code: i32,
    pub message: String,
}

fn usage_err(m: impl Into<String>) -> Stop {
    Stop {
        code: 2,
        message: m.into(),
    }
}

fn not_checked(m: impl Into<String>) -> Stop {
    Stop {
        code: 3,
        message: m.into(),
    }
}

impl From<profile::ProfileError> for Stop {
    fn from(e: profile::ProfileError) -> Stop {
        Stop {
            code: e.code,
            message: e.message,
        }
    }
}

/// Результат команди: рядки stdout (друкуються й тоді, коли є зупинка) і, можливо, зупинка.
#[derive(Debug, Default)]
pub struct Outcome {
    pub out: Vec<String>,
    pub fail: Option<Stop>,
}

#[derive(Debug, Default)]
pub struct Args {
    pub positional: Vec<String>,
    pub prompt: Option<String>,
    pub embed: Vec<String>,
    pub no_repo: bool,
    pub freeze: bool,
    pub out: Option<String>,
    pub commit: Option<String>,
    pub base: Option<String>,
    pub uncommitted: bool,
}

/// Специфікація параметрів для `cli::parse`.
pub fn spec() -> Vec<(&'static str, Kind)> {
    vec![
        ("Prompt", Kind::Str),
        ("Embed", Kind::List),
        ("NoRepo", Kind::Switch),
        ("Freeze", Kind::Switch),
        ("Out", Kind::Str),
        ("Commit", Kind::Str),
        ("Base", Kind::Str),
        ("Uncommitted", Kind::Switch),
    ]
}

impl Args {
    pub fn from_parsed(p: &cli::Parsed) -> Args {
        let text = |n: &str| match p.named.get(n) {
            Some(CliValue::Str(s)) => Some(s.clone()),
            _ => None,
        };
        let switch = |n: &str| matches!(p.named.get(n), Some(CliValue::Switch(true)));
        Args {
            positional: p.positional.clone(),
            prompt: text("Prompt"),
            embed: match p.named.get("Embed") {
                Some(CliValue::List(l)) => l.clone(),
                _ => Vec::new(),
            },
            no_repo: switch("NoRepo"),
            freeze: switch("Freeze"),
            out: text("Out"),
            commit: text("Commit"),
            base: text("Base"),
            uncommitted: switch("Uncommitted"),
        }
    }
}

// ---------- перевірка читання ----------

/// Розгортає обгортку pwsh/powershell/cmd/bash, якою Codex запускає кожну команду.
fn unwrap_shell_command(command: &str) -> String {
    let c = command.trim();
    let patterns = [
        r#"(?is)^"?[^"]*?(?:pwsh|powershell)(?:\.exe)?"?\s+(?:-\w+\s+)*?-(?:Command|c)\s+(.*)$"#,
        r#"(?is)^"?[^"]*?cmd(?:\.exe)?"?\s+/[cs]\s+(.*)$"#,
        r#"(?is)^(?:\S*/)?(?:ba|z)?sh\s+-l?c\s+(.*)$"#,
    ];
    for p in patterns {
        let rx = Regex::new(p).expect("regex");
        if let Some(m) = rx.captures(c) {
            let inner = m[1].trim();
            let b = inner.as_bytes();
            let quoted = b.len() >= 2
                && ((b[0] == b'\'' && b[b.len() - 1] == b'\'')
                    || (b[0] == b'"' && b[b.len() - 1] == b'"'));
            return if quoted {
                inner[1..inner.len() - 1].to_string()
            } else {
                inner.to_string()
            };
        }
    }
    c.to_string()
}

fn is_sep(c: char) -> bool {
    c == '\\' || c == '/'
}

/// Чи лежить `abs` у дереві `cwd` (рівність теж): без урахування регістру, як у файлових системах Windows.
fn under(abs: &Path, cwd: &Path) -> bool {
    let a = abs
        .to_string_lossy()
        .trim_end_matches(is_sep)
        .to_lowercase();
    let c = cwd
        .to_string_lossy()
        .trim_end_matches(is_sep)
        .to_lowercase();
    a == c || a.starts_with(&format!("{c}\\"))
}

fn absolute_in(cwd: &Path, token: &str) -> Option<PathBuf> {
    std::path::absolute(cwd.join(token)).ok()
}

/// Токен-шлях, що веде всередину дерева `cwd` і існує (з шаблоном `*?[` — існує його тека).
fn path_in_tree(token: &str, cwd: &Path) -> bool {
    if token.is_empty() || token.starts_with('-') {
        return false;
    }
    let plain = token.split(['*', '?', '[']).next().unwrap_or("");
    if plain.is_empty() {
        return false;
    }
    let Some(abs) = absolute_in(cwd, plain) else {
        return false;
    };
    let Ok(cwd_abs) = std::path::absolute(cwd) else {
        return false;
    };
    if !under(&abs, &cwd_abs) {
        return false;
    }
    if plain != token {
        let dir = if plain.ends_with(is_sep) {
            abs.clone()
        } else {
            abs.parent().map(Path::to_path_buf).unwrap_or_default()
        };
        return dir.exists();
    }
    abs.exists()
}

fn command_reads_tree(command: &str, cwd: &Path) -> bool {
    let split_cmds = Regex::new(r"&&|\|\||;|\r?\n").expect("regex");
    let tokens_rx = Regex::new(r#"'([^']*)'|"([^"]*)"|(\S+)"#).expect("regex");
    let redirect = Regex::new(r"^\d*[<>]").expect("regex");
    let inner = unwrap_shell_command(command);
    for cmd in split_cmds.split(&inner) {
        for (i, stage) in cmd.split('|').enumerate() {
            let toks: Vec<String> = tokens_rx
                .captures_iter(stage)
                .map(|c| {
                    c.get(1)
                        .or_else(|| c.get(2))
                        .or_else(|| c.get(3))
                        .map(|m| m.as_str().to_string())
                        .unwrap_or_default()
                })
                .collect();
            let Some(first) = toks.first() else {
                continue;
            };
            let verb = Path::new(first)
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if !is_in(READERS, &verb) {
                continue;
            }
            let operands: Vec<&String> = toks[1..]
                .iter()
                .filter(|t| !t.starts_with('-') && !redirect.is_match(t))
                .collect();
            if operands.iter().any(|t| path_in_tree(t, cwd)) {
                return true;
            }
            if i == 0
                && is_in(CWD_READERS, &verb)
                && !operands.iter().any(|t| t.contains(['\\', '/']))
            {
                return true;
            }
        }
    }
    false
}

// ---------- вердикти ----------

#[derive(Debug, PartialEq, Eq)]
struct Verdict {
    exit: i32,
    text: String,
}

fn fail_verdict(reason: impl AsRef<str>) -> Verdict {
    Verdict {
        exit: 3,
        text: format!("not checked — {}", reason.as_ref()),
    }
}

/// Результат запуску процесу Codex.
#[derive(Debug, Default)]
struct RunResult {
    spawn_error: Option<String>,
    exit_code: Option<i32>,
    timed_out: bool,
}

fn event_str<'a>(e: &'a Value, key: &str) -> Option<&'a str> {
    e.get(key).and_then(Value::as_str)
}

/// Помилка моделі приходить подією, а код виходу лишається 0 — тож дивимося події.
fn events_verdict(run: &RunResult, events: &[Value]) -> Option<Verdict> {
    if run.timed_out {
        return Some(fail_verdict("codex timed out and was killed"));
    }
    for e in events {
        let item_type = e
            .get("item")
            .filter(|i| i.is_object())
            .and_then(|i| event_str(i, "type"));
        let ty = event_str(e, "type");
        if matches!(ty, Some("error" | "turn.failed")) || item_type == Some("error") {
            let msg: String = serde_json::to_string(e)
                .unwrap_or_default()
                .chars()
                .take(200)
                .collect();
            return Some(fail_verdict(format!(
                "codex error event ({}): {msg}",
                ty.unwrap_or("")
            )));
        }
    }
    if run.exit_code != Some(0) {
        return Some(fail_verdict(format!(
            "codex exited {}",
            run.exit_code.map_or(String::new(), |c| c.to_string())
        )));
    }
    if !events
        .iter()
        .any(|e| event_str(e, "type") == Some("turn.completed"))
    {
        return Some(fail_verdict(
            "no turn.completed event: the run did not finish",
        ));
    }
    None
}

fn reads_count(events: &[Value], cwd: &Path) -> usize {
    events
        .iter()
        .filter(|e| {
            if event_str(e, "type") != Some("item.completed") {
                return false;
            }
            let Some(item) = e.get("item").filter(|i| i.is_object()) else {
                return false;
            };
            event_str(item, "type") == Some("command_execution")
                && item.get("exit_code").and_then(Value::as_i64) == Some(0)
                && command_reads_tree(event_str(item, "command").unwrap_or(""), cwd)
        })
        .count()
}

/// Звіт за схемою без бібліотек: схема мала й закрита. Повертає причину або `None`.
fn report_schema_error(data: &Value) -> Option<String> {
    let Some(obj) = data.as_object() else {
        return Some("report is not a JSON object".to_string());
    };
    let sorted = |o: &serde_json::Map<String, Value>| {
        let mut k: Vec<&str> = o.keys().map(String::as_str).collect();
        k.sort_unstable();
        k.join(",")
    };
    let keys = sorted(obj);
    if keys != "files_read,findings" {
        return Some(format!(
            "report keys must be files_read, findings (got {keys})"
        ));
    }
    match obj["files_read"].as_array() {
        Some(a) if a.iter().all(Value::is_string) => {}
        _ => return Some("files_read must be an array of strings".to_string()),
    }
    let Some(findings) = obj["findings"].as_array() else {
        return Some("findings must be an array".to_string());
    };
    for (i, f) in findings.iter().enumerate() {
        let Some(fo) = f
            .as_object()
            .filter(|o| sorted(o) == "defect,evidence,location,severity")
        else {
            return Some(format!(
                "findings[{i}] must have exactly severity, location, defect, evidence"
            ));
        };
        if !fo["severity"]
            .as_str()
            .is_some_and(|s| SEVERITIES.contains(&s))
        {
            return Some(format!(
                "findings[{i}].severity must be one of {}",
                SEVERITIES.join(", ")
            ));
        }
        for k in ["location", "defect", "evidence"] {
            if !fo[k].is_string() {
                return Some(format!("findings[{i}].{k} must be a string"));
            }
        }
    }
    None
}

fn audit_verdict(
    run: &RunResult,
    events: &[Value],
    report: &str,
    repo: bool,
    cwd: &Path,
) -> Verdict {
    if let Some(bad) = events_verdict(run, events) {
        return bad;
    }
    if repo && reads_count(events, cwd) == 0 {
        return fail_verdict(format!(
            "no completed command_execution with exit code 0 that reads a path under {}: Codex did not read the repository (sandbox? -Embed with -NoRepo for a self-contained prompt)",
            cwd.display()
        ));
    }
    if report.trim().is_empty() {
        return fail_verdict("report is missing or empty");
    }
    let data: Value = match serde_json::from_str(report) {
        Ok(d) => d,
        Err(e) => return fail_verdict(format!("report is not JSON: {e}")),
    };
    if let Some(err) = report_schema_error(&data) {
        return fail_verdict(format!("report does not match the schema: {err}"));
    }
    let files: Vec<&str> = data["files_read"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if repo && files.is_empty() {
        return fail_verdict("files_read is empty: Codex reports no repository file read");
    }
    if repo {
        let ghosts: Vec<&str> = files
            .iter()
            .copied()
            .filter(|f| !path_in_tree(f, cwd) || !absolute_in(cwd, f).is_some_and(|p| p.is_file()))
            .collect();
        if !ghosts.is_empty() {
            return fail_verdict(format!(
                "files_read names file(s) not in the tree: {}",
                ghosts.into_iter().take(5).collect::<Vec<_>>().join(", ")
            ));
        }
    }
    let findings = data["findings"].as_array().cloned().unwrap_or_default();
    let count = |s: &str| {
        findings
            .iter()
            .filter(|f| f["severity"].as_str() == Some(s))
            .count()
    };
    Verdict {
        exit: 0,
        text: format!(
            "{} finding(s) ({} blocker(s), {} major(s), {} minor(s)), {} file(s) read",
            findings.len(),
            count("BLOCKER"),
            count("MAJOR"),
            count("MINOR"),
            files.len()
        ),
    }
}

fn review_verdict(run: &RunResult, events: &[Value], report: &str, cwd: &Path) -> Verdict {
    if let Some(bad) = events_verdict(run, events) {
        return bad;
    }
    // Той самий доказ читання, що й в аудиті: рев'ю, якому пісочниця заблокувала кожну команду, теж
    // доходить до turn.completed і пише «no [P] comments».
    if reads_count(events, cwd) == 0 {
        return fail_verdict(format!(
            "no completed command_execution with exit code 0 that reads a path under {}: Codex did not read the repository (sandbox?)",
            cwd.display()
        ));
    }
    if report.trim().is_empty() {
        return fail_verdict("review report is missing or empty");
    }
    let rx = Regex::new(r"\[(P\d)\]").expect("regex");
    let mut by: BTreeMap<String, usize> = BTreeMap::new();
    for c in rx.captures_iter(report) {
        *by.entry(c[1].to_string()).or_default() += 1;
    }
    let summary = if by.is_empty() {
        "no [P] comments".to_string()
    } else {
        by.iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    Verdict {
        exit: 0,
        text: format!("review done — {summary}"),
    }
}

// ---------- профіль ----------

struct Config {
    model: String,
    effort: String,
    sandbox: String,
    windows_sandbox: String,
    bin: PathBuf,
    extra_args: Vec<String>,
    timeout_minutes: f64,
    max_prompt_bytes: usize,
}

fn required(p: &Profile, path: &str) -> Result<String, Stop> {
    match p.value(path) {
        Some(v) => Ok(profile::ps_string(v)),
        None => Err(not_checked(format!(
            "поле профілю \"{path}\" відсутнє (додай його в .agents/kit.profile.json у {})",
            p.root.display()
        ))),
    }
}

fn optional(p: &Profile, path: &str, default: &str) -> String {
    p.value(path)
        .map_or_else(|| default.to_string(), profile::ps_string)
}

fn flatten_strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Array(items) => items.iter().for_each(|i| flatten_strings(i, out)),
        other => out.push(profile::ps_string(other)),
    }
}

/// `codex.exe` з пакета npm, потім `codex.exe` у PATH.
fn resolve_bin(configured: &str) -> Result<PathBuf, Stop> {
    if !configured.is_empty() {
        return Ok(PathBuf::from(configured));
    }
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        let npm = Path::new(&appdata).join(
            "npm/node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe",
        );
        if npm.exists() {
            return Ok(npm);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("codex.exe");
            if !dir.as_os_str().is_empty() && candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(not_checked(
        "codex.exe не знайдено: встановіть Codex CLI (npm i -g @openai/codex) або вкажіть codex.bin у машинному профілі",
    ))
}

fn load_config(p: &Profile) -> Result<Config, Stop> {
    let model = required(p, "codex.model")?;
    let effort = required(p, "codex.reasoningEffort")?;
    let mut extra = Vec::new();
    if let Some(v) = p.value("codex.extraArgs") {
        flatten_strings(v, &mut extra);
    }
    let number = |path: &str, default: f64| {
        p.value(path).map_or(default, |v| match v {
            Value::Number(n) => n.as_f64().unwrap_or(default),
            Value::String(s) => s.trim().parse().unwrap_or(default),
            _ => default,
        })
    };
    Ok(Config {
        model,
        effort,
        sandbox: optional(p, "codex.sandbox", "read-only"),
        windows_sandbox: optional(p, "codex.windowsSandbox", "unelevated"),
        bin: resolve_bin(&optional(p, "codex.bin", ""))?,
        extra_args: extra,
        timeout_minutes: number("codex.timeoutMinutes", 30.0),
        // Число з дробом PowerShell округлив би `[int]`; цілого досить.
        max_prompt_bytes: number("codex.maxPromptBytes", 200_000.0).max(0.0) as usize,
    })
}

/// Тека процесу `private` у ГОЛОВНОМУ checkout (`Get-KitAgentsDir -Name private -Create`).
fn private_dir(p: &Profile, cwd: &Path) -> Result<PathBuf, Stop> {
    let field = p
        .value("private.dir")
        .map_or_else(|| ".agents/private".to_string(), profile::ps_string);
    let mut clean = field.trim().replace('\\', "/");
    clean = clean.trim_end_matches('/').to_string();
    if let Some(rest) = clean.strip_prefix("./") {
        clean = rest.to_string();
    }
    let rooted = Path::new(&clean).is_absolute() || clean.contains(':') || clean.starts_with('/');
    if clean.is_empty() || rooted || clean.split('/').any(|s| matches!(s, "" | "." | "..")) {
        return Err(not_checked(format!(
            "поле профілю \"private.dir\" має бути шляхом відносно головного checkout, без '..': отримано \"{field}\""
        )));
    }
    let dir = profile::main_root(cwd)?.join(clean.replace('/', "\\"));
    std::fs::create_dir_all(&dir).map_err(|e| Stop {
        code: 1,
        message: format!("не створено {}: {e}", dir.display()),
    })?;
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        std::fs::write(&ignore, "*\n").map_err(|e| Stop {
            code: 1,
            message: format!("не записано {}: {e}", ignore.display()),
        })?;
    }
    Ok(dir)
}

// ---------- запуск ----------

/// `yyyyMMdd-HHmmss` за UTC.
fn utc_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Цивільна дата за днями від 1970-01-01 (алгоритм Говарда Хінанта).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

struct RunSpec {
    review: bool,
    target: Vec<String>,
    has_prompt: bool,
    prompt_file: PathBuf,
    events: PathBuf,
    log: PathBuf,
    report: PathBuf,
    frozen: bool,
    cwd: PathBuf,
}

fn codex_args(cfg: &Config, run: &RunSpec, schema: &Path) -> Vec<String> {
    let mut a: Vec<String> = vec![
        "--ignore-user-config".into(),
        "--ephemeral".into(),
        "-m".into(),
        cfg.model.clone(),
        "-c".into(),
        format!("model_reasoning_effort=\"{}\"", cfg.effort),
        "-c".into(),
        format!("windows.sandbox=\"{}\"", cfg.windows_sandbox),
    ];
    let report = run.report.to_string_lossy().to_string();
    if run.review {
        // У `exec review` немає -s і -C: пісочниця — через конфіг, каталог — робоча тека процесу.
        let mut v: Vec<String> = vec!["exec".into(), "review".into()];
        v.extend(a);
        v.push("-c".into());
        v.push(format!("sandbox_mode=\"{}\"", cfg.sandbox));
        v.extend(cfg.extra_args.iter().cloned());
        v.extend(run.target.iter().cloned());
        v.extend(["--json".into(), "-o".into(), report]);
        if run.has_prompt {
            v.push("-".into());
        }
        return v;
    }
    let mut v: Vec<String> = vec!["exec".into()];
    v.append(&mut a);
    v.push("-s".into());
    v.push(cfg.sandbox.clone());
    v.extend(cfg.extra_args.iter().cloned());
    v.extend([
        "--output-schema".into(),
        schema.to_string_lossy().to_string(),
        "--json".into(),
        "-C".into(),
        run.cwd.to_string_lossy().to_string(),
        "-o".into(),
        report,
    ]);
    if run.frozen {
        v.push("--skip-git-repo-check".into());
    }
    v.push("-".into());
    v
}

/// Запускає Codex: stdin — промпт, stdout — events.jsonl, stderr — codex.log; тайм-аут вбиває все дерево процесів.
fn run_codex(cfg: &Config, run: &RunSpec, schema: &Path) -> RunResult {
    let argv = codex_args(cfg, run, schema);
    let _ = std::fs::write(
        &run.log,
        format!("$ {} {}\n", cfg.bin.display(), argv.join(" ")),
    );
    let mut cmd = Command::new(&cfg.bin);
    cmd.args(&argv)
        .current_dir(&run.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return RunResult {
                spawn_error: Some(e.to_string()),
                ..RunResult::default()
            };
        }
    };
    let mut out = child.stdout.take().expect("stdout piped");
    let mut err = child.stderr.take().expect("stderr piped");
    let out_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        b
    });
    let err_t = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b);
        b
    });
    let prompt = if run.has_prompt {
        std::fs::read(&run.prompt_file).unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut stdin = child.stdin.take().expect("stdin piped");
    let in_t = std::thread::spawn(move || {
        let _ = stdin.write_all(&prompt);
        // Закриття stdin — кінець промпту.
    });
    let deadline = Instant::now() + Duration::from_secs_f64((cfg.timeout_minutes * 60.0).max(0.0));
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => {}
            Err(_) => break None,
        }
        if Instant::now() >= deadline {
            timed_out = true;
            proc::kill_tree(&mut child);
            break None;
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let _ = in_t.join();
    let events = out_t.join().unwrap_or_default();
    let log = err_t.join().unwrap_or_default();
    let _ = std::fs::write(&run.events, events);
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&run.log) {
        let _ = f.write_all(&log);
    }
    RunResult {
        spawn_error: None,
        exit_code: status.and_then(|s| s.code()),
        timed_out,
    }
}

// ---------- замок: один Codex на машину ----------

fn lock_file() -> PathBuf {
    std::env::temp_dir().join("v8storagekit-codex-audit.lock")
}

/// Атомарне створення файла замка; мертвого власника (pid зник чи перевикористаний) замок не тримає.
/// `Some(причина)` — замок не взято.
fn enter_lock(lock: &Path) -> Option<String> {
    let me = std::process::id();
    for _ in 0..3 {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(lock)
        {
            let start = proc::process_start_time(me).map_or(String::new(), |t| t.to_string());
            let _ = f.write_all(format!("{me} {start}").as_bytes());
            return None;
        }
        let text = std::fs::read_to_string(lock).unwrap_or_default();
        let mut parts = text.split_whitespace();
        if let Some(pid) = parts.next().and_then(|p| p.parse::<u32>().ok())
            && let Some(start) = proc::process_start_time(pid)
            && parts.next().is_none_or(|s| s == start.to_string())
        {
            return Some(format!(
                "another codex-audit is running (pid {pid}, lock {})",
                lock.display()
            ));
        }
        let _ = std::fs::remove_file(lock);
    }
    Some(format!("cannot take lock {}", lock.display()))
}

fn exit_lock(lock: &Path) {
    let text = std::fs::read_to_string(lock).unwrap_or_default();
    if text.split_whitespace().next() == Some(std::process::id().to_string().as_str()) {
        let _ = std::fs::remove_file(lock);
    }
}

// ---------- команда ----------

fn fence(text: &str) -> String {
    let n = Regex::new("`+")
        .expect("regex")
        .find_iter(text)
        .map(|m| m.as_str().len())
        .fold(2, usize::max);
    "`".repeat(n + 1)
}

fn read_text(path: &str) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    String::from_utf8_lossy(body).into_owned()
}

fn run_name(a: &Args, review: bool) -> String {
    if review {
        return "review".to_string();
    }
    let stem = Path::new(a.prompt.as_deref().unwrap_or(""))
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    Regex::new(r"[^\w.-]+")
        .expect("regex")
        .replace_all(&stem, "_")
        .into_owned()
}

fn validate(a: &Args) -> Result<(bool, Vec<String>), Stop> {
    let mode = a.positional.first().map_or("audit", String::as_str);
    if a.positional.len() > 1 || !matches!(mode, "audit" | "review") {
        return Err(usage_err(format!(
            "невідомий режим: {} (audit або review)",
            a.positional.join(" ")
        )));
    }
    let review = mode == "review";
    let mut target: Vec<String> = Vec::new();
    if let Some(c) = &a.commit {
        target.extend(["--commit".to_string(), c.clone()]);
    }
    if let Some(b) = &a.base {
        target.extend(["--base".to_string(), b.clone()]);
    }
    if a.uncommitted {
        target.push("--uncommitted".to_string());
    }
    if review {
        if target.iter().filter(|t| t.starts_with("--")).count() != 1 {
            return Err(usage_err(
                "review потребує рівно одного з -Commit <sha>, -Base <гілка>, -Uncommitted",
            ));
        }
        if !a.embed.is_empty() || a.no_repo || a.freeze {
            return Err(usage_err(
                "-Embed, -NoRepo і -Freeze — параметри аудиту, не review",
            ));
        }
        if a.prompt.is_some() {
            return Err(usage_err(
                "review не приймає -Prompt (Codex CLI відмовляє інструкціям у exec review); питання до коду — режим аудиту: codex-audit -Prompt <файл>",
            ));
        }
    } else {
        if a.prompt.is_none() {
            return Err(usage_err("-Prompt <файл> обов'язковий"));
        }
        if !target.is_empty() {
            return Err(usage_err("-Commit, -Base, -Uncommitted — параметри review"));
        }
        if a.no_repo && a.embed.is_empty() {
            return Err(usage_err(
                "-NoRepo потребує хоча б одного -Embed: самодостатній промпт несе свої документи",
            ));
        }
    }
    for f in a
        .prompt
        .iter()
        .chain(a.embed.iter())
        .filter(|f| !f.is_empty())
    {
        if !Path::new(f).is_file() {
            return Err(usage_err(format!("не файл: {f}")));
        }
    }
    Ok((review, target))
}

/// `kit codex-audit …` у теці `cwd`; `schema` — `tools/assets/codex-findings.schema.json` плагіна.
pub fn run(cwd: &Path, a: &Args, schema: &Path) -> Outcome {
    let mut o = Outcome::default();
    if let Err(s) = run_inner(cwd, a, schema, &mut o.out) {
        o.fail = Some(s);
    }
    o
}

fn run_inner(cwd: &Path, a: &Args, schema: &Path, out: &mut Vec<String>) -> Result<(), Stop> {
    let (review, target) = validate(a)?;
    let profile = Profile::load(cwd)?;
    let cfg = load_config(&profile)?;

    let run_dir = private_dir(&profile, cwd)?.join("codex").join(format!(
        "{}-{}",
        utc_stamp(),
        run_name(a, review)
    ));
    std::fs::create_dir_all(&run_dir).map_err(|e| Stop {
        code: 1,
        message: format!("не створено {}: {e}", run_dir.display()),
    })?;
    let report = match &a.out {
        Some(p) => std::path::absolute(p).map_err(|e| Stop {
            code: 1,
            message: format!("шлях звіту {p}: {e}"),
        })?,
        None => run_dir.join(if review { "report.md" } else { "report.json" }),
    };
    let mut run = RunSpec {
        review,
        target,
        has_prompt: a.prompt.is_some(),
        prompt_file: run_dir.join("prompt.md"),
        events: run_dir.join("events.jsonl"),
        log: run_dir.join("codex.log"),
        report,
        frozen: a.freeze,
        cwd: profile.root.clone(),
    };
    let status_file = run_dir.join("status.json");

    // Друк підсумку: status.json, рядки stdout; код 3 — зупинка з тим самим вердиктом.
    let finish = |run: &RunSpec, v: Verdict, out: &mut Vec<String>| -> Result<(), Stop> {
        let status = J::obj(vec![
            ("mode", J::str(if run.review { "review" } else { "audit" })),
            ("exit", J::Num(v.exit.to_string())),
            ("verdict", J::str(v.text.clone())),
            ("report", J::str(run.report.to_string_lossy())),
            ("events", J::str(run.events.to_string_lossy())),
            ("log", J::str(run.log.to_string_lossy())),
        ]);
        let _ = std::fs::write(&status_file, ojson::to_text(&status));
        out.push(format!("codex-audit: {}", v.text));
        out.push(format!("report: {}", run.report.display()));
        if v.exit != 0 {
            out.push(format!("log: {}", run.log.display()));
            out.push(format!("events: {}", run.events.display()));
            return Err(not_checked(v.text));
        }
        out.push(
            "next: звір кожну знахідку з кодом сам; власнику — лише звірений вердикт".to_string(),
        );
        Ok(())
    };

    if run.has_prompt {
        let mut text = read_text(a.prompt.as_deref().unwrap_or(""))
            .trim_end()
            .to_string();
        if !review {
            for e in &a.embed {
                let body = read_text(e);
                let f = fence(&body);
                text.push_str(&format!(
                    "\n\n## Embedded document: {e}\n\n{f}\n{}\n{f}",
                    body.trim_end()
                ));
            }
            text.push('\n');
            text.push_str(GUARD);
        }
        if text.len() > cfg.max_prompt_bytes {
            return finish(
                &run,
                fail_verdict(format!(
                    "prompt is {} bytes > codex.maxPromptBytes {}; narrow it or split into slices",
                    text.len(),
                    cfg.max_prompt_bytes
                )),
                out,
            );
        }
        std::fs::write(&run.prompt_file, text).map_err(|e| Stop {
            code: 1,
            message: format!("не записано {}: {e}", run.prompt_file.display()),
        })?;
    }

    let lock = lock_file();
    if let Some(why) = enter_lock(&lock) {
        return finish(&run, fail_verdict(why), out);
    }
    let tree = run_dir.join("tree");
    let result = locked(&cfg, &mut run, &profile, &tree, schema, a, &finish, out);
    // Рекурсивне видалення — лише path_safety::remove_directory (#34) і лише всередині теки запуску.
    if run.frozen && tree.exists() {
        let main = profile::main_root(cwd).unwrap_or_else(|_| profile.root.clone());
        match path_safety::assert_safe_work_path(
            &tree,
            &run_dir,
            &main,
            Some(&run_dir),
            "заморожене дерево аудиту",
        )
        .and_then(|()| path_safety::remove_directory(&tree))
        {
            Ok(()) => {}
            Err(e) => eprintln!("codex-audit: WARN {e}"),
        }
    }
    exit_lock(&lock);
    result
}

#[allow(clippy::too_many_arguments)]
fn locked(
    cfg: &Config,
    run: &mut RunSpec,
    profile: &Profile,
    tree: &Path,
    schema: &Path,
    a: &Args,
    finish: &impl Fn(&RunSpec, Verdict, &mut Vec<String>) -> Result<(), Stop>,
    out: &mut Vec<String>,
) -> Result<(), Stop> {
    if run.frozen {
        // Дерево з блобів HEAD (без перетворення кінців рядків і без незакоміченого).
        if let Err(e) = git::export_tree(&profile.root, "HEAD", "", tree) {
            return finish(
                run,
                fail_verdict(format!("cannot export HEAD to a frozen copy: {e}")),
                out,
            );
        }
        run.cwd = tree.to_path_buf();
    }
    let _ = std::fs::remove_file(&run.report);
    if let Some(parent) = run.report.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let r = run_codex(cfg, run, schema);
    if let Some(e) = &r.spawn_error {
        return finish(
            run,
            fail_verdict(format!("cannot start {}: {e}", cfg.bin.display())),
            out,
        );
    }
    let events: Vec<Value> =
        String::from_utf8_lossy(&std::fs::read(&run.events).unwrap_or_default())
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
            .filter(Value::is_object)
            .collect();
    let report = read_text(&run.report.to_string_lossy());
    let v = if run.review {
        review_verdict(&r, &events, &report, &run.cwd)
    } else {
        audit_verdict(&r, &events, &report, !a.no_repo, &run.cwd)
    };
    finish(run, v, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_pwsh_cmd_and_sh() {
        assert_eq!(
            unwrap_shell_command(
                r#""C:\Program Files\PowerShell\7\pwsh.exe" -Command 'Get-Content -LiteralPath note.txt'"#
            ),
            "Get-Content -LiteralPath note.txt"
        );
        assert_eq!(
            unwrap_shell_command(r#"cmd.exe /c "type a.txt""#),
            "type a.txt"
        );
        assert_eq!(unwrap_shell_command("bash -lc 'cat a'"), "cat a");
        assert_eq!(unwrap_shell_command("git diff"), "git diff");
    }

    #[test]
    fn fence_is_longer_than_any_inner_run() {
        assert_eq!(fence("plain"), "```");
        assert_eq!(fence("a ```` b"), "`````");
    }

    #[test]
    fn stamp_has_expected_shape() {
        assert!(Regex::new(r"^\d{8}-\d{6}$").unwrap().is_match(&utc_stamp()));
    }

    #[test]
    fn echo_does_not_read() {
        let cwd = std::env::current_dir().unwrap();
        assert!(!command_reads_tree("echo hello", &cwd));
        assert!(command_reads_tree("git status", &cwd));
        assert!(command_reads_tree("Get-Content Cargo.toml", &cwd));
        assert!(!command_reads_tree(
            "Get-Content C:\\Windows\\win.ini",
            &cwd
        ));
    }
}
