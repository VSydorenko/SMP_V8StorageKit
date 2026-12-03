// Хук Elicitation плагіна — прихована підкоманда `kit.exe elicitation` (`hooks/hooks.json`, #289).
//
// Уніка питає людину про перезапис бази агента `origin` (MCP elicitation): `push` з `force:true` і кроки після
// `sync`/`verify`. Питання зупиняє нічну роботу й тримає спільну базу. Хук відповідає «так» ЛИШЕ коли виконано всі
// умови разом (docs/unica-contract.md F2):
//   1. сервер — Уніка;
//   2. текст — одне з двох відомих питань («Перезаписать базу «X» исходниками набора «S»» чи «База «X» и исходники
//      набора «S» разошлись»);
//   3. `cwd` лежить у репозиторії з `v8storagekit.yaml`, а в накладці цього репозиторію (`v8storagekit.local.yaml`,
//      для linked worktree без накладки — у головному checkout) стоїть `agentBase.autoConfirmOverwrite: true`;
//   4. `X` = `origin`, набір `S` оголошено в `v8project.yaml` воркспейсу маніфесту цього репозиторію, і в ТОМУ САМОМУ
//      воркспейсі оголошено базу `infobases.origin`;
//   5. схема форми зрозуміла: на першому питанні — лише позитивне значення `confirm`, на «разошлись» — лише
//      `overwrite`; `pull` не обирається ніколи.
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
    /// «База «X» и исходники набора «S» разошлись» — `overwrite` / `pull` / `cancel`.
    Diverged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub kind: Kind,
    pub base: String,
    pub source_set: String,
}

/// Розпізнає одне з двох відомих питань; інший текст — `None`.
pub fn parse_question(message: &str) -> Option<Question> {
    let confirm =
        Regex::new(r"Перезаписать\s+базу\s+«([^»]+)»\s+исходниками\s+набора\s+«?([^»?\s]+)")
            .ok()?;
    let diverged =
        Regex::new(r"База\s+«([^»]+)»\s+и\s+исходники\s+набора\s+«([^»]+)»\s+разошлись").ok()?;
    let (kind, caps) = if let Some(c) = confirm.captures(message) {
        (Kind::Confirm, c)
    } else {
        (Kind::Diverged, diverged.captures(message)?)
    };
    Some(Question {
        kind,
        base: caps.get(1)?.as_str().to_string(),
        source_set: caps.get(2)?.as_str().to_string(),
    })
}

/// Чи значення варіанта — «так» для цього питання. `pull` не підходить жодному.
fn accepts(kind: Kind, value: &str) -> bool {
    match kind {
        Kind::Diverged => value == "overwrite",
        Kind::Confirm => matches!(
            value.trim().to_lowercase().as_str(),
            "confirm" | "confirmed" | "yes" | "y" | "ok" | "accept" | "approve" | "да" | "так"
        ),
    }
}

/// Відповідь за схемою форми; `None` — схема незнайома (діалог людині). Кожне поле мусить бути рядком з
/// переліком (`const`/`enum`/`oneOf[].const`), де рівно одне допустиме значення.
pub fn build_content(kind: Kind, schema: &Value) -> Option<Map<String, Value>> {
    let props = schema.get("properties")?.as_object()?;
    if props.is_empty() {
        return None;
    }
    let mut content = Map::new();
    for (key, spec) in props {
        let spec = spec.as_object()?;
        if let Some(t) = spec.get("type")
            && t.as_str()? != "string"
        {
            return None;
        }
        let mut values: Vec<&str> = Vec::new();
        if let Some(c) = spec.get("const") {
            values.push(c.as_str()?);
        }
        if let Some(e) = spec.get("enum") {
            for x in e.as_array()? {
                values.push(x.as_str()?);
            }
        }
        if let Some(o) = spec.get("oneOf") {
            for x in o.as_array()? {
                values.push(x.get("const")?.as_str()?);
            }
        }
        let mut hits: Vec<&str> = values.into_iter().filter(|v| accepts(kind, v)).collect();
        hits.dedup();
        hits.sort_unstable();
        hits.dedup();
        if hits.len() != 1 {
            return None;
        }
        content.insert(key.clone(), Value::String(hits[0].to_string()));
    }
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
    if !server.to_lowercase().contains("unica") {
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

    #[test]
    fn parses_both_questions_and_rejects_others() {
        let q = parse_question("Перезаписать базу «origin» исходниками набора «cfe»?").unwrap();
        assert_eq!(
            (q.kind, q.base.as_str(), q.source_set.as_str()),
            (Kind::Confirm, "origin", "cfe")
        );
        let q = parse_question("База «origin» и исходники набора «cf» разошлись.").unwrap();
        assert_eq!(
            (q.kind, q.base.as_str(), q.source_set.as_str()),
            (Kind::Diverged, "origin", "cf")
        );
        assert!(parse_question("Удалить базу «origin»?").is_none());
        assert!(parse_question("").is_none());
    }

    #[test]
    fn confirm_accepts_only_positive_value() {
        let s = json!({"properties":{"choice":{"type":"string","enum":["confirm","cancel"]}}});
        let c = build_content(Kind::Confirm, &s).unwrap();
        assert_eq!(c["choice"], "confirm");
        // Лише перелік без позитивного — діалог; `pull`/`overwrite` на першому питанні не обираються.
        for e in [json!(["pull", "cancel"]), json!(["overwrite", "pull"])] {
            let s = json!({"properties":{"choice":{"type":"string","enum":e}}});
            assert!(build_content(Kind::Confirm, &s).is_none());
        }
    }

    #[test]
    fn diverged_accepts_only_overwrite_never_pull() {
        let s = json!({"properties":{"choice":{"type":"string","oneOf":[
            {"const":"overwrite","title":"x"},{"const":"pull"},{"const":"cancel"}]}}});
        assert_eq!(
            build_content(Kind::Diverged, &s).unwrap()["choice"],
            "overwrite"
        );
        for e in [json!(["pull", "cancel"]), json!(["confirm", "cancel"])] {
            let s = json!({"properties":{"choice":{"type":"string","enum":e}}});
            assert!(build_content(Kind::Diverged, &s).is_none());
        }
    }

    #[test]
    fn unknown_schema_shapes_go_to_dialog() {
        for s in [
            json!({}),
            json!({"properties":{}}),
            json!({"properties":{"c":{"type":"boolean"}}}),
            json!({"properties":{"c":{"type":"string"}}}),
            json!({"properties":{"c":{"type":"integer","enum":["confirm"]}}}),
            json!({"properties":{"c":{"type":"string","enum":["confirm"]},"d":{"type":"string"}}}),
            json!({"properties":{"c":{"type":"string","enum":["confirm","yes"]}}}),
        ] {
            assert!(build_content(Kind::Confirm, &s).is_none(), "{s}");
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
