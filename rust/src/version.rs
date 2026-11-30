// Версія плагіна й журнал змін (порт tools/lib/KitVersion.psm1; ADR-0020; спека фази 4 §5.1.4).
//
// Плагін читається з кешу споживача, тож оновлення діє одразу скрізь, а проєкт, підключений раніше, не знає, що
// відстав. Версія плагіна — `.claude-plugin/plugin.json`; версія проєкту — `v8storagekit.version` у
// `.agents/kit.profile.json` (за правилом `profile::project_version`); що зробити при оновленні — чекліст запису в
// `CHANGELOG.md`. Тут єдиний розбір формату для хука старту сесії й (в R5) `kit-scan`.
//
// Функції не друкують і не панікують: помилка форми журналу — значення (`Problem`), «не перевірено» — `Err`.
// Регулярних виразів немає: усі форми — прості префікси й роздільники, розбір вручну.

use crate::profile::{
    ProjectVersion, is_version, parse_version, project_version, strip_json_comments,
};
use std::path::Path;

const CHANGES_HEADING: &str = "Що змінилось";
const STEPS_HEADING: &str = "Чекліст оновлення проєкту";
const NO_ACTION: &str = "Нічого робити не треба.";
/// Проєкти, підключені до появи версій, поля не мають: це стан першого підключення.
const DEFAULT_PROJECT_VERSION: &str = "0.1.0";
const PROFILE_FILE: &str = ".agents/kit.profile.json";
const PLUGIN_FILE: &str = ".claude-plugin/plugin.json";

/// Запис журналу. `version`/`date` — None, коли заголовок не за формою (тоді є й проблема).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub version: Option<String>,
    pub date: Option<String>,
    pub line: usize,
    pub changes: Vec<String>,
    pub steps: Vec<String>,
    pub no_action: bool,
}

/// Проблема форми журналу: номер рядка (з 1) і що не так.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub line: usize,
    pub what: String,
}

#[derive(Debug, Default)]
pub struct Changelog {
    pub entries: Vec<Entry>,
    pub problems: Vec<Problem>,
}

/// Версія як кортеж лише для рівно x.y.z (переповнення — None).
fn semver(v: &str) -> Option<(i32, i32, i32)> {
    if is_version(v) {
        parse_version(v)
    } else {
        None
    }
}

fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            _ => c.is_ascii_digit(),
        })
}

/// `^## (\S+) — (\S+)\s*$` для вже обрізаного справа рядка: (версія, дата).
fn split_heading(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix("## ")?;
    let end = rest.find(char::is_whitespace)?;
    let (ver, tail) = rest.split_at(end);
    let date = tail.strip_prefix(" — ")?;
    if ver.is_empty() || date.is_empty() || date.contains(char::is_whitespace) {
        return None;
    }
    Some((ver, date))
}

/// `^- \[[ xX]\] (.+)$` — текст пункту.
fn step_text(line: &str) -> Option<&str> {
    ["- [ ] ", "- [x] ", "- [X] "]
        .iter()
        .find_map(|p| line.strip_prefix(p))
        .filter(|t| !t.is_empty())
}

