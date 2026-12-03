// `kit env` (перенос `tools/check-environment.ps1`, ADR-0027 п. 3, #254): перевірка середовища, потрібного kit. Лише
// читання: платформу не запускає, git-команд, що змінюють стан, не виконує, нічого не встановлює. Категорії у виводі
// відповідають реальним залежностям: «Конвеєр» — без цього конвеєр не працює (код виходу 1, коли хоч одна умова
// провалена); «Процес» (gh — pr-gate, Node — visual-companion) і «Розробка kit» (PowerShell 7+ і Pester — тести й
// збірка) — попередження, код не змінюють. Конвеєр PowerShell не потребує (#268): усі команди виконує kit.exe. Перевірку модуля powershell-yaml прибрано: YAML читає Rust (ADR-0018). Поведінка й тексти — як у
// PowerShell-версії (дефектів не виправляємо).

use crate::{git, proc, unica};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const COMMAND: &str = "env";

pub struct Options {
    /// Реєстр плагінів, де шукається Уніка (і раннер); `None` — реєстр поточного користувача.
    pub installed_plugins_path: Option<PathBuf>,
    /// Шлях до раннера; `None` — із встановлення Уніки.
    pub runner_path: Option<PathBuf>,
    /// Корінь платформ 1С; `None` — типовий. Параметр існує для тестів.
    pub platform_root: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
    Pipeline,
    Process,
    Dev,
}

impl Category {
    fn title(self) -> &'static str {
        match self {
            Category::Pipeline => "Конвеєр",
            Category::Process => "Процес",
            Category::Dev => "Розробка kit",
        }
    }
}

struct Check {
    name: String,
    category: Category,
    ok: bool,
    detail: String,
    /// Рядок-застереження `[!]`: не відсутня залежність, а зайве на машині.
    caution: bool,
}

fn check(name: &str, category: Category, ok: bool, detail: String) -> Check {
    Check {
        name: name.to_string(),
        category,
        ok,
        detail,
        caution: false,
    }
}

/// Повні ключі `enabledPlugins` зі значенням `true`, чий плагін (до `@`) — `plugin`. Нечитабельний JSON чи інша
/// форма — порожньо: чужий файл `kit env` не валить.
fn enabled_plugin_keys(text: &str, plugin: &str) -> Vec<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let Some(map) = v.get("enabledPlugins").and_then(|m| m.as_object()) else {
        return Vec::new();
    };
    map.iter()
        .filter(|(k, val)| val.as_bool() == Some(true) && k.split('@').next() == Some(plugin))
        .map(|(k, _)| k.clone())
        .collect()
}

/// Рядок про superpowers, коли плагін увімкнено в налаштуваннях Claude Code (user, project, local): процес kit —
/// форк superpowers (ADR-0001), дублювання. Кеш без увімкнення — не конфлікт. `claude` не запускається.
fn superpowers_check(repo_top: Option<&Path>) -> Option<Check> {
    let home = std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(PathBuf::from);
    let mut files: Vec<(&str, PathBuf)> = Vec::new();
    if let Some(h) = home {
        files.push(("user", h.join(".claude").join("settings.json")));
    }
    if let Some(r) = repo_top {
        files.push(("project", r.join(".claude").join("settings.json")));
        files.push(("local", r.join(".claude").join("settings.local.json")));
    }
    for (scope, path) in &files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        if let Some(key) = enabled_plugin_keys(&text, "superpowers").first() {
            let mut c = check(
                "Плагін superpowers",
                Category::Process,
                false,
                format!(
                    "увімкнено ({scope}: {}) — процес розробки дублюється з kit; вимкнути: claude plugin disable {key} (або claude plugin uninstall {key})",
                    path.display()
                ),
            );
            c.caution = true;
            return Some(c);
        }
    }
    None
}

