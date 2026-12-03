// kit.exe — один вхід команд kit (ADR-0014): `kit <команда> [аргументи]`.
//
// Перенесені на Rust команди kit виконує сам; решту передає PowerShell-диспетчеру
// `<корінь плагіна>/tools/kit.ps1`. Токени йдуть НЕ аргументами `pwsh -File` (PowerShell сам
// розщеплює `-Ім'я:значення` і перетворює `-X:false` на `-X` + `False`), а JSON-масивом рядків у
// змінній оточення KIT_ARGV; диспетчер читає її й прибирає зі свого оточення. stdin, stdout і stderr
// успадковані, код диспетчера — код kit.exe.
//
// Коди (ADR-0014): 0 — так; 1 — зупинка; 2 — помилка виклику; 3 — не перевірено; 4 — виконано, є наступний
// крок. Помилка — перший рядок stderr `<команда>: ERROR …`.
//
// Перенесені команди: `session-board` (ADR-0014), `check` (аудит репозиторію без PowerShell),
// `session-check` (сигнал сховищ без PowerShell), `adopt` (заміна піддерева джерела дзеркалом сховища, ADR-0027 п. 3),
// `install-hooks` (хуки захисту storage/*), `supply-marker` (позначка поставки вендора).
// Модулів `.psm1` вони не мають. Хук старту сесії
// кличе `session-check` дочірнім `kit.exe` (current_exe), не диспетчер.
//
// Приховані підкоманди (не в довідці й не в переліку команд процесу): `source-fingerprint` — запобіжник
// «бінарник = джерело» (ADR-0014); `session-start` — хук SessionStart плагіна (`hooks/hooks.json`, ADR-0014);
// `subagent-start` — хук SubagentStart плагіна: специфіка 1С агентам процесу в репозиторіях 1С;
// `pretool-1c` — хук PreToolUse плагіна: підказка Уніки на текстове читання вихідників 1С (лише підказка);
// `config-preflight` — префлайт конфігурації як JSON із маскою секретів (живе, доки живе PowerShell-копія);
// `runner-exec <шлях раннера> <робоча тека> <аргумент>…` — запуск раннера Уніки для PowerShell до фази 3
// (ADR-0019): аргументи раннера дослівно, без розбору `cli::parse`, потоки успадковані, код — код раннера;
// `tool-verdicts [-InstalledPluginsPath p] [-RunnerPath p]` — вердикти версій Уніки й раннера одним JSON
// для `check-environment.ps1`.

mod fingerprint;
mod pretool_1c;
mod session_start;
mod subagent_start;

use kit::{
    adopt, check, cli, config, doc, dump, env_check, install_hooks, kit_setup, pr_gate, profile,
    provision, review_pack, runner, sdd, session_board, session_check, supply_marker, sync, unica,
    verify,
};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};

/// Відбиток джерел `rust/`, вбудований build.rs під час збірки (ADR-0014).
const EMBEDDED_FINGERPRINT: &str = env!("KIT_SOURCE_FINGERPRINT");

/// Прихована підкоманда запобіжника «бінарник = джерело»: не в довідці, не команда для людини.
const FINGERPRINT_COMMAND: &str = "source-fingerprint";

/// Імена команд — без регістру, як у диспетчері PowerShell (`-notcontains`): інакше `kit.exe Check` пішов би в
/// `pwsh` як невідома диспетчеру команда (перенесені команди в диспетчері вже відсутні).
fn is_command(given: &str, name: &str) -> bool {
    given.eq_ignore_ascii_case(name)
}

fn fail(command: &str, message: &str, code: i32) -> ! {
    eprintln!("{command}: ERROR {message}");
    exit(code)
}

/// Корінь плагіна — батьківська тека теки бінарника (bin/kit.exe → корінь).
fn plugin_root() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("шлях kit.exe не визначено: {e}"))?;
    exe.parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("у шляху {} немає теки над bin/", exe.display()))
}

fn print_help(root: Option<&Path>) {
    println!("usage: kit <команда> [аргументи]");
    let mut names: Vec<String> = root
        .and_then(|r| std::fs::read_dir(r.join("tools").join("commands")).ok())
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            e.file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".psm1"))
                .map(str::to_string)
        })
        .collect();
    // Команди, перенесені на Rust, модуля .psm1 не мають.
    names.push("session-board".to_string());
    names.push("check".to_string());
    names.push(SESSION_CHECK_COMMAND.to_string());
    names.push(adopt::COMMAND.to_string());
    names.push(doc::COMMAND.to_string());
    names.push(review_pack::COMMAND.to_string());
    names.push(kit_setup::COMMAND.to_string());
    names.push(sdd::COMMAND.to_string());
    names.push(pr_gate::COMMAND.to_string());
    names.push(install_hooks::COMMAND.to_string());
    names.push(supply_marker::COMMAND.to_string());
    names.push(verify::COMMAND.to_string());
    names.push(sync::COMMAND.to_string());
    names.push(dump::COMMAND.to_string());
    names.push(provision::COMMAND.to_string());
    names.push(env_check::COMMAND.to_string());
    names.sort();
    if !names.is_empty() {
        println!("команди: {}", names.join(", "));
    }
    println!("довідка команди: kit <команда> -Help");
}

/// `kit source-fingerprint [<тека крейта>]`: вбудований відбиток і, якщо тека задана, обчислений з неї
/// з кількістю файлів. Запобіжник «бінарник = джерело» у Pester порівнює ці два рядки.
fn source_fingerprint(args: &[String]) -> i32 {
    println!("embedded {EMBEDDED_FINGERPRINT}");
    match args {
        [] => 0,
        [dir] => match fingerprint::source_fingerprint(Path::new(dir)) {
            Ok((hash, files)) => {
                println!("computed {hash:016x} {files}");
                0
            }
            Err(e) => fail(
                FINGERPRINT_COMMAND,
                &format!("відбиток {dir} не обчислено: {e}"),
                1,
            ),
        },
        _ => fail(FINGERPRINT_COMMAND, "очікувалась одна тека крейта", 2),
    }
}