/// Записи журналу згори вниз і проблеми форми. Вступ файла (до першого `## <цифра>`) — опис формату зі своїми
/// заголовками, не запис.
pub fn read_changelog_text(text: &str) -> Changelog {
    #[derive(PartialEq, Clone, Copy)]
    enum Section {
        Changes,
        Steps,
    }
    struct Work {
        entry: Entry,
        has_changes: bool,
        has_steps: bool,
    }
    let mut works: Vec<Work> = Vec::new();
    let mut problems: Vec<Problem> = Vec::new();
    let mut section: Option<Section> = None;

    for (i, raw) in text.split('\n').enumerate() {
        let n = i + 1;
        let line = raw.trim_end();
        if let Some(after) = line.strip_prefix("## ") {
            let starts_digit = after.chars().next().is_some_and(|c| c.is_ascii_digit());
            if works.is_empty() && !starts_digit {
                continue;
            }
            let parsed = split_heading(line);
            let (version, date) = match parsed {
                Some((v, d)) => (Some(v.to_string()), Some(d.to_string())),
                None => (None, None),
            };
            let well_formed = parsed.is_some_and(|(v, d)| semver(v).is_some() && is_date(d));
            if !well_formed {
                problems.push(Problem {
                    line: n,
                    what: "заголовок запису має бути \"## <x.y.z> — <РРРР-ММ-ДД>\"".to_string(),
                });
            }
            works.push(Work {
                entry: Entry {
                    version,
                    date,
                    line: n,
                    changes: Vec::new(),
                    steps: Vec::new(),
                    no_action: false,
                },
                has_changes: false,
                has_steps: false,
            });
            section = None;
            continue;
        }
        let Some(work) = works.last_mut() else {
            continue;
        };
        if let Some(rest) = line.strip_prefix("### ") {
            let name = rest.trim();
            section = match name {
                CHANGES_HEADING => {
                    work.has_changes = true;
                    Some(Section::Changes)
                }
                STEPS_HEADING => {
                    work.has_steps = true;
                    Some(Section::Steps)
                }
                _ => {
                    problems.push(Problem {
                        line: n,
                        what: format!(
                            "невідомий розділ \"{name}\" — лише \"### {CHANGES_HEADING}\" або \"### {STEPS_HEADING}\""
                        ),
                    });
                    None
                }
            };
            continue;
        }
        let Some(sec) = section else { continue };
        if line.trim().is_empty() {
            continue;
        }
        match sec {
            Section::Changes => {
                if let Some(c) = line.strip_prefix("- ") {
                    work.entry.changes.push(c.trim().to_string());
                }
            }
            Section::Steps => {
                if let Some(t) = step_text(line) {
                    work.entry.steps.push(t.trim().to_string());
                } else if line.trim() == NO_ACTION {
                    work.entry.no_action = true;
                } else {
                    problems.push(Problem {
                        line: n,
                        what: format!(
                            "рядок чекліста має бути \"- [ ] <одна дія>\" або \"{NO_ACTION}\""
                        ),
                    });
                }
            }
        }
    }

    for w in &works {
        let e = &w.entry;
        let v = e.version.as_deref().unwrap_or_default();
        if !w.has_changes {
            problems.push(Problem {
                line: e.line,
                what: format!("{v}: немає розділу \"### {CHANGES_HEADING}\""),
            });
        }
        if !w.has_steps {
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
    for pair in works.windows(2) {
        let (a, b) = (&pair[0].entry, &pair[1].entry);
        if let (Some(av), Some(bv)) = (a.version.as_deref(), b.version.as_deref())
            && let (Some(x), Some(y)) = (semver(av), semver(bv))
            && x <= y
        {
            problems.push(Problem {
                line: b.line,
                what: format!(
                    "{bv} не нижча за {av} — найновіший запис зверху, кожна версія один раз"
                ),
            });
        }
    }
    Changelog {
        entries: works.into_iter().map(|w| w.entry).collect(),
        problems,
    }
}

/// Журнал з файла; немає чи не читається — проблема «відсутній» (як `Read-KitChangelog`).
pub fn read_changelog(path: &Path) -> Changelog {
    match read_text(path) {
        Some(t) => read_changelog_text(&t),
        None => Changelog {
            entries: Vec::new(),
            problems: vec![Problem {
                line: 1,
                what: "CHANGELOG.md відсутній".to_string(),
            }],
        },
    }
}

/// Текст файла: UTF-8 без BOM, невалідні байти — замінником.
fn read_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    Some(String::from_utf8_lossy(body).into_owned())
}

/// Записи з версіями в (from, to], від старшого до новішого — порядок виконання.
pub fn pending_entries<'a>(entries: &'a [Entry], from: &str, to: &str) -> Vec<&'a Entry> {
    let (Some(from), Some(to)) = (semver(from), semver(to)) else {
        return Vec::new();
    };
    let mut out: Vec<(&Entry, (i32, i32, i32))> = entries
        .iter()
        .filter_map(|e| {
            let v = semver(e.version.as_deref()?)?;
            (v > from && v <= to).then_some((e, v))
        })
        .collect();
    out.sort_by_key(|(_, v)| *v);
    out.into_iter().map(|(e, _)| e).collect()
}

/// Версія плагіна з `plugin.json` теки плагіна. Немає файла, не JSON чи не x.y.z — Err («не перевірено»).
pub fn plugin_version(plugin_root: &Path) -> Result<String, String> {
    let path = plugin_root.join(PLUGIN_FILE);
    let text = read_text(&path)
        .ok_or_else(|| format!("немає {PLUGIN_FILE} у {}", plugin_root.display()))?;
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("не читається {}: {e}", path.display()))?;
    let v = json
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if semver(v).is_none() {
        return Err(format!(
            "версія плагіна \"{v}\" у {} не є x.y.z",
            path.display()
        ));
    }
    Ok(v.to_string())
}