/// Перша пара «число.число» у тексті → мажорна версія (`v22.3.0` → 22).
fn first_major(text: &str) -> Option<u32> {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                return text[start..i].parse().ok();
            }
        } else {
            i += 1;
        }
    }
    None
}

/// Версія з тексту `git version 2.47.0.windows.1` → (мажор, мінор); не розібрано — `None`.
fn parse_git_version(text: &str) -> Option<(u32, u32)> {
    let rest = &text[text.find("git version ")? + "git version ".len()..];
    let mut parts = rest.split(|c: char| !c.is_ascii_digit() && c != '.');
    let ver = parts.next()?;
    let mut nums = ver.split('.');
    let major: u32 = nums.next()?.parse().ok()?;
    let minor: u32 = nums.next()?.parse().ok()?;
    Some((major, minor))
}

/// Merge-tree `--write-tree` (злиття дзеркала) з'явився в git 2.38.
fn git_supported(text: &str) -> bool {
    parse_git_version(text).is_some_and(|v| v >= (2, 38))
}

fn git_check(cwd: &Path) -> (Check, bool) {
    const NAME: &str = "git ≥ 2.38";
    let Some(found) = git::locate() else {
        return (
            check(
                NAME,
                Category::Pipeline,
                false,
                "git не знайдено в PATH".into(),
            ),
            false,
        );
    };
    let version = match git::run(cwd, &["--version"], None, true) {
        Ok(out) => String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string(),
        Err(e) => {
            return (
                check(
                    NAME,
                    Category::Pipeline,
                    false,
                    format!(
                        "git знайдено ({}), але 'git --version' не виконалась: {e}",
                        found.display()
                    ),
                ),
                false,
            );
        }
    };
    let supported = git_supported(&version);
    let detail = if supported {
        version
    } else {
        format!("{version} — замало: злиття дзеркала потребує git ≥ 2.38 (merge-tree --write-tree)")
    };
    (check(NAME, Category::Pipeline, supported, detail), true)
}

/// `Get-KitToolAvailability`: інструмент процесу в PATH і не нижча за межу мажорна версія.
fn tool_check(
    display: &str,
    program: &str,
    min_major: u32,
    purpose: &str,
    category: Category,
) -> Check {
    let (ok, detail) = match proc::find_program(program) {
        None => (false, format!("{program} не знайдено в PATH")),
        Some(exe) => match proc::output_lines(&exe, &["--version"]) {
            Err(e) => (
                false,
                format!(
                    "{program} знайдено ({}), але '{program} --version' не виконалась: {e}",
                    exe.display()
                ),
            ),
            Ok(lines) => {
                let version = lines.first().cloned().unwrap_or_default();
                if min_major > 0 {
                    match first_major(&version) {
                        None => (
                            false,
                            format!(
                                "версію {program} '{version}' не розібрано, потрібна ≥ {min_major}"
                            ),
                        ),
                        Some(m) if m < min_major => {
                            (false, format!("{version} — замало, потрібна ≥ {min_major}"))
                        }
                        Some(_) => (true, format!("{version} — {purpose}")),
                    }
                } else {
                    (true, format!("{version} — {purpose}"))
                }
            }
        },
    };
    check(display, category, ok, detail)
}