/// Процес PowerShell-диспетчера з токенами в KIT_ARGV, ще не запущений: його запускає передача
/// команди (`dispatch`) — одне місце запуску `pwsh`.
fn dispatcher(root: &Path, tokens: &[String]) -> Result<Command, String> {
    let script = root.join("tools").join("kit.ps1");
    if !script.is_file() {
        return Err(format!("диспетчер {} не знайдено", script.display()));
    }
    let Some(pwsh) = kit::proc::find_program("pwsh") else {
        return Err("pwsh (PowerShell 7+) не знайдено в PATH".to_string());
    };
    let argv =
        serde_json::to_string(tokens).map_err(|e| format!("KIT_ARGV не серіалізовано: {e}"))?;
    let mut cmd = Command::new(&pwsh);
    cmd.arg("-NoProfile")
        .arg("-File")
        .arg(&script)
        .env("KIT_ARGV", argv);
    Ok(cmd)
}

/// Передача команди PowerShell-диспетчеру через KIT_ARGV (ADR-0014); код диспетчера — код kit.exe.
fn dispatch(root: &Path, tokens: &[String]) -> i32 {
    let mut cmd = dispatcher(root, tokens).unwrap_or_else(|e| fail("kit", &e, 1));
    match cmd.status() {
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => fail(
            "kit",
            &format!(
                "{} не запустився: {e}",
                Path::new(cmd.get_program()).display()
            ),
            1,
        ),
    }
}

/// `kit config-preflight -RepoRoot <тека> [-Mode Strict|Lenient|Check] [-Workspace w] [-Source s] [-Truth t ...]`:
/// друкує JSON результату `config::preflight` (код 0, зупинка — поле `stop`); помилка виклику — код 2.
fn config_preflight(args: &[String]) -> i32 {
    const NAME: &str = "config-preflight";
    let spec = [
        ("RepoRoot", cli::Kind::Str),
        ("Mode", cli::Kind::Str),
        ("Workspace", cli::Kind::Str),
        ("Source", cli::Kind::Str),
        ("Truth", cli::Kind::List),
    ];
    let parsed = cli::parse(args, &spec).unwrap_or_else(|cli::UsageError(m)| fail(NAME, &m, 2));
    if !parsed.positional.is_empty() {
        fail(NAME, "позиційні аргументи не підтримуються", 2);
    }
    let text = |n: &str| match parsed.named.get(n) {
        Some(cli::Value::Str(s)) => Some(s.clone()),
        _ => None,
    };
    let Some(root) = text("RepoRoot") else {
        fail(NAME, "потрібен -RepoRoot", 2);
    };
    let mode = match text("Mode") {
        None => config::Mode::Strict,
        Some(m) => config::Mode::parse(&m)
            .unwrap_or_else(|| fail(NAME, "-Mode: Strict, Lenient або Check", 2)),
    };
    let truth = match parsed.named.get("Truth") {
        Some(cli::Value::List(l)) => l.clone(),
        _ => Vec::new(),
    };
    let report = config::preflight::report_json(
        Path::new(&root),
        mode,
        text("Workspace").as_deref(),
        text("Source").as_deref(),
        &truth,
    );
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{report}").and_then(|_| stdout.flush());
    0
}

/// Прихована підкоманда запуску раннера: два позиційні токени, далі аргументи раннера дослівно (вони можуть
/// бути `--config`, `--json-message`, `--version`, які `cli::parse` відхилив би). Код — код раннера; власна
/// помилка (раннера немає, не запустився) — `runner-exec: ERROR …` і код 1.
const RUNNER_EXEC_COMMAND: &str = "runner-exec";

fn runner_exec(args: &[OsString]) -> i32 {
    let [runner_path, cwd, rest @ ..] = args else {
        fail(
            RUNNER_EXEC_COMMAND,
            "очікувалось: <шлях раннера> <робоча тека> [аргумент…]",
            2,
        );
    };
    match runner::exec_inherit(Path::new(runner_path), Path::new(cwd), rest) {
        Ok(code) => code,
        Err(e) => fail(RUNNER_EXEC_COMMAND, &e.to_string(), 1),
    }
}

const VERDICTS_COMMAND: &str = "tool-verdicts";

