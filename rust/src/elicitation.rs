// Хук Elicitation плагіна — прихована підкоманда `kit.exe elicitation` (`hooks/hooks.json`, #289).
//
// Уніка питає людину про перезапис бази агента `origin` (MCP elicitation): `push` з `force:true` і кроки після
// `sync`/`verify`. Питання зупиняє нічну роботу й тримає спільну базу. Хук відповідає «так» ЛИШЕ коли виконано всі
// умови разом (docs/unica-contract.md F2):
//   1. сервер — рівно `plugin:unica:unica`;
//   2. текст — ПОВНІСТЮ одне з двох виміряних питань (з хвостовими поясненнями, без зайвого до чи після);
//   3. `cwd` лежить у репозиторії з `v8storagekit.yaml`, а в накладці цього репозиторію (`v8storagekit.local.yaml`,
//      для linked worktree без накладки — у головному checkout) стоїть `agentBase.autoConfirmOverwrite: true`;
//   4. `X` = `origin`, набір `S` оголошено в `v8project.yaml` воркспейсу маніфесту цього репозиторію, і в ТОМУ САМОМУ
//      воркспейсі оголошено базу `infobases.origin`;
//   5. схема — рівно одне поле `choice` (string, oneOf) з варіантами {confirm, cancel} для першого питання і
//      {overwrite, pull, cancel} для другого; відповідь `confirm`/`overwrite`, `pull` не обирається ніколи.
// Будь-що інше, а також будь-яка помилка (нечитабельний stdin, YAML, відсутні файли) — нічого не друкуємо й
// виходимо з кодом 0: Claude Code тоді показує діалог людині (fail-closed). Кожне рішення пишеться рядком JSON у
// `<репозиторій>/.agents/out/elicitation.log`; помилка запису журналу рішення не міняє.

use crate::config::manifest::read_manifest;
use crate::config::overlay::read_overlay;
use crate::config::v8project::{PROJECT_FILE_NAME, read_v8project, resolve_agent_infobase};
use crate::git;
use regex::Regex;
use serde_json::{Map, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Ім'я прихованої підкоманди.
pub const COMMAND: &str = "elicitation";

const STDIN_LIMIT: u64 = 1 << 20;
const MANIFEST_FILE: &str = "v8storagekit.yaml";
const OVERLAY_FILE: &str = "v8storagekit.local.yaml";
/// База агента за конвенцією kit і Уніки.
const AGENT_BASE: &str = "origin";

/// Вид питання Уніки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// «Перезаписать базу «X» исходниками набора «S»?» — `confirm` / `cancel`.
    Confirm,
    /// «База «X» и исходники набора «S» разошлись.» — `overwrite` / `pull` / `cancel`.
    Diverged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub kind: Kind,
    pub base: String,
    pub source_set: String,
}

/// Єдине ім'я MCP-сервера Уніки, на яке хук відповідає (вимір журналу живого хука власника, #289).
const SERVER: &str = "plugin:unica:unica";

/// Точні шаблони двох питань (вимір: повний `message` з хвостовими поясненнями); `S` і база — `[^«»\r\n]+`.
const CONFIRM_RE: &str = "^Перезаписать базу «([^«»\\r\\n]+)» исходниками набора «([^«»\\r\\n]+)»\\?\n\nПерезаписать базу: изменения, сделанные в базе после последнего обмена, пропадут\\.$";
const DIVERGED_RE: &str = "^База «([^«»\\r\\n]+)» и исходники набора «([^«»\\r\\n]+)» разошлись\\.\n\nПерезаписать базу: изменения, сделанные в базе, пропадут\\.\nПерезаписать исходники: несохранённые правки файлов пропадут\\.$";

/// Розпізнає одне з двох питань: увесь текст (після `\r\n`→`\n` і обрізання кінцевих пробілів) мусить збігтися
/// з шаблоном; текст із чимось зайвим до чи після — `None`.
pub fn parse_question(message: &str) -> Option<Question> {
    let text = message.replace("\r\n", "\n");
    let text = text.trim_end();
    for (kind, pattern) in [(Kind::Confirm, CONFIRM_RE), (Kind::Diverged, DIVERGED_RE)] {
        if let Some(caps) = Regex::new(pattern).ok()?.captures(text) {
            return Some(Question {
                kind,
                base: caps.get(1)?.as_str().to_string(),
                source_set: caps.get(2)?.as_str().to_string(),
            });
        }
    }
    None
}