/// PowerShell і Pester: один запуск `pwsh` (версія оболонки й найновіший Pester з `Get-Module -ListAvailable`).
fn pwsh_checks() -> (Check, Check) {
    let ps_name = "PowerShell 7+";
    let pester_name = "Pester 5+";
    let Some(pwsh) = proc::find_program("pwsh") else {
        return (
            check(
                ps_name,
                Category::Dev,
                false,
                "pwsh не знайдено в PATH".into(),
            ),
            check(
                pester_name,
                Category::Dev,
                false,
                "Pester не перевірено: pwsh не знайдено в PATH".into(),
            ),
        );
    };
    let script = "$PSVersionTable.PSVersion.ToString(); \
        $m = Get-Module -ListAvailable -Name Pester | Sort-Object Version -Descending | Select-Object -First 1; \
        if ($m) { $m.Version.ToString() }";
    let lines = match proc::output_lines(&pwsh, &["-NoProfile", "-NoLogo", "-Command", script]) {
        Ok(l) => l,
        Err(e) => {
            let why = format!("pwsh знайдено ({}), але не виконався: {e}", pwsh.display());
            return (
                check(ps_name, Category::Dev, false, why.clone()),
                check(
                    pester_name,
                    Category::Dev,
                    false,
                    format!("Pester не перевірено: {why}"),
                ),
            );
        }
    };
    let ps_version = lines.first().cloned().unwrap_or_default();
    let ps_ok = first_major(&ps_version).is_some_and(|m| m >= 7);
    let ps = check(
        ps_name,
        Category::Dev,
        ps_ok,
        format!("{ps_version} — тести Pester і збірка kit.exe (tools/*.ps1)"),
    );
    let pester = match lines.get(1) {
        None => check(
            pester_name,
            Category::Dev,
            false,
            "Модуль Pester не встановлено".into(),
        ),
        Some(v) if first_major(v).is_some_and(|m| m >= 5) => {
            check(pester_name, Category::Dev, true, format!("версія {v}"))
        }
        Some(v) => check(
            pester_name,
            Category::Dev,
            false,
            format!("Знайдено Pester {v}, а Run-Tests.ps1 вимагає щонайменше 5.0"),
        ),
    };
    (ps, pester)
}

/// Підказки блоку «Конвеєр запустити не вийде».
struct Hints {
    unica_ok: bool,
    runner_error: bool,
    unica_present: bool,
    pester_ok: bool,
}

/// Текст звіту й код виходу за переліком перевірок (без запусків: чиста функція — для юніт-тестів).
fn render(checks: &[Check], hints: &Hints) -> (String, i32) {
    let mut out = String::new();
    out.push_str("\nСередовище v8storagekit\n=======================\n");
    for category in [Category::Pipeline, Category::Process, Category::Dev] {
        let items: Vec<&Check> = checks.iter().filter(|c| c.category == category).collect();
        if items.is_empty() {
            continue;
        }
        out.push_str(&format!("\n{}:\n", category.title()));
        for c in items {
            let mark = if c.ok {
                "[+]"
            } else if c.caution {
                "[!]"
            } else {
                "[-]"
            };
            out.push_str(&format!("  {mark} {} — {}\n", c.name, c.detail));
        }
    }
    let blocking = checks
        .iter()
        .filter(|c| !c.ok && c.category == Category::Pipeline)
        .count();
    let warnings: Vec<&Check> = checks
        .iter()
        .filter(|c| !c.ok && c.category != Category::Pipeline)
        .collect();
    out.push('\n');
    if blocking > 0 {
        out.push_str(&format!(
            "Конвеєр запустити не вийде: не виконано {blocking} обов'язкових умов(и).\n"
        ));
        if !hints.unica_ok || hints.runner_error {
            out.push('\n');
            if hints.unica_present {
                out.push_str("  Оновити unica (і почати нову сесію):\n");
                out.push_str("    claude plugin marketplace update unica\n");
                out.push_str("    claude plugin update unica@unica\n");
            } else {
                out.push_str("  Встановити unica — https://github.com/IngvarConsulting/unica\n");
                out.push_str(
                    "    claude plugin marketplace add IngvarConsulting/unica-marketplace\n",
                );
                out.push_str("    claude plugin install unica@unica\n");
            }
        }
    } else {
        out.push_str("Конвеєр запуститься: усі обов'язкові умови виконано.\n");
    }
    if !warnings.is_empty() {
        out.push_str("\nПопередження (коду виходу не змінюють):\n");
        for w in &warnings {
            let what = match w.category {
                Category::Dev => "не прогнати тести цього репозиторію",
                Category::Process if w.caution => "дублює процес kit (ADR-0001)",
                Category::Process if w.name.starts_with("gh") => "не працює pr-gate",
                Category::Process => "не працює скіл visual-companion",
                Category::Pipeline => "неповне робоче місце",
            };
            out.push_str(&format!("  {}: {what}\n", w.name));
        }
        if !hints.pester_ok {
            out.push_str("\n  Встановити Pester:\n");
            out.push_str("    Install-Module Pester -MinimumVersion 5.0 -Scope CurrentUser\n");
        }
    }
    out.push('\n');
    (out, i32::from(blocking > 0))
}