/// `kit tool-verdicts [-InstalledPluginsPath p] [-RunnerPath p] [-RepoRoot p]`: один JSON з установленою Унікою й
/// вердиктами Уніки та раннера (без `-RepoRoot` — лише записи `scope: user`). Код 0, коли JSON
/// надруковано, зокрема на вердикті `error`.
fn tool_verdicts(args: &[String]) -> i32 {
    let spec = [
        ("InstalledPluginsPath", cli::Kind::Str),
        ("RunnerPath", cli::Kind::Str),
        ("RepoRoot", cli::Kind::Str),
    ];
    let parsed =
        cli::parse(args, &spec).unwrap_or_else(|cli::UsageError(m)| fail(VERDICTS_COMMAND, &m, 2));
    if parsed.help {
        println!(
            "usage: kit tool-verdicts [-InstalledPluginsPath <реєстр>] [-RunnerPath <раннер>] [-RepoRoot <корінь репозиторію>]"
        );
        return 0;
    }
    if !parsed.positional.is_empty() {
        fail(VERDICTS_COMMAND, "позиційних аргументів немає", 2);
    }
    let named = |n: &str| match parsed.named.get(n) {
        Some(cli::Value::Str(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    let registry = named("InstalledPluginsPath")
        .map(PathBuf::from)
        .or_else(unica::default_registry)
        .unwrap_or_else(|| {
            fail(
                VERDICTS_COMMAND,
                "домашню теку не визначено: вкажіть -InstalledPluginsPath",
                2,
            )
        });
    let repo_root = named("RepoRoot").map(PathBuf::from);
    let installation = unica::installation(&registry, repo_root.as_deref());
    let unica_verdict = unica::unica_verdict(&installation);
    let runner_path = named("RunnerPath").map(PathBuf::from);
    let runner_verdict =
        unica::runner_verdict(runner_path.as_deref(), &registry, repo_root.as_deref());
    let json = serde_json::json!({
        "unica": {
            "Installed": installation.installed,
            "Version": installation.version,
            "InstallPath": installation.install_path,
            "PathExists": installation.path_exists,
            "Reason": installation.reason,
            "Level": unica_verdict.level.as_str(),
            "Message": unica_verdict.message,
        },
        "runner": {
            "Level": runner_verdict.level.as_str(),
            "Message": runner_verdict.message,
            "Version": runner_verdict.version,
        },
    });
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{json}").and_then(|_| stdout.flush());
    0
}

const CHECK_COMMAND: &str = "check";

/// `kit check [-RepoRoot p] [-Workspace w] [-Source s] [-InstalledPluginsPath p] [-RunnerPath p] [-Quiet]`
/// префлайт `Mode::Check` → `check::run` → друк. Коди: 0/1/3 — звіт; 2 — помилка виклику;
/// зупинка префлайту (корінь не існує чи не git) — `check: ERROR …`, код 1, як у диспетчері.
fn check_command(args: &[String]) -> i32 {
    let spec = [
        ("RepoRoot", cli::Kind::Str),
        ("Workspace", cli::Kind::Str),
        ("Source", cli::Kind::Str),
        ("InstalledPluginsPath", cli::Kind::Str),
        ("RunnerPath", cli::Kind::Str),
        ("Quiet", cli::Kind::Switch),
    ];
    let parsed =
        cli::parse(args, &spec).unwrap_or_else(|cli::UsageError(m)| fail(CHECK_COMMAND, &m, 2));
    if parsed.help {
        println!(
            "usage: kit check [-InstalledPluginsPath <значення>] [-Quiet] [-RepoRoot <значення>] [-RunnerPath <значення>] [-Source <значення>] [-Workspace <значення>]"
        );
        return 0;
    }
    if let Some(first) = parsed.positional.first() {
        fail(
            CHECK_COMMAND,
            &format!(
                "позиційний токен '{first}': команди сховища приймають лише -Ім'я значення і -Прапорець (pwsh -File розщеплює -Ім'я:значення на два токени — пиши -Ім'я значення)"
            ),
            2,
        );
    }
    let text = |n: &str| match parsed.named.get(n) {
        Some(cli::Value::Str(s)) => Some(s.clone()),
        _ => None,
    };
    let quiet = matches!(parsed.named.get("Quiet"), Some(cli::Value::Switch(true)));
    let registry = text("InstalledPluginsPath")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(unica::default_registry)
        .unwrap_or_else(|| {
            fail(
                CHECK_COMMAND,
                "домашню теку не визначено: вкажіть -InstalledPluginsPath",
                2,
            )
        });
    let repo_root = match text("RepoRoot") {
        Some(r) => PathBuf::from(r),
        None => std::env::current_dir()
            .unwrap_or_else(|e| fail(CHECK_COMMAND, &format!("поточна тека не визначена: {e}"), 1)),
    };
    let ctx = config::preflight(&repo_root, config::Mode::Check)
        .unwrap_or_else(|stop| fail(CHECK_COMMAND, &stop.message, 1));
    let opts = check::Options {
        workspace: text("Workspace"),
        source: text("Source"),
        registry,
        runner: text("RunnerPath")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
    };
    let report =
        check::run(&ctx, &opts).unwrap_or_else(|check::UsageError(m)| fail(CHECK_COMMAND, &m, 2));
    if !quiet {
        check::print(&report, Path::new(&ctx.repo_root));
        let _ = std::io::stdout().flush();
    }
    report.code
}

const SESSION_CHECK_COMMAND: &str = "session-check";

/// `kit session-check [-RepoRoot p] [-Workspace w] [-Source s] [-AsJson] [-InstalledPluginsPath p] [-RunnerPath p]`
/// префлайт `Mode::Lenient` → `check::run` → сигнали джерел `truth: storage`. Коди — шапка модуля
/// `session_check::command`; виклик: невідомий параметр (зокрема `-Apply`) — 2, `-Help` — 0, корінь не
/// існує чи не git — `session-check: ERROR …`, код 1.
fn session_check_command(args: &[String]) -> i32 {
    const NAME: &str = SESSION_CHECK_COMMAND;
    let spec = [
        ("RepoRoot", cli::Kind::Str),
        ("Workspace", cli::Kind::Str),
        ("Source", cli::Kind::Str),
        ("AsJson", cli::Kind::Switch),
        ("InstalledPluginsPath", cli::Kind::Str),
        ("RunnerPath", cli::Kind::Str),
    ];
    let parsed = cli::parse(args, &spec).unwrap_or_else(|cli::UsageError(m)| fail(NAME, &m, 2));
    if parsed.help {
        println!(
            "usage: kit session-check [-AsJson] [-InstalledPluginsPath <значення>] [-RepoRoot <значення>] [-RunnerPath <значення>] [-Source <значення>] [-Workspace <значення>]"
        );
        return 0;
    }
    if let Some(first) = parsed.positional.first() {
        fail(
            NAME,
            &format!(
                "позиційний токен '{first}': команди сховища приймають лише -Ім'я значення і -Прапорець (pwsh -File розщеплює -Ім'я:значення на два токени — пиши -Ім'я значення)"
            ),
            2,
        );
    }
    let text = |n: &str| match parsed.named.get(n) {
        Some(cli::Value::Str(s)) => Some(s.clone()),
        _ => None,
    };
    let as_json = matches!(parsed.named.get("AsJson"), Some(cli::Value::Switch(true)));
    let registry = text("InstalledPluginsPath")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(unica::default_registry)
        .unwrap_or_else(|| {
            fail(
                NAME,
                "домашню теку не визначено: вкажіть -InstalledPluginsPath",
                2,
            )
        });
    let repo_root = match text("RepoRoot") {
        Some(r) => PathBuf::from(r),
        None => std::env::current_dir()
            .unwrap_or_else(|e| fail(NAME, &format!("поточна тека не визначена: {e}"), 1)),
    };
    let ctx = config::preflight(&repo_root, config::Mode::Lenient)
        .unwrap_or_else(|stop| fail(NAME, &stop.message, 1));
    let opts = session_check::command::Options {
        check: check::Options {
            workspace: text("Workspace"),
            source: text("Source"),
            registry,
            runner: text("RunnerPath")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
        },
        as_json,
    };
    let mut stdout = std::io::stdout().lock();
    session_check::command::run(&ctx, &opts, &mut stdout)
        .unwrap_or_else(|check::UsageError(m)| fail(NAME, &m, 2))
}

/// `kit adopt [-RepoRoot p] [-Workspace w] [-Source s] [-Ref r] [-Apply]`: префлайт `Mode::Strict` → `adopt::run`.
/// Коди: 0 — прийнято чи нічого приймати; 1 — зупинка (`adopt: ERROR …`); 2 — помилка виклику.
fn adopt_command(args: &[String]) -> i32 {
    const NAME: &str = adopt::COMMAND;
    let Some((parsed, ctx)) = storage_command(NAME, args, &["Workspace", "Source", "Ref"]) else {
        return 0;
    };
    let opts = adopt::Options {
        workspace: str_arg(&parsed, "Workspace"),
        source: str_arg(&parsed, "Source"),
        reference: str_arg(&parsed, "Ref"),
        apply: switch_arg(&parsed, "Apply"),
    };
    adopt::run(&ctx, &opts).unwrap_or_else(|m| fail(NAME, &m, 1))
}

/// `-Version`: ціле від 1 (`ValidateRange` у PowerShell-версії); інакше код 2.
fn version_arg(parsed: &cli::Parsed) -> Option<u64> {
    str_arg(parsed, "Version").map(|v| match v.trim().parse::<u64>() {
        Ok(n) if n >= 1 => n,
        _ => fail(
            verify::COMMAND,
            &format!("-Version: значення '{v}' не є цілим числом від 1"),
            2,
        ),
    })
}

/// `kit verify [-RepoRoot p] [-Workspace w] [-Source s] [-Ref r] [-Version n] [-RunnerPath p] [-Apply]`: префлайт
/// `Mode::Strict` → `verify::run`. Коди: 0 — рівні чи звіряти нічого; 1 — зупинка (`verify: ERROR …`); 2 — помилка
/// виклику (зокрема `-Version` без числа чи менше 1); 4 — є наступний крок (звірочний коміт, push, розбір).
fn verify_command(args: &[String]) -> i32 {
    const NAME: &str = verify::COMMAND;
    let Some((parsed, ctx)) = storage_command_checked(
        NAME,
        args,
        &["Workspace", "Source", "Ref", "Version", "RunnerPath"],
        &|p| {
            let _ = version_arg(p);
        },
    ) else {
        return 0;
    };
    let version = version_arg(&parsed);
    let opts = verify::Options {
        workspace: str_arg(&parsed, "Workspace"),
        source: str_arg(&parsed, "Source"),
        apply: switch_arg(&parsed, "Apply"),
        reference: str_arg(&parsed, "Ref"),
        version,
        runner_path: str_arg(&parsed, "RunnerPath")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from),
    };
    verify::run(&ctx, &opts).unwrap_or_else(|m| fail(NAME, &m, 1))
}

/// `-Ім'я <ціле>` параметра `sync`: ціле число; інакше код 2 (як прив'язка `[int]` у PowerShell-версії).
fn int_arg(parsed: &cli::Parsed, name: &str) -> Option<i64> {
    str_arg(parsed, name).map(|v| match v.trim().parse::<i32>() {
        Ok(n) => i64::from(n),
        Err(_) => fail(
            sync::COMMAND,
            &format!("-{name}: значення '{v}' не є цілим числом"),
            2,
        ),
    })
}

/// `kit sync [-RepoRoot p] [-Workspace w] [-Source s] [-MaxVersions n] [-MergeInto b] [-FromVersion n] [-DumpPlatform v]
/// [-ForVersion n] [-SkipVersion n] [-RunnerPath p] [-PlatformRoot p] [-PlatformRootX86 p] [-FromLatest] [-MergeMain]
/// [-Apply]`: префлайт `Mode::Strict` → `sync::run`. Коди: 0 — готово чи синхронізувати нічого; 1 — зупинка
/// (`sync: ERROR …` чи відмова push дзеркала); 2 — помилка виклику; 4 — дзеркало оновлено, злиття в основну гілку
/// не вдалось.
fn sync_command(args: &[String]) -> i32 {
    const NAME: &str = sync::COMMAND;
    let Some((parsed, ctx)) = storage_command_full(
        NAME,
        args,
        &[
            "Workspace",
            "Source",
            "MaxVersions",
            "MergeInto",
            "FromVersion",
            "DumpPlatform",
            "ForVersion",
            "SkipVersion",
            "RunnerPath",
            "PlatformRoot",
            "PlatformRootX86",
        ],
        &["FromLatest", "MergeMain"],
        &|p| {
            for n in ["MaxVersions", "FromVersion", "ForVersion", "SkipVersion"] {
                let _ = int_arg(p, n);
            }
        },
    ) else {
        return 0;
    };
    let path_arg = |n: &str| {
        str_arg(&parsed, n)
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    };
    let stub_path = plugin_root()
        .unwrap_or_else(|m| fail(NAME, &m, 1))
        .join("tools")
        .join("assets")
        .join("empty-extension");
    let opts = sync::Options {
        workspace: str_arg(&parsed, "Workspace"),
        source: str_arg(&parsed, "Source"),
        apply: switch_arg(&parsed, "Apply"),
        max_versions: int_arg(&parsed, "MaxVersions").unwrap_or(0),
        merge_main: switch_arg(&parsed, "MergeMain"),
        from_version: int_arg(&parsed, "FromVersion"),
        from_latest: switch_arg(&parsed, "FromLatest"),
        merge_into: str_arg(&parsed, "MergeInto"),
        dump_platform: str_arg(&parsed, "DumpPlatform"),
        for_version: int_arg(&parsed, "ForVersion"),
        skip_version: int_arg(&parsed, "SkipVersion"),
        runner_path: path_arg("RunnerPath"),
        platform_root: path_arg("PlatformRoot"),
        platform_root_x86: path_arg("PlatformRootX86"),
        stub_path,
    };
    sync::run(&ctx, &opts).unwrap_or_else(|m| fail(NAME, &m, 1))
}

/// `kit dump [-RepoRoot p] [-Workspace w] [-Source s] [-PlatformRoot p] [-Apply]`: префлайт `Mode::Strict` → `dump::run`.
/// Коди: 0 — прев'ю, дамп виконано чи вивантажувати нічого; 1 — зупинка (`dump: ERROR …`); 2 — помилка виклику.
fn dump_command(args: &[String]) -> i32 {
    const NAME: &str = dump::COMMAND;
    let Some((parsed, ctx)) = storage_command(NAME, args, &["Workspace", "Source", "PlatformRoot"])
    else {
        return 0;
    };
    let opts = dump::Options {
        workspace: str_arg(&parsed, "Workspace"),
        source: str_arg(&parsed, "Source"),
        apply: switch_arg(&parsed, "Apply"),
        platform_root: str_arg(&parsed, "PlatformRoot")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from),
    };
    dump::run(&ctx, &opts).unwrap_or_else(|m| fail(NAME, &m, 1))
}

/// `kit install-hooks [-RepoRoot p] [-Apply]`: префлайт `Mode::Strict` → `install_hooks::run`. `-Workspace`/`-Source`
/// не приймаються свідомо: git-хуки ставляться на весь репозиторій (помилка виклику, код 2).
/// Коди: 0 — покладено чи прев'ю; 1 — зупинка чи error аудиту; 2 — помилка виклику; 3 — аудит не вдався.
fn install_hooks_command(args: &[String]) -> i32 {
    const NAME: &str = install_hooks::COMMAND;
    let Some((parsed, ctx)) = storage_command(NAME, args, &[]) else {
        return 0;
    };
    install_hooks::run(&ctx, switch_arg(&parsed, "Apply")).unwrap_or_else(|m| fail(NAME, &m, 1))
}

/// `kit supply-marker [-RepoRoot p] [-Workspace w] [-Source s] [-Apply]`: префлайт `Mode::Strict` →
/// `supply_marker::run`. Коди: 0 — записано, актуальна чи прев'ю; 1 — зупинка; 2 — помилка виклику.
fn supply_marker_command(args: &[String]) -> i32 {
    const NAME: &str = supply_marker::COMMAND;
    let Some((parsed, ctx)) = storage_command(NAME, args, &["Workspace", "Source"]) else {
        return 0;
    };
    let opts = supply_marker::Options {
        workspace: str_arg(&parsed, "Workspace"),
        source: str_arg(&parsed, "Source"),
        apply: switch_arg(&parsed, "Apply"),
    };
    supply_marker::run(&ctx, &opts).unwrap_or_else(|m| fail(NAME, &m, 1))
}

/// Спільний вхід команди сховища (форма диспетчера `kit.ps1`): розбір `-RepoRoot`, рядкових параметрів `names` і
/// `-Apply`; `-Help` — usage і `None` (код 0); позиційний токен — код 2; префлайт `Mode::Strict` — зупинка з кодом 1.
fn storage_command(
    name: &str,
    args: &[String],
    names: &[&'static str],
) -> Option<(cli::Parsed, config::Context)> {
    storage_command_checked(name, args, names, &|_| {})
}

/// `storage_command` з перевіркою значень параметрів ДО префлайту (як `ValidateRange` у PowerShell): помилка виклику
/// (код 2) не залежить від стану репозиторію.
fn storage_command_checked(
    name: &str,
    args: &[String],
    names: &[&'static str],
    validate: &dyn Fn(&cli::Parsed),
) -> Option<(cli::Parsed, config::Context)> {
    storage_command_full(name, args, names, &[], validate)
}

/// `storage_command_checked` з додатковими прапорцями (крім `-Apply`).
fn storage_command_full(
    name: &str,
    args: &[String],
    names: &[&'static str],
    switches: &[&'static str],
    validate: &dyn Fn(&cli::Parsed),
) -> Option<(cli::Parsed, config::Context)> {
    let mut spec: Vec<(&str, cli::Kind)> = vec![("RepoRoot", cli::Kind::Str)];
    spec.extend(names.iter().map(|n| (*n, cli::Kind::Str)));
    spec.extend(switches.iter().map(|n| (*n, cli::Kind::Switch)));
    spec.push(("Apply", cli::Kind::Switch));
    let parsed = cli::parse(args, &spec).unwrap_or_else(|cli::UsageError(m)| fail(name, &m, 2));
    if parsed.help {
        let mut all: Vec<&str> = spec.iter().map(|(n, _)| *n).collect();
        all.sort_unstable();
        let usage: Vec<String> = all
            .iter()
            .map(|n| {
                if *n == "Apply" || switches.contains(n) {
                    format!("[-{n}]")
                } else {
                    format!("[-{n} <значення>]")
                }
            })
            .collect();
        println!("usage: kit {name} {}", usage.join(" "));
        return None;
    }
    if let Some(first) = parsed.positional.first() {
        fail(
            name,
            &format!(
                "позиційний токен '{first}': команди сховища приймають лише -Ім'я значення і -Прапорець (pwsh -File розщеплює -Ім'я:значення на два токени — пиши -Ім'я значення)"
            ),
            2,
        );
    }
    validate(&parsed);
    let repo_root = match str_arg(&parsed, "RepoRoot") {
        Some(r) => PathBuf::from(r),
        None => std::env::current_dir()
            .unwrap_or_else(|e| fail(name, &format!("поточна тека не визначена: {e}"), 1)),
    };
    let ctx = config::preflight(&repo_root, config::Mode::Strict)
        .unwrap_or_else(|stop| fail(name, &stop.message, 1));
    Some((parsed, ctx))
}

fn str_arg(parsed: &cli::Parsed, name: &str) -> Option<String> {
    match parsed.named.get(name) {
        Some(cli::Value::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

fn switch_arg(parsed: &cli::Parsed, name: &str) -> bool {
    matches!(parsed.named.get(name), Some(cli::Value::Switch(true)))
}

/// Помилка команди процесу в контракті `Write-KitError`: перший рядок `<команда>: ERROR <причина>`; для коду 2 — вказівка
/// `usage: <команда> -Help`, інакше решта тексту (після першого рядка) — підказка.
fn process_fail(command: &str, message: &str, code: i32) -> ! {
    let mut lines = message.split('\n').map(|l| l.trim_end_matches('\r'));
    let first = lines.next().unwrap_or("");
    let prefix = format!("{command}:");
    let first = match first.strip_prefix(prefix.as_str()) {
        Some(rest) => {
            let rest = rest.trim_start();
            rest.strip_prefix("ERROR").map_or(rest, str::trim_start)
        }
        None => first,
    };
    eprintln!("{command}: ERROR {first}");
    if code == 2 {
        eprintln!("usage: {command} -Help");
    } else {
        let hint = lines.collect::<Vec<_>>().join("\n");
        if !hint.trim().is_empty() {
            eprintln!("{}", hint.trim_matches('\n'));
        }
    }
    exit(code)
}

fn print_lines(lines: &[String]) {
    let mut stdout = std::io::stdout().lock();
    for l in lines {
        let _ = writeln!(stdout, "{l}");
    }
    let _ = stdout.flush();
}

fn text_arg(parsed: &cli::Parsed, name: &str) -> Option<String> {
    match parsed.named.get(name) {
        Some(cli::Value::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

fn process_cwd(name: &str) -> PathBuf {
    std::env::current_dir()
        .unwrap_or_else(|e| process_fail(name, &format!("поточна тека не визначена: {e}"), 1))
}

/// `kit doc <файл> [запит] | find <regex>`: профіль checkout-а → `doc::run`; помилка виклику — код 2.
fn doc_command(args: &[String]) -> i32 {
    const NAME: &str = doc::COMMAND;
    let spec = [
        ("Level", cli::Kind::Str),
        ("Depth", cli::Kind::Str),
        ("In", cli::Kind::Str),
        ("CaseSensitive", cli::Kind::Switch),
        ("Max", cli::Kind::Str),
    ];
    let parsed =
        cli::parse(args, &spec).unwrap_or_else(|cli::UsageError(m)| process_fail(NAME, &m, 2));
    if parsed.help {
        let topic = parsed.positional.iter().find_map(|t| doc::help_topic(t));
        println!("{}", topic.unwrap_or(doc::usage()));
        return 0;
    }
    let cwd = process_cwd(NAME);
    let prof =
        profile::Profile::load(&cwd).unwrap_or_else(|e| process_fail(NAME, &e.message, e.code));
    let field = |path: &str| -> Option<Vec<String>> {
        match prof.value(path) {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::Array(a)) => Some(a.iter().map(profile::ps_string).collect()),
            Some(v) => Some(vec![profile::ps_string(v)]),
        }
    };
    let fields = doc::Fields {
        specs: field("docs.specs"),
        plans: field("docs.plans"),
        docs: field("docs.docs"),
    };
    let opts = doc::Options {
        level: text_arg(&parsed, "Level").or_else(|| text_arg(&parsed, "Depth")),
        in_kind: text_arg(&parsed, "In"),
        case_sensitive: matches!(
            parsed.named.get("CaseSensitive"),
            Some(cli::Value::Switch(true))
        ),
        max: text_arg(&parsed, "Max"),
    };
    let o = doc::run(&parsed.positional, &opts, &prof.root, &fields, &cwd);
    print_lines(&o.out);
    if !o.err.is_empty() {
        let msg = o
            .err
            .iter()
            .filter(|l| !l.starts_with("usage: doc"))
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        process_fail(NAME, &msg, o.code);
    }
    o.code
}

/// `kit kit-setup [-DryRun] [-Json] [-No…] | -SetVersion [-DryRun]`.
fn kit_setup_command(args: &[String]) -> i32 {
    const NAME: &str = kit_setup::COMMAND;
    let spec = [
        ("DryRun", cli::Kind::Switch),
        ("Json", cli::Kind::Switch),
        ("NoPermissions", cli::Kind::Switch),
        ("NoGitignore", cli::Kind::Switch),
        ("NoProfile", cli::Kind::Switch),
        ("NoWorktreeInclude", cli::Kind::Switch),
        ("SetVersion", cli::Kind::Switch),
    ];
    let parsed =
        cli::parse(args, &spec).unwrap_or_else(|cli::UsageError(m)| process_fail(NAME, &m, 2));
    if parsed.help {
        println!("{}", kit_setup::usage());
        return 0;
    }
    if let Some(first) = parsed.positional.first() {
        process_fail(NAME, &format!("неочікуваний аргумент '{first}'"), 2);
    }
    let on = |n: &str| matches!(parsed.named.get(n), Some(cli::Value::Switch(true)));
    let a = kit_setup::Args {
        positional: parsed.positional.clone(),
        dry: on("DryRun"),
        json: on("Json"),
        no_permissions: on("NoPermissions"),
        no_gitignore: on("NoGitignore"),
        no_profile: on("NoProfile"),
        no_worktree_include: on("NoWorktreeInclude"),
        set_version: on("SetVersion"),
    };
    let plugin = plugin_root().unwrap_or_else(|e| process_fail(NAME, &e, 3));
    match kit_setup::run(&process_cwd(NAME), &plugin, &a) {
        Ok(lines) => {
            print_lines(&lines);
            0
        }
        Err(f) => process_fail(NAME, &f.message, f.code),
    }
}

/// `kit sdd <підкоманда> [<plan.md>] <задача> …` (ADR-0027 п. 3).
fn sdd_command(args: &[String]) -> i32 {
    const NAME: &str = sdd::COMMAND;
    let spec = [
        ("Commits", cli::Kind::Str),
        ("Model", cli::Kind::Str),
        ("Review", cli::Kind::Str),
        ("Round", cli::Kind::Str),
        ("Weight", cli::Kind::Str),
        ("Note", cli::Kind::Str),
        ("Type", cli::Kind::Str),
        ("Source", cli::Kind::Str),
        ("ApprovedBy", cli::Kind::Str),
        ("Timeout", cli::Kind::Str),
        ("Interval", cli::Kind::Str),
    ];
    let parsed =
        cli::parse(args, &spec).unwrap_or_else(|cli::UsageError(m)| process_fail(NAME, &m, 2));
    if parsed.help {
        println!("{}", sdd::USAGE);
        return 0;
    }
    let o = sdd::Opts {
        commits: text_arg(&parsed, "Commits"),
        model: text_arg(&parsed, "Model"),
        review: text_arg(&parsed, "Review"),
        round: text_arg(&parsed, "Round"),
        weight: text_arg(&parsed, "Weight"),
        note: text_arg(&parsed, "Note"),
        kind: text_arg(&parsed, "Type"),
        source: text_arg(&parsed, "Source"),
        approved_by: text_arg(&parsed, "ApprovedBy"),
    };
    let r = sdd::run(&process_cwd(NAME), &parsed.positional, &o);
    print_lines(&r.out);
    for l in &r.err {
        eprintln!("{l}");
    }
    match r.fail {
        Some(f) => process_fail(NAME, &f.message, f.code),
        None => 0,
    }
}

/// `kit review-pack <base> [<head>] [-Out f] [-Context n] [-Exclude g]... [-Split кб] [-Branch]`.
fn review_pack_command(args: &[String]) -> i32 {
    const NAME: &str = review_pack::COMMAND;
    let spec = [
        ("Out", cli::Kind::Str),
        ("Context", cli::Kind::Str),
        ("Exclude", cli::Kind::List),
        ("Split", cli::Kind::Str),
        ("Branch", cli::Kind::Switch),
    ];
    let parsed =
        cli::parse(args, &spec).unwrap_or_else(|cli::UsageError(m)| process_fail(NAME, &m, 2));
    if parsed.help {
        println!("{}", review_pack::USAGE);
        return 0;
    }
    let a = review_pack::Args {
        positional: parsed.positional.clone(),
        out: text_arg(&parsed, "Out"),
        context: text_arg(&parsed, "Context"),
        exclude: match parsed.named.get("Exclude") {
            Some(cli::Value::List(l)) => l.clone(),
            _ => Vec::new(),
        },
        split: text_arg(&parsed, "Split"),
        branch: matches!(parsed.named.get("Branch"), Some(cli::Value::Switch(true))),
    };
    match review_pack::run(&process_cwd(NAME), &a) {
        Ok(lines) => {
            print_lines(&lines);
            0
        }
        Err(s) => process_fail(NAME, &s.message, s.code),
    }
}

fn main() {
    kit::install_panic_hook();
    let raw: Vec<OsString> = std::env::args_os().skip(1).collect();
    if raw
        .first()
        .and_then(|a| a.to_str())
        .is_some_and(|a| is_command(a, RUNNER_EXEC_COMMAND))
    {
        exit(runner_exec(&raw[1..]));
    }
    let mut tokens = Vec::new();
    for a in raw {
        match a.into_string() {
            Ok(s) => tokens.push(s),
            Err(raw) => fail(
                "kit",
                &format!("аргумент {raw:?} — не коректний Unicode"),
                2,
            ),
        }
    }
    let Some(command) = tokens.first().cloned() else {
        fail(
            "kit",
            "команду не вказано; usage: kit <команда> [аргументи] (kit -Help)",
            2,
        );
    };
    if is_command(&command, FINGERPRINT_COMMAND) {
        exit(source_fingerprint(&tokens[1..]));
    }
    if is_command(&command, VERDICTS_COMMAND) {
        exit(tool_verdicts(&tokens[1..]));
    }
    if is_command(&command, session_start::COMMAND) {
        // Хук старту сесії (ADR-0014): код 0 завжди, вивід — одним записом або жодного.
        let out = plugin_root()
            .ok()
            .and_then(|root| session_start::run(&root));
        if let Some(text) = out {
            let mut stdout = std::io::stdout().lock();
            let _ = stdout
                .write_all(text.as_bytes())
                .and_then(|_| stdout.flush());
        }
        exit(0);
    }
    if is_command(&command, subagent_start::COMMAND) {
        // Хук SubagentStart: код 0 завжди, вивід — одним записом або жодного (блокувати хук не може).
        let out = plugin_root()
            .ok()
            .and_then(|root| subagent_start::run_stdin(&root));
        if let Some(text) = out {
            let mut stdout = std::io::stdout().lock();
            let _ = stdout
                .write_all(text.as_bytes())
                .and_then(|_| stdout.flush());
        }
        exit(0);
    }
    if is_command(&command, pretool_1c::COMMAND) {
        // Хук PreToolUse: лише підказка про Уніку; код 0 завжди, вивід — одним записом або жодного.
        if let Some(text) = pretool_1c::run_stdin() {
            let mut stdout = std::io::stdout().lock();
            let _ = stdout
                .write_all(text.as_bytes())
                .and_then(|_| stdout.flush());
        }
        exit(0);
    }
    if is_command(&command, "config-preflight") {
        exit(config_preflight(&tokens[1..]));
    }
    if is_command(&command, CHECK_COMMAND) {
        exit(check_command(&tokens[1..]));
    }
    if is_command(&command, SESSION_CHECK_COMMAND) {
        exit(session_check_command(&tokens[1..]));
    }
    if is_command(&command, install_hooks::COMMAND) {
        exit(install_hooks_command(&tokens[1..]));
    }
    if is_command(&command, supply_marker::COMMAND) {
        exit(supply_marker_command(&tokens[1..]));
    }
    if is_command(&command, verify::COMMAND) {
        exit(verify_command(&tokens[1..]));
    }
    if is_command(&command, env_check::COMMAND) {
        exit(env_command(&tokens[1..]));
    }
    if is_command(&command, provision::COMMAND) {
        exit(provision_command(&tokens[1..]));
    }
    if is_command(&command, dump::COMMAND) {
        exit(dump_command(&tokens[1..]));
    }
    if is_command(&command, sync::COMMAND) {
        exit(sync_command(&tokens[1..]));
    }
    if is_command(&command, adopt::COMMAND) {
        exit(adopt_command(&tokens[1..]));
    }
    if is_command(&command, doc::COMMAND) {
        exit(doc_command(&tokens[1..]));
    }
    if is_command(&command, kit_setup::COMMAND) {
        exit(kit_setup_command(&tokens[1..]));
    }
    if is_command(&command, pr_gate::COMMAND) {
        exit(pr_gate_command(&tokens[1..]));
    }
    if is_command(&command, sdd::COMMAND) {
        exit(sdd_command(&tokens[1..]));
    }
    if is_command(&command, review_pack::COMMAND) {
        exit(review_pack_command(&tokens[1..]));
    }
    if is_command(&command, "session-board") {
        // Перенесена команда (ADR-0014): вивід і код — як у PowerShell-версії, байти без перетворень.
        let cwd = std::env::current_dir().unwrap_or_else(|e| {
            fail(
                "session-board",
                &format!("поточна тека не визначена: {e}"),
                1,
            )
        });
        let o = session_board::run(&tokens[1..], &cwd);
        let mut stdout = std::io::stdout().lock();
        let _ = stdout
            .write_all(o.stdout.as_bytes())
            .and_then(|_| stdout.flush());
        let mut stderr = std::io::stderr().lock();
        let _ = stderr
            .write_all(o.stderr.as_bytes())
            .and_then(|_| stderr.flush());
        exit(o.code);
    }
    let root = plugin_root();
    // Параметр замість команди: довідка чи помилка виклику — та сама форма розбору, що в команд.
    if command.starts_with('-') {
        match cli::parse(&tokens[..1], &[]) {
            Ok(p) if p.help => {
                print_help(root.as_deref().ok());
                exit(0);
            }
            Ok(_) => {}
            Err(cli::UsageError(msg)) => fail(
                "kit",
                &format!("{msg}; usage: kit <команда> [аргументи]"),
                2,
            ),
        }
    }
    let root = root.unwrap_or_else(|e| fail("kit", &e, 1));
    exit(dispatch(&root, &tokens));
}

/// `kit pr-gate <крок> …` (ADR-0027 п. 3; межа безпеки ADR-0017).
fn pr_gate_command(args: &[String]) -> i32 {
    const NAME: &str = pr_gate::COMMAND;
    let spec = [
        ("Base", cli::Kind::Str),
        ("Title", cli::Kind::Str),
        ("BodyFile", cli::Kind::Str),
        ("MergeableTimeout", cli::Kind::Str),
        ("Draft", cli::Kind::Switch),
        ("Squash", cli::Kind::Switch),
        ("Merge", cli::Kind::Switch),
        ("Resume", cli::Kind::Switch),
    ];
    let parsed =
        cli::parse(args, &spec).unwrap_or_else(|cli::UsageError(m)| process_fail(NAME, &m, 2));
    if parsed.help {
        println!("{}", pr_gate::USAGE);
        return 0;
    }
    let switch = |n: &str| matches!(parsed.named.get(n), Some(cli::Value::Switch(true)));
    let o = pr_gate::Opts {
        base: text_arg(&parsed, "Base"),
        title: text_arg(&parsed, "Title"),
        body_file: text_arg(&parsed, "BodyFile"),
        mergeable_timeout: text_arg(&parsed, "MergeableTimeout"),
        draft: switch("Draft"),
        squash: switch("Squash"),
        merge: switch("Merge"),
        resume: switch("Resume"),
    };
    match pr_gate::run(&process_cwd(NAME), &parsed.positional, &o) {
        Ok(code) => code,
        Err(f) => process_fail(NAME, &f.message, f.code),
    }
}

/// `kit provision [-RepoRoot p] [-Workspace w] [-Source s] [-Template f.dt] [-Remember] [-ServerBase Existing]
/// [-RunnerPath p] [-Apply]`: префлайт `Mode::Strict` → `provision::run`. `-ServerBase` приймає лише `Existing`
/// (ValidateSet у PowerShell-версії): інше значення — помилка виклику, код 2, до префлайту.
/// Коди: 0 — прев'ю чи виконано; 1 — зупинка; 2 — помилка виклику.
fn provision_command(args: &[String]) -> i32 {
    const NAME: &str = provision::COMMAND;
    let mut spec: Vec<(&str, cli::Kind)> = vec![
        ("RepoRoot", cli::Kind::Str),
        ("Workspace", cli::Kind::Str),
        ("Source", cli::Kind::Str),
        ("Template", cli::Kind::Str),
        ("ServerBase", cli::Kind::Str),
        ("RunnerPath", cli::Kind::Str),
    ];
    spec.push(("Remember", cli::Kind::Switch));
    spec.push(("Apply", cli::Kind::Switch));
    let parsed = cli::parse(args, &spec).unwrap_or_else(|cli::UsageError(m)| fail(NAME, &m, 2));
    if parsed.help {
        println!(
            "usage: kit provision [-RepoRoot <значення>] [-Workspace <значення>] [-Source <значення>] [-Template <значення>] [-Remember] [-ServerBase <Existing>] [-RunnerPath <значення>] [-Apply]"
        );
        return 0;
    }
    if let Some(first) = parsed.positional.first() {
        fail(
            NAME,
            &format!(
                "позиційний токен '{first}': команди сховища приймають лише -Ім'я значення і -Прапорець (pwsh -File розщеплює -Ім'я:значення на два токени — пиши -Ім'я значення)"
            ),
            2,
        );
    }
    let server_base = str_arg(&parsed, "ServerBase");
    if let Some(v) = &server_base
        && !v.eq_ignore_ascii_case("Existing")
    {
        fail(
            NAME,
            &format!("-ServerBase: значення '{v}' недопустиме; допустиме лише Existing"),
            2,
        );
    }
    let repo_root = match str_arg(&parsed, "RepoRoot") {
        Some(r) => PathBuf::from(r),
        None => std::env::current_dir()
            .unwrap_or_else(|e| fail(NAME, &format!("поточна тека не визначена: {e}"), 1)),
    };
    let ctx = config::preflight(&repo_root, config::Mode::Strict)
        .unwrap_or_else(|stop| fail(NAME, &stop.message, 1));
    let opts = provision::Options {
        workspace: str_arg(&parsed, "Workspace"),
        source: str_arg(&parsed, "Source"),
        apply: switch_arg(&parsed, "Apply"),
        template: str_arg(&parsed, "Template"),
        remember: switch_arg(&parsed, "Remember"),
        server_base: server_base.filter(|v| !v.is_empty()),
        runner_path: str_arg(&parsed, "RunnerPath")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from),
    };
    provision::run(&ctx, &opts).unwrap_or_else(|m| fail(NAME, &m, 1))
}

/// `kit env [-InstalledPluginsPath p] [-RunnerPath p] [-PlatformRoot p]`: перевірка середовища (перенос
/// `check-environment.ps1`). Коди: 0 — конвеєр запуститься; 1 — не виконано обов'язкову умову; 2 — помилка виклику.
fn env_command(args: &[String]) -> i32 {
    const NAME: &str = env_check::COMMAND;
    let spec = [
        ("InstalledPluginsPath", cli::Kind::Str),
        ("RunnerPath", cli::Kind::Str),
        ("PlatformRoot", cli::Kind::Str),
    ];
    let parsed = cli::parse(args, &spec).unwrap_or_else(|cli::UsageError(m)| fail(NAME, &m, 2));
    if parsed.help {
        println!(
            "usage: kit env [-InstalledPluginsPath <реєстр>] [-RunnerPath <раннер>] [-PlatformRoot <корінь платформ>]"
        );
        return 0;
    }
    if let Some(first) = parsed.positional.first() {
        fail(
            NAME,
            &format!("позиційний токен '{first}': команда приймає лише -Ім'я значення"),
            2,
        );
    }
    let opts = env_check::Options {
        installed_plugins_path: str_arg(&parsed, "InstalledPluginsPath").map(PathBuf::from),
        runner_path: str_arg(&parsed, "RunnerPath")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from),
        platform_root: str_arg(&parsed, "PlatformRoot")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from),
    };
    env_check::run(&opts).unwrap_or_else(|m| fail(NAME, &m, 2))
}
