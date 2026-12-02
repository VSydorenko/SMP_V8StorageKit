// Версія плагіна, журнал змін, версія проєкту й застарілі імена — перенос tools/lib/KitVersion.psm1 для `kit-setup`
// (хук старту сесії має власний, легший розбір у session_start.rs). Правило версії проєкту — ADR-0020, пара до
// `profile::project_version`. Функції чисті: помилки форми журналу повертаються списком проблем.

use crate::ojson::{self, J};
use crate::profile;
use regex::Regex;
use std::cmp::Ordering;
use std::path::Path;

pub const CHANGELOG_FILE: &str = "CHANGELOG.md";
pub const PLUGIN_FILE: &str = ".claude-plugin/plugin.json";
pub const PROFILE_FILE: &str = ".agents/kit.profile.json";
const DEFAULT_PROJECT_VERSION: &str = "0.1.0";
const CHANGES_HEADING: &str = "Що змінилось";
const STEPS_HEADING: &str = "Чекліст оновлення проєкту";
const NO_ACTION: &str = "Нічого робити не треба.";

/// Збій читання: текст причини (код виходу — «не перевірено», 3).
pub type NotChecked = String;

#[derive(Debug, Clone)]
pub struct Entry {
    pub version: Option<String>,
    pub date: Option<String>,
    pub line: usize,
    pub changes: Vec<String>,
    pub steps: Vec<String>,
    pub no_action: bool,
    sections: Vec<&'static str>,
}

#[derive(Debug, Clone)]
pub struct Problem {
    pub line: usize,
    pub what: String,
}

pub struct PluginInfo {
    pub version: String,
    pub entries: Vec<Entry>,
    pub problems: Vec<Problem>,
}

/// Рівно x.y.z з цифр (ASCII); переповнення Int32 — як не версія.
pub fn parse_version(s: &str) -> Option<(i32, i32, i32)> {
    if profile::is_version(s) {
        profile::parse_version(s)
    } else {
        None
    }
}

pub fn is_semver(s: &str) -> bool {
    parse_version(s).is_some()
}

/// -1 / 0 / 1; не-семвер — помилка з текстом, як виняток PowerShell.
pub fn compare(a: &str, b: &str) -> Result<Ordering, String> {
    let x = parse_version(a).ok_or_else(|| format!("не версія x.y.z: {a}"))?;
    let y = parse_version(b).ok_or_else(|| format!("не версія x.y.z: {b}"))?;
    Ok(x.cmp(&y))
}

/// Текст файла для розбору JSON: UTF-8, BOM знімається, коментарі `//` і `/* */` дозволені (як у шарах профілю).
pub fn read_text_lossy(path: &Path) -> std::io::Result<String> {
    Ok(decode_text(&std::fs::read(path)?))
}

