// Хук старту сесії `kit.exe session-start` чорною скринькою (ADR-0021 п. 6): стеля часу дочірнього
// `session-check` і вбивство дерева процесів. Повільну дитину й онука дає фальшивий раннер (`fake-runner`):
// `session-check` питає його `--version` через реєстр Уніки домашньої теки (`unica::default_registry` читає
// `USERPROFILE` процесу хука). Файл `version-sleep.txt` — сон `--version` (менший за стелю раннера 5 с),
// `version-grandchild.txt` — онук (режим hold, 10 с), що успадковує канали раннера; його pid — `grandchild-pid.txt`.
//
// Тут, а не в Pester: `fake-runner` збирає лише `cargo test` (у bin/ його немає), а `kit.exe` — та сама збірка
// тих самих джерел; запуск — копія `kit.exe` у `<плагін>/bin/`, як у поставці.

use serde_json::json;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const KIT: &str = env!("CARGO_BIN_EXE_kit");
const FAKE: &str = env!("CARGO_BIN_EXE_fake-runner");

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("kit-hook-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Плагін з `bin/kit.exe`, дім із реєстром Уніки на фальшивий раннер і репозиторій з маніфестом.
struct Setup {
    tmp: TempDir,
    exe: PathBuf,
    home: PathBuf,
    runner_dir: PathBuf,
    repo: PathBuf,
}

fn setup(tag: &str) -> Setup {
    let tmp = TempDir::new(tag);
    let bin = tmp.0.join("plugin").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let exe = bin.join("kit.exe");
    std::fs::copy(KIT, &exe).unwrap();

    let install = tmp.0.join("unica");
    let runner_dir = install
        .join("bin")
        .join("win-x64")
        .join("v8-runner-windows-x86_64");
    std::fs::create_dir_all(&runner_dir).unwrap();
    std::fs::copy(FAKE, runner_dir.join("v8-runner.exe")).unwrap();
    std::fs::write(runner_dir.join("version.txt"), "0.18.1").unwrap();

    let home = tmp.0.join("home");
    let plugins = home.join(".claude").join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    let rec = json!({"scope": "user", "version": "0.16.0", "installPath": install});
    std::fs::write(
        plugins.join("installed_plugins.json"),
        json!({"version": 2, "plugins": {"unica@unica": [rec]}}).to_string(),
    )
    .unwrap();

    let repo = tmp.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let st = Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["init", "-q", "-b", "main"])
        .status()
        .unwrap();
    assert!(st.success());
    std::fs::write(
        repo.join("v8storagekit.yaml"),
        "version: 1\nproduct: P\nworkspaces: []\n",
    )
    .unwrap();
    Setup {
        tmp,
        exe,
        home,
        runner_dir,
        repo,
    }
}

struct HookRun {
    context: String,
    seconds: f64,
}

/// Власна тека `TEMP`/`TMP` хука: за нею видно, чи прибрано тимчасові файли `kit-session-check-*`.
fn hook_temp(s: &Setup) -> PathBuf {
    let dir = s.tmp.0.join("hook-temp");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Хук до кінця читання його stdout і stderr (EOF), як читає Claude Code: нащадок, що успадкував канал stdout
/// хука, тримав би читання до власного кінця.
fn run_hook(s: &Setup, timeout: Option<&str>) -> HookRun {
    let temp = hook_temp(s);
    let mut cmd = Command::new(&s.exe);
    cmd.arg("session-start")
        .env("TEMP", &temp)
        .env("TMP", &temp)
        .current_dir(&s.tmp.0)
        .env("CLAUDE_PROJECT_DIR", &s.repo)
        .env("USERPROFILE", &s.home)
        .env("HOME", &s.home)
        .env_remove("V8KIT_SESSION_CHECK_TIMEOUT")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(t) = timeout {
        cmd.env("V8KIT_SESSION_CHECK_TIMEOUT", t);
    }
    let started = Instant::now();
    let mut child = cmd.spawn().unwrap();
    let mut err_pipe = child.stderr.take().unwrap();
    let err_reader = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = err_pipe.read_to_end(&mut v);
        v
    });
    let mut out = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut out).unwrap();
    let err = err_reader.join().unwrap();
    let seconds = started.elapsed().as_secs_f64();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0));
    assert!(err.is_empty(), "{}", String::from_utf8_lossy(&err));
    let json: serde_json::Value = serde_json::from_slice(&out).expect("вивід хука — валідний JSON");
    assert_eq!(json["hookSpecificOutput"]["hookEventName"], "SessionStart");
    let context = json["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .to_string();
    HookRun { context, seconds }
}