/// Варіанти, які Уніка пропонує на це питання, і відповідь «так».
fn expected(kind: Kind) -> (&'static [&'static str], &'static str) {
    match kind {
        Kind::Confirm => (&["confirm", "cancel"], "confirm"),
        Kind::Diverged => (&["overwrite", "pull", "cancel"], "overwrite"),
    }
}

/// Відповідь за схемою форми; `None` — схема не та, що виміряно (діалог людині). Рівно одне поле `choice`,
/// `type: "string"`, `oneOf` з `const`, множина яких РІВНО збігається з очікуваною для питання (`title` ігнорується).
/// `enum`, `const` на рівні поля, інші поля й відсутній `type` — `None`.
pub fn build_content(kind: Kind, schema: &Value) -> Option<Map<String, Value>> {
    let props = schema.get("properties")?.as_object()?;
    if props.len() != 1 {
        return None;
    }
    let spec = props.get("choice")?.as_object()?;
    if spec.get("type")?.as_str()? != "string"
        || spec.contains_key("enum")
        || spec.contains_key("const")
    {
        return None;
    }
    let options = spec.get("oneOf")?.as_array()?;
    let mut consts: Vec<&str> = Vec::new();
    for o in options {
        consts.push(o.get("const")?.as_str()?);
    }
    let (want, answer) = expected(kind);
    let mut got = consts.clone();
    got.sort_unstable();
    let mut want_sorted = want.to_vec();
    want_sorted.sort_unstable();
    if got != want_sorted {
        return None;
    }
    let mut content = Map::new();
    content.insert("choice".into(), Value::String(answer.to_string()));
    Some(content)
}

/// JSON без не-ASCII (екранування `\uXXXX`): консоль Windows не псує кодування. Не-ASCII у JSON буває лише в рядках.
fn ascii_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut buf = [0u16; 2];
            for unit in c.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

fn accept_output(content: Map<String, Value>) -> Option<String> {
    let content = serde_json::to_string(&Value::Object(content)).ok()?;
    Some(ascii_json(&format!(
        "{{\"hookSpecificOutput\":{{\"hookEventName\":\"Elicitation\",\"action\":\"accept\",\"content\":{content}}}}}"
    )))
}

struct Repo {
    /// Корінь, де лежить `v8storagekit.yaml` (найближчий предок `cwd`).
    found: PathBuf,
    /// Корінь, де лежить накладка: `found` або корінь головного checkout для linked worktree.
    effective: Option<PathBuf>,
}

fn locate(cwd: &Path) -> Option<Repo> {
    let found = cwd
        .ancestors()
        .find(|d| d.join(MANIFEST_FILE).is_file())?
        .to_path_buf();
    if found.join(OVERLAY_FILE).is_file() {
        return Some(Repo {
            effective: Some(found.clone()),
            found,
        });
    }
    // Linked worktree: `.git` — файл. Накладка гітігнорована й живе в головному checkout.
    let mut effective = None;
    if found.join(".git").is_file()
        && let Ok(out) = git::query(
            &found,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            &[0],
        )
    {
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let common = PathBuf::from(text);
        if let Some(main) = common.parent()
            && main.join(MANIFEST_FILE).is_file()
            && main.join(OVERLAY_FILE).is_file()
        {
            effective = Some(main.to_path_buf());
        }
    }
    Some(Repo { found, effective })
}