/// Байти → текст, як `File.ReadAllText`: BOM UTF-8, UTF-16 (LE/BE) знімається й враховується; без BOM — UTF-8.
pub fn decode_text(bytes: &[u8]) -> String {
    let utf16 = |b: &[u8], le: bool| -> String {
        let units: Vec<u16> = b
            .chunks(2)
            .filter(|c| c.len() == 2)
            .map(|c| {
                if le {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(b) = bytes.strip_prefix(b"\xFF\xFE") {
        utf16(b, true)
    } else if let Some(b) = bytes.strip_prefix(b"\xFE\xFF") {
        utf16(b, false)
    } else {
        let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        String::from_utf8_lossy(body).into_owned()
    }
}

pub fn parse_json_file_text(text: &str) -> Result<J, String> {
    ojson::parse(&profile::strip_json_comments(text))
}

fn name_of_plugin(dir: &Path) -> Option<String> {
    let text = read_text_lossy(&dir.join(PLUGIN_FILE)).ok()?;
    let j = parse_json_file_text(&text).ok()?;
    match j.get("name")? {
        J::Str(s) => Some(s.clone()),
        _ => None,
    }
}

/// Чи `root` — сам плагін (головний checkout чи worktree): тоді версія проєкту не має сенсу.
pub fn is_plugin_repo(root: &Path, plugin_root: &Path) -> bool {
    match (name_of_plugin(root), name_of_plugin(plugin_root)) {
        (Some(a), Some(b)) => !a.is_empty() && a.eq_ignore_ascii_case(&b),
        _ => false,
    }
}

fn regex_heading() -> Regex {
    Regex::new(r"^## (\S+) — (\S+)\s*$").expect("regex")
}

/// Записи журналу згори вниз і проблеми форми (`Read-KitChangelog`).
pub fn read_changelog(path: &Path) -> (Vec<Entry>, Vec<Problem>) {
    let mut problems = Vec::new();
    if !path.is_file() {
        problems.push(Problem {
            line: 1,
            what: format!("{CHANGELOG_FILE} відсутній"),
        });
        return (Vec::new(), problems);
    }
    let text = read_text_lossy(path).unwrap_or_default();
    parse_changelog(&text)
}

pub fn parse_changelog(text: &str) -> (Vec<Entry>, Vec<Problem>) {
    let heading = regex_heading();
    let date_rx = Regex::new(r"^\d{4}-\d{2}-\d{2}$").expect("regex");
    let step_rx = Regex::new(r"^- \[[ xX]\] (.+)$").expect("regex");
    let mut problems: Vec<Problem> = Vec::new();
    let mut entries: Vec<Entry> = Vec::new();
    let mut section: Option<&'static str> = None;
    let mut have_entry = false;
    for (idx, raw) in text.split('\n').enumerate() {
        let n = idx + 1;
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let line = raw.trim_end();
        if line.starts_with("## ") {
            if !have_entry && !is_numbered_heading(line) {
                continue;
            }
            let m = heading.captures(line);
            let (version, date) = match &m {
                Some(c) => (Some(c[1].to_string()), Some(c[2].to_string())),
                None => (None, None),
            };
            entries.push(Entry {
                version: version.clone(),
                date: date.clone(),
                line: n,
                changes: Vec::new(),
                steps: Vec::new(),
                no_action: false,
                sections: Vec::new(),
            });
            have_entry = true;
            section = None;
            let ok = m.is_some()
                && version.as_deref().is_some_and(is_semver)
                && date.as_deref().is_some_and(|d| date_rx.is_match(d));
            if !ok {
                problems.push(Problem {
                    line: n,
                    what: "заголовок запису має бути \"## <x.y.z> — <РРРР-ММ-ДД>\"".to_string(),
                });
            }
            continue;
        }
        if !have_entry {
            continue;
        }
        let entry = entries.last_mut().expect("entry");
        if let Some(rest) = line.strip_prefix("### ") {
            let name = rest.trim();
            let lower = name.to_lowercase();
            section = if lower == CHANGES_HEADING.to_lowercase() {
                Some("changes")
            } else if lower == STEPS_HEADING.to_lowercase() {
                Some("steps")
            } else {
                None
            };
            match section {
                None => problems.push(Problem {
                    line: n,
                    what: format!(
                        "невідомий розділ \"{name}\" — лише \"### {CHANGES_HEADING}\" або \"### {STEPS_HEADING}\""
                    ),
                }),
                Some(s) => {
                    if !entry.sections.contains(&s) {
                        entry.sections.push(s);
                    }
                }
            }
            continue;
        }
        let Some(sec) = section else { continue };
        if line.trim().is_empty() {
            continue;
        }
        if sec == "changes" {
            if let Some(rest) = line.strip_prefix("- ") {
                entry.changes.push(rest.trim().to_string());
            }
            continue;
        }
        if let Some(c) = step_rx.captures(line) {
            entry.steps.push(c[1].trim().to_string());
        } else if line.trim().to_lowercase() == NO_ACTION.to_lowercase() {
            entry.no_action = true;
        } else {
            problems.push(Problem {
                line: n,
                what: format!("рядок чекліста має бути \"- [ ] <одна дія>\" або \"{NO_ACTION}\""),
            });
        }
    }
    for e in &entries {
        let v = e.version.clone().unwrap_or_default();
        if !e.sections.contains(&"changes") {
            problems.push(Problem {
                line: e.line,
                what: format!("{v}: немає розділу \"### {CHANGES_HEADING}\""),
            });
        }
        if !e.sections.contains(&"steps") {
            problems.push(Problem {
                line: e.line,
                what: format!("{v}: немає розділу \"### {STEPS_HEADING}\""),
            });
        } else if !e.steps.is_empty() && e.no_action {
            problems.push(Problem {
                line: e.line,
                what: format!("{v}: у чеклісті є і пункти, і \"{NO_ACTION}\" — лиши одне"),
            });
        } else if e.steps.is_empty() && !e.no_action {
            problems.push(Problem {
                line: e.line,
                what: format!("{v}: порожній чекліст — додай \"- [ ] …\" або \"{NO_ACTION}\""),
            });
        }
    }
    // Новий запис — зверху: версії строго спадають.
    for i in 1..entries.len() {
        let (a, b) = (&entries[i - 1], &entries[i]);
        if let (Some(av), Some(bv)) = (&a.version, &b.version)
            && is_semver(av)
            && is_semver(bv)
            && matches!(compare(av, bv), Ok(Ordering::Less | Ordering::Equal))
        {
            problems.push(Problem {
                line: b.line,
                what: format!(
                    "{bv} не нижча за {av} — найновіший запис зверху, кожна версія один раз"
                ),
            });
        }
    }
    (entries, problems)
}

/// `^## \d` — .NET `\d` (Unicode-цифра) одразу після `## `.
fn is_numbered_heading(line: &str) -> bool {
    line.strip_prefix("## ")
        .and_then(|r| r.chars().next())
        .is_some_and(|c| c.is_ascii_digit())
}

/// Версія плагіна й журнал із теки плагіна. Немає `plugin.json` — «не перевірено».
pub fn plugin_info(plugin_root: &Path) -> Result<PluginInfo, NotChecked> {
    let pj = plugin_root.join(PLUGIN_FILE);
    if !pj.is_file() {
        return Err(format!("немає {PLUGIN_FILE} у {}", plugin_root.display()));
    }
    let shown = pj.display().to_string().replace('/', "\\");
    let text = read_text_lossy(&pj).map_err(|e| format!("не читається {shown}: {e}"))?;
    let j = parse_json_file_text(&text).map_err(|e| format!("не читається {shown}: {e}"))?;
    let version = match j.get("version") {
        Some(J::Str(s)) => s.clone(),
        Some(J::Num(s)) => s.clone(),
        Some(J::Bool(b)) => if *b { "True" } else { "False" }.to_string(),
        _ => String::new(),
    };
    let (entries, problems) = read_changelog(&plugin_root.join(CHANGELOG_FILE));
    Ok(PluginInfo {
        version,
        entries,
        problems,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    None,
    Default,
    Profile,
    Invalid,
}

impl Source {
    pub fn name(&self) -> &'static str {
        match self {
            Source::None => "none",
            Source::Default => "default",
            Source::Profile => "profile",
            Source::Invalid => "invalid",
        }
    }
}

pub struct ProjectVersion {
    pub version: Option<String>,
    pub source: Source,
    pub error: Option<String>,
}

fn ps_text(v: &J) -> String {
    match v {
        J::Str(s) => s.clone(),
        J::Num(n) => n.clone(),
        J::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        J::Null => String::new(),
        _ => "System.Collections.Hashtable".to_string(),
    }
}

/// Значення поля `version` секції `name` (без урахування регістру); None — секції чи поля немає чи воно null.
pub fn section_version<'a>(data: &'a J, name: &str) -> Option<&'a J> {
    let sec = data.get(name)?;
    match sec.get("version")? {
        J::Null => None,
        v => Some(v),
    }
}

/// Версія проєкту з профілю (`Get-KitProjectVersion`): profile — поле є; default — профіль без поля (0.1.0);
/// none — профілю немає; invalid — поле не x.y.z або профіль не читається.
pub fn project_version(root: &Path) -> ProjectVersion {
    let path = root.join(PROFILE_FILE);
    if !path.is_file() {
        return ProjectVersion {
            version: None,
            source: Source::None,
            error: None,
        };
    }
    // Порожній (чи лише з пробілами) профіль — як `ConvertFrom-Json` без даних: версії немає, не помилка.
    let parsed = read_text_lossy(&path)
        .map_err(|e| e.to_string())
        .and_then(|t| {
            if t.trim().is_empty() {
                Ok(J::Null)
            } else {
                parse_json_file_text(&t)
            }
        });
    let data = match parsed {
        Ok(d) => d,
        Err(e) => {
            return ProjectVersion {
                version: None,
                source: Source::Invalid,
                error: Some(format!("не читається {PROFILE_FILE}: {e}")),
            };
        }
    };
    if let Some(v) = section_version(&data, "v8storagekit") {
        return match v {
            J::Str(s) if is_semver(s) => ProjectVersion {
                version: Some(s.clone()),
                source: Source::Profile,
                error: None,
            },
            other => ProjectVersion {
                version: None,
                source: Source::Invalid,
                error: Some(format!(
                    "v8storagekit.version \"{}\" у {PROFILE_FILE} не є x.y.z",
                    ps_text(other)
                )),
            },
        };
    }
    if let Some(J::Str(s)) = section_version(&data, "kit")
        && let Some((major, _, _)) = parse_version(s)
        && major >= 1
    {
        return ProjectVersion {
            version: Some(s.clone()),
            source: Source::Profile,
            error: None,
        };
    }
    ProjectVersion {
        version: Some(DEFAULT_PROJECT_VERSION.to_string()),
        source: Source::Default,
        error: None,
    }
}

pub struct ManifestVersion {
    pub present: bool,
    pub value: String,
}

/// Рядок `kitVersion` верхнього рівня `v8storagekit.yaml` без YAML-модуля (ADR-0002).
pub fn manifest_version(root: &Path) -> ManifestVersion {
    let none = ManifestVersion {
        present: false,
        value: String::new(),
    };
    let path = root.join("v8storagekit.yaml");
    let Ok(text) = read_text_lossy(&path) else {
        return none;
    };
    let rx = Regex::new(r"(?m)^kitVersion[ \t]*:[ \t]*([^\r\n]*)").expect("regex");
    let Some(c) = rx.captures(&text) else {
        return none;
    };
    let cm = Regex::new(r"(^|\s)#.*$").expect("regex");
    let mut v = cm.replace(&c[1], "").trim().to_string();
    let q = v.len() >= 2
        && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')));
    if q {
        v = v[1..v.len() - 1].to_string();
    }
    ManifestVersion {
        present: true,
        value: v,
    }
}

pub struct ObsoleteNames {
    pub skills: Vec<(String, String)>,
    pub commands: Vec<(String, String)>,
    pub unica_tools: Vec<String>,
}

/// Застарілі імена з `tools/assets/obsolete-names.json`. Немає чи не читається — «не перевірено».
pub fn obsolete_names(plugin_root: &Path) -> Result<ObsoleteNames, NotChecked> {
    let path = plugin_root
        .join("tools")
        .join("assets")
        .join("obsolete-names.json");
    let shown = path.display().to_string().replace('/', "\\");
    if !path.is_file() {
        return Err(format!(
            "немає tools/assets/obsolete-names.json у {}",
            plugin_root.display()
        ));
    }
    let text = read_text_lossy(&path).map_err(|e| format!("не читається {shown}: {e}"))?;
    let d = parse_json_file_text(&text).map_err(|e| format!("не читається {shown}: {e}"))?;
    for k in ["skills", "commands", "unicaTools"] {
        if !d.is_obj() || d.get(k).is_none() {
            return Err(format!("у {shown} немає поля {k}"));
        }
    }
    let pairs = |j: &J| -> Vec<(String, String)> {
        match j {
            J::Obj(p) => p.iter().map(|(k, v)| (k.clone(), ps_text(v))).collect(),
            _ => Vec::new(),
        }
    };
    Ok(ObsoleteNames {
        skills: pairs(d.get("skills").expect("skills")),
        commands: pairs(d.get("commands").expect("commands")),
        unica_tools: match d.get("unicaTools").expect("unicaTools") {
            J::Arr(a) => a.iter().map(ps_text).collect(),
            other => vec![ps_text(other)],
        },
    })
}

/// Записи з версіями в (From, To], від старшого до новішого — порядок виконання.
pub fn pending_entries<'a>(
    entries: &'a [Entry],
    from: &str,
    to: &str,
) -> Result<Vec<&'a Entry>, String> {
    let mut out: Vec<&Entry> = Vec::new();
    for e in entries {
        let Some(v) = e.version.as_deref().filter(|v| is_semver(v)) else {
            continue;
        };
        if compare(v, from)? == Ordering::Greater && compare(v, to)? != Ordering::Greater {
            out.push(e);
        }
    }
    out.sort_by_key(|e| e.version.as_deref().and_then(parse_version));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changelog_entry_and_problems() {
        let text = "# Журнал\n\n## 2.0.2 — 2026-01-02\n\n### Що змінилось\n\n- щось\n\n### Чекліст оновлення проєкту\n\n- [ ] крок\n\n## 2.0.2 — 2026-01-01\n\n### Що змінилось\n\n- ще\n\n### Чекліст оновлення проєкту\n\nНічого робити не треба.\n";
        let (entries, problems) = parse_changelog(text);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].steps, vec!["крок"]);
        assert!(entries[1].no_action);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].what.contains("не нижча"));
    }

    #[test]
    fn compare_rejects_non_semver() {
        assert!(compare("1.0", "1.0.0").is_err());
        assert_eq!(compare("1.2.3", "1.10.0"), Ok(Ordering::Less));
    }
}