/// Коди: 0 — конвеєр запуститься; 1 — не виконано обов'язкову умову; 2 — помилка виклику (домашню теку не визначено).
pub fn run(opts: &Options) -> Result<i32, String> {
    let registry = opts
        .installed_plugins_path
        .clone()
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(unica::default_registry)
        .ok_or_else(|| "домашню теку не визначено: вкажіть -InstalledPluginsPath".to_string())?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut checks: Vec<Check> = Vec::new();

    let (ps, pester) = pwsh_checks();
    checks.push(ps);
    let (git_check, git_found) = git_check(&cwd);
    checks.push(git_check);
    checks.push(
        match crate::platform::find_platform(opts.platform_root.as_deref()) {
            Ok(p) => check(
                "Платформа 1С 8.3.27.x",
                Category::Pipeline,
                true,
                p.display().to_string(),
            ),
            Err(e) => check("Платформа 1С 8.3.27.x", Category::Pipeline, false, e),
        },
    );
    checks.push(tool_check(
        "gh (GitHub CLI)",
        "gh",
        0,
        "потрібен для pr-gate",
        Category::Process,
    ));
    checks.push(tool_check(
        "Node 22+",
        "node",
        22,
        "сервер скіла visual-companion",
        Category::Process,
    ));
    let pester_ok = pester.ok;
    checks.push(pester);

    // Корінь git поточної теки (тихо): записи Уніки scope project/local цього репозиторію теж кандидати. Без git
    // (рядок «git» вище вже [-]) корінь не шукаємо: лише записи user.
    let repo_top: Option<PathBuf> = if git_found {
        git::run(&cwd, &["rev-parse", "--show-toplevel"], None, true)
            .ok()
            .filter(|o| o.code == 0)
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    } else {
        None
    };
    let installation = unica::installation(&registry, repo_top.as_deref());
    checks.extend(superpowers_check(repo_top.as_deref()));
    let unica_verdict = unica::unica_verdict(&installation);
    let unica_ok = unica_verdict.level != unica::Level::Error;
    let unica_detail = if installation.installed && installation.path_exists {
        let tail = if unica_verdict.level != unica::Level::Ok {
            format!(" — {}", unica_verdict.message)
        } else {
            String::new()
        };
        format!(
            "версія {}, {}{tail}",
            installation.version, installation.install_path
        )
    } else {
        unica_verdict.message.clone()
    };
    checks.push(check(
        "Плагін unica 0.16",
        Category::Pipeline,
        unica_ok,
        unica_detail,
    ));
    let runner_verdict =
        unica::runner_verdict(opts.runner_path.as_deref(), &registry, repo_top.as_deref());
    let runner_error = runner_verdict.level == unica::Level::Error;
    checks.push(check(
        "Раннер v8-runner 0.18",
        Category::Pipeline,
        !runner_error,
        runner_verdict.message.clone(),
    ));

    let hints = Hints {
        unica_ok,
        runner_error,
        unica_present: installation.installed && installation.path_exists,
        pester_ok,
    };
    let (text, code) = render(&checks, &hints);
    let mut stdout = std::io::stdout().lock();
    let _ = stdout
        .write_all(text.as_bytes())
        .and_then(|_| stdout.flush());
    Ok(code)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn git_versions_follow_the_merge_tree_boundary() {
        for (text, ok) in [
            ("git version 2.37.9", false),
            ("git version 2.38.0", true),
            ("git version 2.47.0.windows.1", true),
            ("git version 3.0", true),
            ("git version 1.9.5", false),
            ("не git", false),
            ("", false),
        ] {
            assert_eq!(git_supported(text), ok, "{text}");
        }
    }

    #[test]
    fn major_version_is_the_first_dotted_number() {
        assert_eq!(first_major("v22.3.0"), Some(22));
        assert_eq!(first_major("gh version 2.40.1 (2024-01-01)"), Some(2));
        assert_eq!(first_major("node 8"), None);
        assert_eq!(first_major(""), None);
    }

    fn c(name: &str, category: Category, ok: bool) -> Check {
        check(name, category, ok, "деталь".into())
    }

    fn hints() -> Hints {
        Hints {
            unica_ok: true,
            runner_error: false,
            unica_present: true,
            pester_ok: true,
        }
    }

    #[test]
    fn blocking_pipeline_check_gives_code_1_and_install_hint() {
        let checks = vec![
            c("PowerShell 7+", Category::Dev, true),
            c("Плагін unica 0.16", Category::Pipeline, false),
        ];
        let h = Hints {
            unica_ok: false,
            unica_present: false,
            ..hints()
        };
        let (text, code) = render(&checks, &h);
        assert_eq!(code, 1);
        assert!(text.contains("Конвеєр запустити не вийде: не виконано 1 обов'язкових умов(и)."));
        assert!(text.contains("claude plugin install unica@unica"));
        assert!(!text.contains("claude plugin update unica@unica"));
        let (text2, _) = render(
            &checks,
            &Hints {
                unica_ok: false,
                unica_present: true,
                ..hints()
            },
        );
        assert!(text2.contains("claude plugin update unica@unica"));
    }

    #[test]
    fn missing_powershell_is_a_dev_warning_not_a_pipeline_blocker() {
        let checks = vec![
            c("PowerShell 7+", Category::Dev, false),
            c("git ≥ 2.38", Category::Pipeline, true),
        ];
        let (text, code) = render(&checks, &hints());
        assert_eq!(code, 0);
        assert!(text.contains("Конвеєр запуститься: усі обов'язкові умови виконано."));
        let dev = text
            .split("Розробка kit:")
            .nth(1)
            .expect("розділ «Розробка kit»");
        assert!(dev.contains("PowerShell 7+"), "{text}");
    }

    #[test]
    fn enabled_plugins_match_by_plugin_name_and_true_only() {
        let t = r#"{"enabledPlugins":{"superpowers@official":true,"superpowers@other":false,"x@superpowers":true,"superpowers-extra@m":true}}"#;
        assert_eq!(
            enabled_plugin_keys(t, "superpowers"),
            vec!["superpowers@official".to_string()]
        );
        assert!(enabled_plugin_keys("{ broken", "superpowers").is_empty());
        assert!(enabled_plugin_keys(r#"{"enabledPlugins":[1]}"#, "superpowers").is_empty());
    }

    #[test]
    fn warnings_never_change_the_exit_code() {
        let checks = vec![
            c("PowerShell 7+", Category::Dev, true),
            c("gh (GitHub CLI)", Category::Process, false),
            c("Node 22+", Category::Process, false),
            c("Pester 5+", Category::Dev, false),
        ];
        let (text, code) = render(
            &checks,
            &Hints {
                pester_ok: false,
                ..hints()
            },
        );
        assert_eq!(code, 0);
        assert!(text.contains("Конвеєр запуститься: усі обов'язкові умови виконано."));
        assert!(text.contains("gh (GitHub CLI): не працює pr-gate"));
        assert!(text.contains("Node 22+: не працює скіл visual-companion"));
        assert!(text.contains("Pester 5+: не прогнати тести цього репозиторію"));
        assert!(text.contains("Install-Module Pester -MinimumVersion 5.0"));
    }
}