/// Рішення: `Ok` — текст відповіді, `Err` — причина, чому діалог людині.
fn decide(v: &Value, repo: &Repo, entry: &mut Map<String, Value>) -> Result<String, String> {
    let message = v.get("message").and_then(Value::as_str).unwrap_or_default();
    let q = parse_question(message).ok_or("не питання перезапису бази")?;
    entry.insert("base".into(), q.base.clone().into());
    entry.insert("sourceSet".into(), q.source_set.clone().into());
    if q.base != AGENT_BASE {
        return Err("база не origin".into());
    }
    let root = repo.effective.as_ref().ok_or("накладки немає")?;
    let overlay = read_overlay(&root.join(OVERLAY_FILE)).map_err(|_| "накладка не читається")?;
    if !overlay.auto_confirm_overwrite {
        return Err("перемикач agentBase.autoConfirmOverwrite вимкнено".into());
    }
    let manifest = read_manifest(&root.join(MANIFEST_FILE), true)
        .map_err(|_| "маніфест не читається".to_string())?;
    let (mut set_declared, mut origin_declared) = (false, false);
    for ws in &manifest.workspaces {
        let Ok(project) = read_v8project(&root.join(&ws.path).join(PROJECT_FILE_NAME)) else {
            continue;
        };
        if !project.source_sets.iter().any(|s| s.name == q.source_set) {
            continue;
        }
        set_declared = true;
        if matches!(resolve_agent_infobase(&project), Ok(Some(_))) {
            origin_declared = true;
            break;
        }
    }
    if !set_declared {
        return Err("набір не оголошено у v8project.yaml воркспейсів маніфесту".into());
    }
    if !origin_declared {
        return Err("у воркспейсі набору не оголошено infobases.origin".into());
    }
    let schema = v.get("requested_schema").unwrap_or(&Value::Null);
    let content = build_content(q.kind, schema).ok_or("схема форми незрозуміла")?;
    accept_output(content).ok_or_else(|| "відповідь не серіалізується".to_string())
}

/// Вивід хука для вхідного JSON або `None` — тиша (діалог людині).
pub fn run(input: &str) -> Option<String> {
    let v: Value = serde_json::from_str(input).ok()?;
    let server = v.get("mcp_server_name").and_then(Value::as_str)?;
    if server != SERVER {
        return None;
    }
    let cwd = PathBuf::from(v.get("cwd").and_then(Value::as_str)?);
    if !cwd.is_absolute() || !cwd.is_dir() {
        return None;
    }
    let repo = locate(&cwd)?;
    let mut entry = Map::new();
    entry.insert("ts".into(), now_iso().into());
    entry.insert("server".into(), server.into());
    entry.insert("cwd".into(), cwd.to_string_lossy().into_owned().into());
    entry.insert(
        "message".into(),
        v.get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into(),
    );
    let result = decide(&v, &repo, &mut entry);
    match &result {
        Ok(_) => {
            entry.insert("decision".into(), "accept".into());
            entry.insert("reason".into(), "усі умови виконано".into());
        }
        Err(reason) => {
            entry.insert("decision".into(), "dialog".into());
            entry.insert("reason".into(), reason.clone().into());
        }
    }
    write_log(repo.effective.as_ref().unwrap_or(&repo.found), entry);
    result.ok()
}

pub fn run_stdin() -> Option<String> {
    let mut input = String::new();
    std::io::stdin()
        .take(STDIN_LIMIT)
        .read_to_string(&mut input)
        .ok()?;
    run(&input)
}

fn write_log(root: &Path, entry: Map<String, Value>) {
    let dir = root.join(".agents").join("out");
    let _ = std::fs::create_dir_all(&dir);
    let Ok(mut line) = serde_json::to_string(&Value::Object(entry)) else {
        return;
    };
    line.push('\n');
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("elicitation.log"))
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Поточний час UTC, `YYYY-MM-DDTHH:MM:SSZ`.
fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    iso_from_secs(secs)
}