fn grandchild_pid(s: &Setup) -> Option<u32> {
    std::fs::read_to_string(s.runner_dir.join("grandchild-pid.txt"))
        .ok()
        .and_then(|t| t.trim().parse().ok())
}

fn alive(pid: u32) -> bool {
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
}

/// Чекає, поки процес зникне, не довше `wait`; повертає, чи він ще живий.
fn alive_after(pid: u32, wait: Duration) -> bool {
    let until = Instant::now() + wait;
    while alive(pid) {
        if Instant::now() >= until {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn kill(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .output();
}

/// Повільний session-check (раннер спить 4 с на `--version`) і стеля 1 с: рядок «не вклався», а не очікування.
/// «Частково» немає: до кінця `check` session-check нічого не друкує, тож частини, що встигла, немає.
#[test]
fn slow_session_check_gives_not_within_the_ceiling_not_a_hang() {
    let s = setup("slow");
    std::fs::write(s.runner_dir.join("version-sleep.txt"), "4").unwrap();
    let r = run_hook(&s, Some("1"));
    assert!(r.seconds < 3.5, "хук чекав {} с при стелі 1 с", r.seconds);
    assert!(r.context.contains("не вклався в 1 с"), "{}", r.context);
    assert!(r.context.contains("стан сховищ НЕВІДОМИЙ"), "{}", r.context);
    assert!(!r.context.contains("Частково"), "{}", r.context);
}

/// На стелі хук убиває дерево: онук раннера, що успадкував його канали, не переживає хука.
#[test]
fn ceiling_kills_the_tree_including_the_grandchild() {
    let s = setup("tree");
    std::fs::write(s.runner_dir.join("version-sleep.txt"), "4").unwrap();
    std::fs::write(s.runner_dir.join("version-grandchild.txt"), "").unwrap();
    let r = run_hook(&s, Some("2"));
    let pid = grandchild_pid(&s);
    let still = pid.map(|p| alive_after(p, Duration::from_secs(3)));
    if let (Some(p), Some(true)) = (pid, still) {
        kill(p);
    }
    assert!(r.seconds < 7.0, "хук чекав {} с при стелі 2 с", r.seconds);
    assert!(r.context.contains("не вклався в 2 с"), "{}", r.context);
    assert!(
        pid.is_some(),
        "контроль: онук справді стартував до стелі, інакше перевірка нижче порожня"
    );
    assert_eq!(still, Some(false), "kill_tree мав убити й онука");
    let left: Vec<_> = std::fs::read_dir(hook_temp(&s))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("kit-session-check-"))
        .collect();
    assert!(
        left.is_empty(),
        "тимчасові файли хука не прибрано після вбивства: {left:?}"
    );
}

/// Нащадок, що пережив нормальний вихід session-check, не тримає читання виводу хука: власні дескриптори хука
/// неуспадковувані. Онук (hold, 10 с) тримає канали раннера; session-check чекає їх до стелі раннера (5 с) і
/// завершується сам, стелі хука немає. Якби канал stdout хука успадкувався вниз, EOF настав би лише з кінцем
/// онука (~10 с).
#[test]
fn descendant_surviving_a_normal_exit_does_not_hold_the_hook_output() {
    let s = setup("orphan");
    std::fs::write(s.runner_dir.join("version-sleep.txt"), "0").unwrap();
    std::fs::write(s.runner_dir.join("version-grandchild.txt"), "").unwrap();
    let r = run_hook(&s, None);
    let pid = grandchild_pid(&s);
    let still = pid.map(alive);
    if let Some(p) = pid {
        kill(p);
    }
    assert!(pid.is_some(), "контроль: онук стартував");
    assert!(
        !r.context.contains("не вклався"),
        "session-check мав завершитись сам: {}",
        r.context
    );
    assert!(
        r.seconds < 9.0,
        "читання виводу хука чекало онука: {} с",
        r.seconds
    );
    assert_eq!(
        still,
        Some(true),
        "контроль: онук пережив кінець читання — інакше швидкий EOF нічого не доводить"
    );
}

// ---- Рядок оновлення проєкту (стан версії, спека фази 4 §5.1.4) ----

const LOG_ENTRY: &str = "## 1.1.0 — 2026-01-02\n\n### Що змінилось\n\n- зміна\n\n### Чекліст оновлення проєкту\n\n- [ ] зроби крок\n\n## 1.0.0 — 2026-01-01\n\n### Що змінилось\n\n- зміна\n\n### Чекліст оновлення проєкту\n\nНічого робити не треба.\n";

/// Плагін версії 1.1.0 з журналом (кеш плагіна поряд із `bin/kit.exe`).
fn plugin_files(s: &Setup, changelog: &str) {
    let plugin = s.tmp.0.join("plugin");
    std::fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
    std::fs::write(
        plugin.join(".claude-plugin").join("plugin.json"),
        r#"{"name":"v8storagekit","version":"1.1.0"}"#,
    )
    .unwrap();
    std::fs::write(plugin.join("CHANGELOG.md"), changelog).unwrap();
}

fn profile(s: &Setup, body: &str) {
    let dir = s.repo.join(".agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("kit.profile.json"), body).unwrap();
}

#[test]
fn profile_without_version_in_a_manifest_repo_gives_the_no_version_line() {
    let s = setup("hint-no-version");
    plugin_files(&s, LOG_ENTRY);
    profile(&s, "{}");
    let r = run_hook(&s, None);
    assert!(
        r.context
            .contains("v8storagekit.version у профілі немає — онбординг не завершено"),
        "{}",
        r.context
    );
}

#[test]
fn manifest_kit_version_below_the_plugin_without_a_profile_gives_the_steps_line() {
    let s = setup("hint-connected-before");
    plugin_files(&s, LOG_ENTRY);
    std::fs::write(
        s.repo.join("v8storagekit.yaml"),
        "version: 1\nproduct: P\nkitVersion: 1.0.0\nworkspaces: []\n",
    )
    .unwrap();
    let r = run_hook(&s, None);
    assert!(
        r.context.contains(
            "проєкт на 1.0.0, плагін 1.1.0; кроків оновлення: 1 — власник запускає онбординг процесу."
        ),
        "{}",
        r.context
    );
}

/// Контроль: `behind` за профілем — той самий рядок кроків.
#[test]
fn profile_version_below_the_plugin_gives_the_steps_line() {
    let s = setup("hint-behind");
    plugin_files(&s, LOG_ENTRY);
    profile(&s, r#"{"v8storagekit":{"version":"1.0.0"}}"#);
    let r = run_hook(&s, None);
    assert!(
        r.context
            .contains("проєкт на 1.0.0, плагін 1.1.0; кроків оновлення: 1"),
        "{}",
        r.context
    );
}

/// Контроль: `CHANGELOG.md` плагіна з проблемою — рядка оновлення немає (а не тихий підрахунок).
#[test]
fn broken_changelog_gives_no_update_line() {
    let s = setup("hint-broken-log");
    plugin_files(&s, "## 1.1.0 — 2026-01-02\n");
    profile(&s, r#"{"v8storagekit":{"version":"1.0.0"}}"#);
    let r = run_hook(&s, None);
    assert!(!r.context.contains("кроків оновлення"), "{}", r.context);
    assert!(
        !r.context.contains("онбординг не завершено"),
        "{}",
        r.context
    );
}

/// Контроль: профіль без версії в репозиторії без маніфесту — хук мовчить (нічого не друкує, код 0).
#[test]
fn profile_without_version_and_without_manifest_is_silent() {
    let s = setup("hint-silent");
    plugin_files(&s, LOG_ENTRY);
    std::fs::remove_file(s.repo.join("v8storagekit.yaml")).unwrap();
    profile(&s, "{}");
    let out = Command::new(&s.exe)
        .arg("session-start")
        .current_dir(&s.tmp.0)
        .env("CLAUDE_PROJECT_DIR", &s.repo)
        .env("USERPROFILE", &s.home)
        .env("HOME", &s.home)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}