/// Звідки версія проєкту.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Поле є в профілі.
    Profile,
    /// Профіль без поля: підключено до версій, 0.1.0.
    Default,
    /// Профілю немає.
    None,
    /// Поле не x.y.z або профіль не читається.
    Invalid,
    /// `kitVersion` маніфесту.
    Manifest,
}

/// Версія проєкту з профілю.
#[derive(Debug, PartialEq, Eq)]
pub struct ProjectVer {
    pub version: Option<String>,
    pub source: Source,
    pub error: Option<String>,
}

/// Версія проєкту з `.agents/kit.profile.json` кореня (ADR-0020: `v8storagekit.version`, тимчасово `kit.version`
/// ≥ 1.0.0). Коментарі `//` і `/* */` дозволені, порожній файл — профіль без полів, як у хука до переносу.
pub fn read_project_version(root: &Path) -> ProjectVer {
    let path = root.join(PROFILE_FILE);
    let res = |version: Option<&str>, source, error: Option<String>| ProjectVer {
        version: version.map(str::to_string),
        source,
        error,
    };
    if !path.is_file() {
        return res(None, Source::None, None);
    }
    let Some(text) = read_text(&path) else {
        return res(
            None,
            Source::Invalid,
            Some(format!("не читається {PROFILE_FILE}")),
        );
    };
    let text = strip_json_comments(&text);
    if text.trim().is_empty() {
        return res(Some(DEFAULT_PROJECT_VERSION), Source::Default, None);
    }
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return res(
            None,
            Source::Invalid,
            Some(format!("не читається {PROFILE_FILE}: не JSON")),
        );
    };
    match project_version(&json) {
        ProjectVersion::Unset => res(Some(DEFAULT_PROJECT_VERSION), Source::Default, None),
        ProjectVersion::Set(v) => res(Some(&v), Source::Profile, None),
        ProjectVersion::Bad => res(
            None,
            Source::Invalid,
            Some(format!("v8storagekit.version у {PROFILE_FILE} не є x.y.z")),
        ),
    }
}

/// `kitVersion` верхнього рівня `v8storagekit.yaml` без YAML-розбору (ADR-0002): ключ є (навіть порожній) і значення
/// без лапок і коментаря. Маніфесту немає — None.
pub fn manifest_version(root: &Path) -> Option<String> {
    let text = read_text(&root.join("v8storagekit.yaml"))?;
    for raw in text.split('\n') {
        let line = raw.trim_end_matches('\r');
        let Some(rest) = line.strip_prefix("kitVersion") else {
            continue;
        };
        let rest = rest.trim_start_matches([' ', '\t']);
        let Some(v) = rest.strip_prefix(':') else {
            continue;
        };
        let v = strip_comment(v).trim();
        let unq = if v.len() >= 2
            && ((v.starts_with('"') && v.ends_with('"'))
                || (v.starts_with('\'') && v.ends_with('\'')))
        {
            &v[1..v.len() - 1]
        } else {
            v
        };
        return Some(unq.to_string());
    }
    None
}

/// Прибирає `#…` у кінці значення: `#` на початку або після пробілу (`(^|\s)#.*$`).
fn strip_comment(v: &str) -> &str {
    let mut prev_ws = true;
    for (i, c) in v.char_indices() {
        if c == '#' && prev_ws {
            return &v[..i];
        }
        prev_ws = c.is_whitespace();
    }
    v
}

/// Чи `root` — сам плагін (головний checkout чи worktree): тоді версія проєкту не має сенсу.
pub fn is_plugin_repo(root: &Path, plugin_root: &Path) -> bool {
    let name = |d: &Path| -> Option<String> {
        let t = read_text(&d.join(PLUGIN_FILE))?;
        let j: serde_json::Value = serde_json::from_str(&t).ok()?;
        j.get("name")?.as_str().map(str::to_lowercase)
    };
    match (name(root), name(plugin_root)) {
        (Some(a), Some(b)) => !a.is_empty() && a == b,
        _ => false,
    }
}

/// Стан версії проєкту (значення як у `kit-scan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    ChangelogBroken,
    KitRepo,
    Invalid,
    ConnectedBefore,
    NoProfile,
    NoVersion,
    Current,
    Ahead,
    Behind,
}