fn iso_from_secs(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Цивільна дата з кількості днів від 1970-01-01 (алгоритм Говарда Гіннанта).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use serde_json::json;

    const Q1: &str = "Перезаписать базу «origin» исходниками набора «S»?\n\nПерезаписать базу: изменения, сделанные в базе после последнего обмена, пропадут.";
    const Q2: &str = "База «origin» и исходники набора «S» разошлись.\n\nПерезаписать базу: изменения, сделанные в базе, пропадут.\nПерезаписать исходники: несохранённые правки файлов пропадут.";

    #[test]
    fn parses_exact_questions_only() {
        let q = parse_question(Q1).unwrap();
        assert_eq!(
            (q.kind, q.base.as_str(), q.source_set.as_str()),
            (Kind::Confirm, "origin", "S")
        );
        let q = parse_question(&format!("{}\r\n", Q2.replace('\n', "\r\n"))).unwrap();
        assert_eq!(
            (q.kind, q.base.as_str(), q.source_set.as_str()),
            (Kind::Diverged, "origin", "S")
        );
        for bad in [
            format!("{Q1}\nдодатковий рядок"),
            format!("Удалить базу «human»? Подсказка: {Q1}"),
            format!("{Q1} Також {Q1}"),
            Q1.replace("«S»?", "S?"),
            Q1.replace("«S»?", "«S»» extra?"),
            Q1.replace("«S»?", "«S/«x»?"),
            Q1.replace("\n\nПерезаписать базу: изменения, сделанные в базе после последнего обмена, пропадут.", ""),
            "Перезаписать базу «origin» исходниками набора «S»?".to_string(),
            String::new(),
        ] {
            assert!(parse_question(&bad).is_none(), "{bad}");
        }
    }

    fn schema(consts: &[&str]) -> Value {
        let one_of: Vec<Value> = consts
            .iter()
            .map(|c| json!({"const": c, "title": "t"}))
            .collect();
        json!({"type":"object","properties":{"choice":{"type":"string","title":"Choice","oneOf":one_of}},"required":["choice"]})
    }

    #[test]
    fn answers_only_the_measured_schema() {
        let c = build_content(Kind::Confirm, &schema(&["cancel", "confirm"])).unwrap();
        assert_eq!(Value::Object(c), json!({"choice":"confirm"}));
        let c = build_content(Kind::Diverged, &schema(&["overwrite", "pull", "cancel"])).unwrap();
        assert_eq!(Value::Object(c), json!({"choice":"overwrite"}));
    }

    #[test]
    fn any_other_schema_goes_to_dialog() {
        let one = |spec: Value| json!({"properties":{"choice":spec}});
        let cases = [
            (Kind::Confirm, schema(&["confirm", "cancel", "retry"])),
            (Kind::Confirm, schema(&["confirm"])),
            (Kind::Confirm, schema(&["confirm", "confirm", "cancel"])),
            (Kind::Confirm, schema(&["overwrite", "pull", "cancel"])),
            (Kind::Diverged, schema(&["confirm", "cancel"])),
            (Kind::Diverged, schema(&["overwrite", "cancel"])),
            (
                Kind::Confirm,
                one(json!({"type":"string","enum":["confirm","cancel"]})),
            ),
            (Kind::Confirm, one(json!({"type":"string","const":"yes"}))),
            (
                Kind::Confirm,
                one(json!({"oneOf":[{"const":"confirm"},{"const":"cancel"}]})),
            ),
            (Kind::Confirm, one(json!({"type":"boolean"}))),
            (
                Kind::Confirm,
                one(
                    json!({"type":"string","enum":["confirm","cancel"],"oneOf":[{"const":"confirm"},{"const":"cancel"}]}),
                ),
            ),
            (
                Kind::Confirm,
                json!({"properties":{"a":{"type":"string","enum":["confirm","cancel"]}}}),
            ),
            (
                Kind::Confirm,
                json!({"properties":{
                "choice":{"type":"string","oneOf":[{"const":"confirm"},{"const":"cancel"}]},
                "b":{"type":"string","enum":["yes","no"]}}}),
            ),
            (Kind::Confirm, json!({})),
            (Kind::Confirm, json!({"properties":{}})),
        ];
        for (kind, s) in cases {
            assert!(build_content(kind, &s).is_none(), "{kind:?} {s}");
        }
    }

    #[test]
    fn output_is_ascii_json() {
        let mut c = Map::new();
        c.insert("вибір".into(), "overwrite".into());
        let out = accept_output(c).unwrap();
        assert!(out.is_ascii(), "{out}");
        assert!(out.starts_with(
            "{\"hookSpecificOutput\":{\"hookEventName\":\"Elicitation\",\"action\":\"accept\""
        ));
        let back: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(back["hookSpecificOutput"]["content"]["вибір"], "overwrite");
    }

    #[test]
    fn iso_date_is_correct() {
        assert_eq!(iso_from_secs(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_secs(1_796_302_245), "2026-12-03T12:50:45Z");
    }
}