impl Status {
    /// Значення поля `status` у виводі `kit-scan`.
    pub fn as_str(self) -> &'static str {
        match self {
            Status::ChangelogBroken => "changelog-broken",
            Status::KitRepo => "kit-repo",
            Status::Invalid => "invalid",
            Status::ConnectedBefore => "connected-before",
            Status::NoProfile => "no-profile",
            Status::NoVersion => "no-version",
            Status::Current => "current",
            Status::Ahead => "ahead",
            Status::Behind => "behind",
        }
    }
}

/// Запис журналу в (від, до] для переліку кроків.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub version: String,
    pub date: String,
    pub changes: Vec<String>,
    pub steps: Vec<String>,
    pub no_action: bool,
}

#[derive(Debug)]
pub struct VersionState {
    pub status: Status,
    pub plugin: String,
    pub project: Option<String>,
    pub source: Option<Source>,
    pub versions: Vec<Pending>,
    pub steps: usize,
    pub note: Option<String>,
    /// Лише для `connected-before`: у репозиторії є профіль (без `v8storagekit.version`).
    pub has_profile: bool,
}

impl VersionState {
    /// Рядок хука старту сесії за станом (спека §5.1.4): `behind` і `connected-before` з кроками — рядок кроків,
    /// `no-version` — рядок про незавершений онбординг, решта — нічого.
    pub fn hook_line(&self) -> Option<String> {
        let steps_line = |project: &str| {
            format!(
                "v8storagekit: проєкт на {project}, плагін {}; кроків оновлення: {} — власник запускає онбординг процесу.",
                self.plugin, self.steps
            )
        };
        match self.status {
            Status::Behind => Some(steps_line(self.project.as_deref()?)),
            Status::ConnectedBefore if self.steps > 0 => Some(steps_line(self.project.as_deref()?)),
            Status::NoVersion => Some(
                "v8storagekit.version у профілі немає — онбординг не завершено (останній коміт його PR: kit-setup -SetVersion)."
                    .to_string(),
            ),
            _ => None,
        }
    }
}

/// Стан версії: профіль читається з `profile_root`, `kitVersion` — з `manifest_root` (корінь репозиторію з
/// маніфестом; у `kit-scan` обидва — один корінь). Немає чи не читається `plugin.json` — Err («не перевірено»).
pub fn version_state(
    profile_root: &Path,
    manifest_root: &Path,
    plugin_root: &Path,
) -> Result<VersionState, String> {
    let plugin = plugin_version(plugin_root)?;
    let log = read_changelog(&plugin_root.join("CHANGELOG.md"));
    let mk = |status, project: Option<String>, source: Option<Source>, note: Option<String>| {
        VersionState {
            status,
            plugin: plugin.clone(),
            project,
            source,
            versions: Vec::new(),
            steps: 0,
            note,
            has_profile: false,
        }
    };
    if !log.problems.is_empty() {
        let list: Vec<String> = log
            .problems
            .iter()
            .map(|p| format!("рядок {}: {}", p.line, p.what))
            .collect();
        return Ok(mk(
            Status::ChangelogBroken,
            None,
            None,
            Some(format!("CHANGELOG.md плагіна: {}", list.join("; "))),
        ));
    }
    if is_plugin_repo(profile_root, plugin_root) {
        return Ok(mk(Status::KitRepo, None, None, None));
    }
    let p = read_project_version(profile_root);
    if p.source == Source::Invalid {
        return Ok(mk(Status::Invalid, p.version, Some(p.source), p.error));
    }
    let with_pending = |mut st: VersionState, from: &str| {
        st.versions = pending_entries(&log.entries, from, &plugin)
            .into_iter()
            .map(|e| Pending {
                version: e.version.clone().unwrap_or_default(),
                date: e.date.clone().unwrap_or_default(),
                changes: e.changes.clone(),
                steps: e.steps.clone(),
                no_action: e.no_action,
            })
            .collect();
        st.steps = st.versions.iter().map(|v| v.steps.len()).sum();
        st
    };
    let plugin_v = semver(&plugin);
    // Проєкт, підключений раніше: у маніфесті є kitVersion, а профілю чи v8storagekit.version у ньому немає.
    if matches!(p.source, Source::None | Source::Default)
        && let Some(m) = manifest_version(manifest_root)
    {
        let mut st = mk(
            Status::ConnectedBefore,
            Some(m.clone()),
            Some(Source::Manifest),
            None,
        );
        st.has_profile = p.source == Source::Default;
        let Some(mv) = semver(&m) else {
            st.status = Status::Invalid;
            st.project = None;
            st.note = Some(format!("kitVersion \"{m}\" у v8storagekit.yaml не є x.y.z"));
            return Ok(st);
        };
        if Some(mv) < plugin_v {
            st = with_pending(st, &m);
        }
        return Ok(st);
    }
    match p.source {
        Source::None => return Ok(mk(Status::NoProfile, None, Some(Source::None), None)),
        Source::Default => return Ok(mk(Status::NoVersion, None, Some(Source::Default), None)),
        _ => {}
    }
    let Some(project) = p.version else {
        return Ok(mk(Status::Invalid, None, Some(p.source), p.error));
    };
    if semver(&project).is_none() {
        let note = format!("v8storagekit.version \"{project}\" не є x.y.z");
        return Ok(mk(Status::Invalid, None, Some(p.source), Some(note)));
    }
    let st = mk(Status::Current, Some(project.clone()), Some(p.source), None);
    Ok(match semver(&project).cmp(&plugin_v) {
        std::cmp::Ordering::Equal => st,
        std::cmp::Ordering::Greater => VersionState {
            status: Status::Ahead,
            ..st
        },
        std::cmp::Ordering::Less => {
            let mut st = with_pending(st, &project);
            st.status = Status::Behind;
            st
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(tag: &str) -> Tmp {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let d = std::env::temp_dir()
                .join(format!("kit-version-{tag}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
        fn write(&self, rel: &str, body: &str) {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn entry(v: &str, steps: &[&str]) -> String {
        let body = if steps.is_empty() {
            NO_ACTION.to_string()
        } else {
            steps
                .iter()
                .map(|s| format!("- [ ] {s}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        format!(
            "## {v} — 2026-01-01\n\n### Що змінилось\n\n- зміна\n\n### Чекліст оновлення проєкту\n\n{body}\n\n"
        )
    }

    fn problems(text: &str) -> Vec<String> {
        read_changelog_text(text)
            .problems
            .into_iter()
            .map(|p| p.what)
            .collect()
    }

    #[test]
    fn well_formed_changelog_has_no_problems_and_intro_is_not_an_entry() {
        let text = format!(
            "# Журнал\n\n### Не запис\n\n{}{}",
            entry("1.1.0", &["a", "b"]),
            entry("1.0.0", &[])
        );
        let log = read_changelog_text(&text);
        assert!(log.problems.is_empty(), "{:?}", log.problems);
        assert_eq!(log.entries.len(), 2);
        assert_eq!(log.entries[0].steps, ["a", "b"]);
        assert!(log.entries[1].no_action);
        assert_eq!(log.entries[0].changes, ["зміна"]);
    }

    #[test]
    fn bad_heading_is_a_problem() {
        for h in [
            "## 1.0 — 2026-01-01",
            "## 1.0.0 - 2026-01-01",
            "## 1.0.0 — 26-01-01",
            "## 1.0.0",
        ] {
            let text = format!(
                "{h}\n\n### Що змінилось\n\n### Чекліст оновлення проєкту\n\nНічого робити не треба.\n"
            );
            let p = problems(&text);
            assert!(
                p.iter().any(|w| w.contains("заголовок запису")),
                "{h}: {p:?}"
            );
        }
    }

    #[test]
    fn unknown_section_is_a_problem() {
        let text = entry("1.0.0", &[]) + "### Інше\n";
        assert!(
            problems(&text)
                .iter()
                .any(|w| w.contains("невідомий розділ \"Інше\""))
        );
    }

    #[test]
    fn missing_sections_and_empty_checklist_are_problems() {
        let p = problems("## 1.0.0 — 2026-01-01\n");
        assert!(
            p.iter()
                .any(|w| w.contains("немає розділу \"### Що змінилось\"")),
            "{p:?}"
        );
        assert!(
            p.iter()
                .any(|w| w.contains("немає розділу \"### Чекліст оновлення проєкту\"")),
            "{p:?}"
        );
        let p = problems(
            "## 1.0.0 — 2026-01-01\n\n### Що змінилось\n\n### Чекліст оновлення проєкту\n\n",
        );
        assert!(p.iter().any(|w| w.contains("порожній чекліст")), "{p:?}");
    }

    #[test]
    fn steps_together_with_no_action_are_a_problem() {
        let text = entry("1.0.0", &["a"]).replace("- [ ] a", "- [ ] a\nНічого робити не треба.");
        assert!(problems(&text).iter().any(|w| w.contains("і пункти, і")));
    }

    #[test]
    fn bad_checklist_line_is_a_problem() {
        let text = entry("1.0.0", &["a"]).replace("- [ ] a", "- [ ] a\nпросто текст");
        assert!(problems(&text).iter().any(|w| w.contains("рядок чекліста")));
    }

    #[test]
    fn non_descending_versions_are_a_problem() {
        let p = problems(&(entry("1.0.0", &[]) + &entry("1.1.0", &[])));
        assert!(
            p.iter().any(|w| w.contains("1.1.0 не нижча за 1.0.0")),
            "{p:?}"
        );
        let p = problems(&(entry("1.0.0", &[]) + &entry("1.0.0", &[])));
        assert!(p.iter().any(|w| w.contains("не нижча")), "{p:?}");
    }

    #[test]
    fn missing_changelog_file_is_a_problem_not_a_panic() {
        let t = Tmp::new("nolog");
        let log = read_changelog(&t.0.join("CHANGELOG.md"));
        assert_eq!(log.problems.len(), 1);
    }

    #[test]
    fn pending_is_open_closed_and_ascending() {
        let log = read_changelog_text(
            &(entry("1.2.0", &["c"]) + &entry("1.1.0", &["b"]) + &entry("1.0.0", &["a"])),
        );
        let v: Vec<_> = pending_entries(&log.entries, "1.0.0", "1.2.0")
            .iter()
            .map(|e| e.version.clone().unwrap())
            .collect();
        assert_eq!(v, ["1.1.0", "1.2.0"]);
    }

    #[test]
    fn manifest_version_forms() {
        let t = Tmp::new("manifest");
        assert_eq!(manifest_version(&t.0), None);
        t.write("v8storagekit.yaml", "version: 1\n");
        assert_eq!(manifest_version(&t.0), None);
        t.write("v8storagekit.yaml", "kitVersion: \"1.2.3\" # c\n");
        assert_eq!(manifest_version(&t.0).as_deref(), Some("1.2.3"));
        t.write("v8storagekit.yaml", "kitVersion:\n");
        assert_eq!(manifest_version(&t.0).as_deref(), Some(""));
        t.write("v8storagekit.yaml", "  kitVersion: 1.0.0\n");
        assert_eq!(manifest_version(&t.0), None);
    }

    /// Плагін з журналом 1.2.0/1.1.0/1.0.0 і проєкт-споживач; повертає (плагін, проєкт).
    fn world(tag: &str) -> (Tmp, Tmp) {
        let plugin = Tmp::new(&format!("{tag}-plugin"));
        plugin.write(
            ".claude-plugin/plugin.json",
            r#"{"name":"v8storagekit","version":"1.2.0"}"#,
        );
        plugin.write(
            "CHANGELOG.md",
            &(entry("1.2.0", &["c1", "c2"]) + &entry("1.1.0", &["b"]) + &entry("1.0.0", &[])),
        );
        let project = Tmp::new(&format!("{tag}-project"));
        (plugin, project)
    }

    fn state(plugin: &Tmp, project: &Tmp) -> VersionState {
        version_state(&project.0, &project.0, &plugin.0).unwrap()
    }

    #[test]
    fn states() {
        let (plugin, project) = world("states");
        assert_eq!(state(&plugin, &project).status, Status::NoProfile);

        project.write(".agents/kit.profile.json", "{}");
        assert_eq!(state(&plugin, &project).status, Status::NoVersion);

        project.write(
            ".agents/kit.profile.json",
            r#"{"v8storagekit":{"version":"1.2.0"}}"#,
        );
        assert_eq!(state(&plugin, &project).status, Status::Current);

        project.write(
            ".agents/kit.profile.json",
            r#"{"v8storagekit":{"version":"1.3.0"}}"#,
        );
        assert_eq!(state(&plugin, &project).status, Status::Ahead);

        project.write(
            ".agents/kit.profile.json",
            r#"{"v8storagekit":{"version":"1.0.0"}}"#,
        );
        let s = state(&plugin, &project);
        assert_eq!(
            (s.status, s.steps, s.versions.len()),
            (Status::Behind, 3, 2)
        );
        assert!(
            s.hook_line()
                .unwrap()
                .contains("проєкт на 1.0.0, плагін 1.2.0; кроків оновлення: 3")
        );

        project.write(
            ".agents/kit.profile.json",
            r#"{"v8storagekit":{"version":"abc"}}"#,
        );
        assert_eq!(state(&plugin, &project).status, Status::Invalid);
        project.write(".agents/kit.profile.json", "{ не json");
        assert_eq!(state(&plugin, &project).status, Status::Invalid);
    }

    #[test]
    fn connected_before_manifest_states() {
        let (plugin, project) = world("manifest-states");
        project.write("v8storagekit.yaml", "kitVersion: 1.0.0\n");
        let s = state(&plugin, &project);
        assert_eq!(
            (s.status, s.steps, s.has_profile),
            (Status::ConnectedBefore, 3, false)
        );
        assert!(s.hook_line().unwrap().contains("проєкт на 1.0.0"));

        // З профілем без поля — той самий стан, але з ознакою профілю.
        project.write(".agents/kit.profile.json", "{}");
        assert!(state(&plugin, &project).has_profile);

        // Версія маніфесту не x.y.z — invalid.
        project.write("v8storagekit.yaml", "kitVersion: abc\n");
        assert_eq!(state(&plugin, &project).status, Status::Invalid);

        // Профіль з версією має пріоритет над маніфестом.
        project.write("v8storagekit.yaml", "kitVersion: 1.0.0\n");
        project.write(
            ".agents/kit.profile.json",
            r#"{"v8storagekit":{"version":"1.2.0"}}"#,
        );
        assert_eq!(state(&plugin, &project).status, Status::Current);

        // kitVersion без кроків (лише «Нічого робити не треба») — стан є, рядка хука немає.
        project.write("v8storagekit.yaml", "kitVersion: 1.1.0\n");
        project.write(".agents/kit.profile.json", "{}");
        let (plugin2, _) = world("manifest-states-2");
        plugin2.write(
            "CHANGELOG.md",
            &(entry("1.2.0", &[]) + &entry("1.1.0", &[]) + &entry("1.0.0", &[])),
        );
        let s = state(&plugin2, &project);
        assert_eq!((s.status, s.steps), (Status::ConnectedBefore, 0));
        assert_eq!(s.hook_line(), None);
    }

    #[test]
    fn overflowing_project_version_is_invalid_not_behind() {
        let (plugin, project) = world("overflow");
        project.write(
            ".agents/kit.profile.json",
            r#"{"v8storagekit":{"version":"99999999999.0.0"}}"#,
        );
        let s = state(&plugin, &project);
        assert_eq!(s.status, Status::Invalid);
        assert!(s.note.as_ref().unwrap().contains("99999999999.0.0"));
        assert_eq!(s.hook_line(), None);
    }

    #[test]
    fn broken_changelog_wins_even_over_kit_repo() {
        let (plugin, project) = world("broken");
        plugin.write("CHANGELOG.md", "## 1.0.0 — 2026-01-01\n");
        let s = state(&plugin, &project);
        assert_eq!(s.status, Status::ChangelogBroken);
        assert!(s.note.as_ref().unwrap().contains("CHANGELOG.md плагіна"));
        assert_eq!(s.hook_line(), None);
    }

    #[test]
    fn plugin_repo_is_kit_repo() {
        let (plugin, _) = world("kit-repo");
        let s = version_state(&plugin.0, &plugin.0, &plugin.0).unwrap();
        assert_eq!(s.status, Status::KitRepo);
        assert_eq!(s.hook_line(), None);
    }

    #[test]
    fn no_version_hook_line_and_silent_states() {
        let (plugin, project) = world("hook-lines");
        project.write(".agents/kit.profile.json", "{}");
        let s = state(&plugin, &project);
        assert!(s.hook_line().unwrap().contains("онбординг не завершено"));
        project.write(
            ".agents/kit.profile.json",
            r#"{"v8storagekit":{"version":"1.2.0"}}"#,
        );
        assert_eq!(state(&plugin, &project).hook_line(), None);
    }

    #[test]
    fn missing_plugin_json_is_not_checked() {
        let t = Tmp::new("noplugin");
        assert!(version_state(&t.0, &t.0, &t.0).is_err());
    }
}
