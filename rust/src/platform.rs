// Платформа 1С (`1cv8.exe`, режим DESIGNER) як інструмент kit: ЄДИНЕ місце, де Rust-код kit будує шлях платформи й
// запускає її процес; поза цим модулем запуск платформи ловить запобіжник rust/tests/git_guard.rs. Динамічний
// `Command::new` у модулі один — приватна функція `platform_command`; усе, що запускає платформу, йде через неї.
//
// Модуль має лише операції, які кличуть `verify` і `dump`: `ConfigurationRepositoryUpdateCfg` (verify) і
// `DumpConfigToFiles` (verify — у базі агента, dump — у дев-базі людини, лише читання) та пошук платформи на диску.
// Прив'язку ІБ до сховища не переносимо: UpdateCfg основної конфігурації її не потребує (вимір спайку,
// StoragePlatform.psm1); kit у сховище не пише. Запобіжник у rust/tests/git_guard.rs відхиляє в цьому модулі
// будь-які операції запису у сховище.
//
// Еталон поведінки — tools/lib/V8.psm1 (`Invoke-V8Designer`, `Assert-V8InfobaseNotBusy`, `Assert-NoLicenseProblem`) і
// tools/lib/StoragePlatform.psm1 (`Invoke-KitStorageUpdate`, `Invoke-KitStorageCheckout`): ті самі аргументи, ті самі
// тексти зупинок. Аргументи йдуть ОДНИМ рядком (`raw_arg`), як `Start-Process -ArgumentList` у PowerShell, а вивід
// платформи читається з файла `/Out`. Пароль нікуди не друкується: ні в зупинках, ні в журналі.

use crate::path_safety::{assert_build_path, assert_safe_work_path, remove_directory};
use crate::unica_step;
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

/// Ім'я виконуваного файла платформи в теці bin версії.
const EXE_NAME: &str = "1cv8.exe";

/// Службові файли платформи, які дамп лишає в теці: прибираються (`$script:PlatformJunk`).
const PLATFORM_JUNK: [&str; 2] = ["ConfigDumpInfo.xml", "DumpFilesIndex.txt"];

/// Тексти з ресурсів платформи про монопольне захоплення ІБ (`$script:InfobaseBusyPatterns`), без регістру.
const BUSY_PATTERNS: [&str; 10] = [
    "Ошибка блокировки информационной базы для конфигурирования",
    "уже открыта Конфигуратором",
    "Не удалось монопольно заблокировать информационную базу",
    "Помилка блокування інформаційної бази для конфігурування",
    "вже відкрита Конфігуратором",
    "Не вдалося монопольно заблокувати інформаційну базу",
    "Error locking infobase for configuration",
    "already opened by Designer",
    "Failed to lock the infobase exclusively",
    "Cannot lock the infobase exclusively",
];

/// Збій вивантаження ПІСЛЯ успішного UpdateCfg — розпізнаваний (`KitDumpFailure`): текст для людини будує викликач.
#[derive(Debug)]
pub enum CheckoutError {
    DumpFailed {
        version: u64,
        platform_path: String,
        output: String,
    },
    Other(String),
}

impl From<String> for CheckoutError {
    fn from(m: String) -> Self {
        CheckoutError::Other(m)
    }
}

/// База й користувач, під якими працює Конфігуратор.
pub struct Designer<'a> {
    pub v8_path: &'a Path,
    pub ib_switch: &'a str,
    pub user: &'a str,
    pub password: &'a str,
}

/// Сховище конфігурації для аргументів `/ConfigurationRepository*`.
pub struct Repository<'a> {
    pub path: &'a str,
    pub user: &'a str,
    pub password: &'a str,
}

/// Джерело, для якого читається сховище: розширення — з `-Extension`, конфігурація — без.
pub struct Target<'a> {
    pub key: &'a str,
    pub workspace: &'a str,
    pub is_extension: bool,
}

struct Outcome {
    exit_code: i32,
    output: String,
}

static LOG_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Єдиний `Command::new` модуля: платформа за повним шляхом, аргументи — одним сирим рядком.
fn platform_command(v8_path: &Path, arg_line: &str) -> Command {
    let mut cmd = Command::new(v8_path);
    cmd.raw_arg(arg_line);
    cmd
}

fn log_path() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = LOG_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("v8-{:x}{:x}{:x}.log", std::process::id(), nanos, n))
}

/// `Assert-V8SecretQuoteFree`: платформа не приймає `"` у `/P "…"`; значення в текст не потрапляє.
fn assert_secret_quote_free(value: &str, origin: &str) -> Result<(), String> {
    if value.contains('"') {
        return Err(format!(
            "{origin} містить подвійну лапку — платформа не приймає її в /P \"…\" (і в /ConfigurationRepositoryP), а маска виводу (Hide-V8Secrets) обірвалась би на ній і показала б решту пароля. Змініть цей пароль."
        ));
    }
    Ok(())
}

/// `Assert-NoLicenseProblem`: ліцензія в виводі платформи — зупинка (регістр не важливий).
fn assert_no_license_problem(output: &str) -> Result<(), String> {
    let low = output.to_lowercase();
    if ["лиценз", "ліценз", "license", "hasp"]
        .iter()
        .any(|p| low.contains(p))
    {
        return Err(format!(
            "Платформа повідомила про проблему з ліцензією, робота зупинена:\n{output}"
        ));
    }
    Ok(())
}

/// `Assert-V8InfobaseNotBusy`: базу тримає Конфігуратор чи інший монопольний сеанс — зупинка з порадою.
fn assert_not_busy(output: &str, infobase: &str) -> Result<(), String> {
    let low = output.to_lowercase();
    if !BUSY_PATTERNS
        .iter()
        .any(|p| low.contains(&p.to_lowercase()))
    {
        return Ok(());
    }
    Err(format!(
        "База '{infobase}' зайнята — її відкрито Конфігуратором або іншим монопольним сеансом. Закрийте Конфігуратор (для серверної бази — перевірте сеанси: rac session list, якщо піднято ras) і повторіть. Файли .cfl індикатором не є — вони лишаються після закриття.\nПлатформа відповіла: {output}"
    ))
}

/// `Test-KitExtensionNotFound`: «розширення з таким іменем не знайдено» (рос./укр.), без регістру:
/// `расширени\w+ .*не найдено|розширенн\w+ .*не знайдено`.
fn extension_not_found(output: &str) -> bool {
    let low = output.to_lowercase();
    let after = |stem: &str, tail: &str| {
        low.match_indices(stem).any(|(i, _)| {
            let rest = low.get(i + stem.len()..).unwrap_or("");
            let word_end = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            if word_end == 0 {
                return false;
            }
            let Some(after_word) = rest.get(word_end..).and_then(|r| r.strip_prefix(' ')) else {
                return false;
            };
            // `.` не бере перенос рядка: хвіст має лежати в тому самому рядку.
            after_word.split('\n').next().unwrap_or("").contains(tail)
        })
    };
    after("расширени", "не найдено") || after("розширенн", "не знайдено")
}

/// `Invoke-V8Designer`: один запуск Конфігуратора. Помилка — лише збій запуску, пароль із лапкою чи ліцензія;
/// ненульовий код виходу — відповідь, а не помилка.
fn run_designer(d: &Designer, args: &[String]) -> Result<Outcome, String> {
    assert_secret_quote_free(d.password, "Пароль бази агента")?;
    let log = log_path();
    let mut parts: Vec<String> = vec!["DESIGNER".to_string(), d.ib_switch.to_string()];
    if !d.user.is_empty() {
        parts.push(format!("/N \"{}\"", d.user));
    }
    if !d.password.is_empty() {
        parts.push(format!("/P \"{}\"", d.password));
    }
    parts.push("/DisableStartupDialogs".to_string());
    parts.extend(args.iter().cloned());
    parts.push(format!("/Out \"{}\"", log.display()));
    let line = parts.join(" ");

    let status = platform_command(d.v8_path, &line)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| {
            format!(
                "Платформа {} ({EXE_NAME}) не запустилась: {e}",
                d.v8_path.display()
            )
        })?;
    let output = match fs::read(&log) {
        Ok(bytes) => {
            let _ = fs::remove_file(&log);
            let text = String::from_utf8_lossy(&bytes);
            text.trim_start_matches('\u{feff}').trim().to_string()
        }
        Err(_) => String::new(),
    };
    assert_no_license_problem(&output)?;
    Ok(Outcome {
        exit_code: status.code().unwrap_or(-1),
        output,
    })
}

fn repository_args(r: &Repository) -> Vec<String> {
    vec![
        format!("/ConfigurationRepositoryF \"{}\"", r.path),
        format!("/ConfigurationRepositoryN \"{}\"", r.user),
        format!("/ConfigurationRepositoryP \"{}\"", r.password),
    ]
}

fn extension_arg(t: &Target) -> String {
    if t.is_extension {
        format!(" -Extension {}", t.key)
    } else {
        String::new()
    }
}

/// `Invoke-KitStorageUpdate`: `UpdateCfg -v N [-Extension] -force` у базі агента.
fn update_cfg(
    d: &Designer,
    repo: &Repository,
    target: &Target,
    version: u64,
) -> Result<(), String> {
    let mut args = repository_args(repo);
    args.push(format!(
        "/ConfigurationRepositoryUpdateCfg -v {version}{} -force",
        extension_arg(target)
    ));
    let upd = run_designer(d, &args)?;
    if upd.exit_code == 0 {
        return Ok(());
    }
    assert_not_busy(&upd.output, "агента")?;
    if target.is_extension && extension_not_found(&upd.output) {
        let push = unica_step::push_step(target.key);
        return Err(format!(
            "У базі агента немає розширення '{}' — дерево розширення ще не завантажене в базу. Спершу (воркспейс '{}'): {push}, потім той самий виклик з \"dryRun\":false; тоді повторіть.\nПлатформа відповіла: {}",
            target.key, target.workspace, upd.output
        ));
    }
    Err(format!(
        "Оновлення до версії {version} не вдалося: {}",
        upd.output
    ))
}

/// Корінь платформ за умовчанням (`$script:DefaultPlatformRoots.x64`).
const DEFAULT_ROOT: &str = "C:\\Program Files\\1cv8";

/// `Get-V8Path` без `-Version`: `<корінь>\8.3.27.1644\bin\1cv8.exe`, інакше найвища за ім'ям тека `8.3.27.*` з
/// виконуваним файлом. Корінь `None` — типовий `C:\Program Files\1cv8`. Лише читання файлової системи: запуск — вище.
pub fn find_platform(root: Option<&Path>) -> Result<PathBuf, String> {
    const DEFAULT_VERSION: &str = "8.3.27.1644";
    let root = root.map_or_else(|| PathBuf::from(DEFAULT_ROOT), Path::to_path_buf);
    let tail = format!("bin\\{EXE_NAME}");
    let candidate = root.join(DEFAULT_VERSION).join(&tail);
    if candidate.exists() {
        return Ok(candidate);
    }
    if root.exists() {
        let mut names: Vec<String> = fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|n| n.starts_with("8.3.27."))
            .collect();
        names.sort_by(|a, b| b.cmp(a));
        if let Some(found) = names
            .iter()
            .map(|n| root.join(n).join(&tail))
            .find(|p| p.exists())
        {
            return Ok(found);
        }
    }
    Err(format!(
        "Платформу 1С гілки 8.3.27.x не знайдено. Очікувався {}",
        candidate.display()
    ))
}

/// Кількість файлів під текою (`Get-ChildItem -Recurse -File`: приховані й системні не рахуються).
fn count_files(dir: &Path) -> Result<usize, String> {
    let err = |e: std::io::Error| format!("'{}': {e}", dir.display());
    let mut n = 0;
    for entry in fs::read_dir(dir).map_err(err)? {
        let entry = entry.map_err(err)?;
        let meta = fs::symlink_metadata(entry.path()).map_err(err)?;
        if meta.file_attributes() & 0x6 != 0 {
            continue;
        }
        if meta.is_dir() {
            n += count_files(&entry.path())?;
        } else {
            n += 1;
        }
    }
    Ok(n)
}

/// `dump`: `DumpConfigToFiles` у базі з `d` в ПОРОЖНЮ теку `dir` (розширення — з `-Extension`). Службових файлів
/// платформи не прибирає (як PowerShell-версія). Ненульовий код — зупинка (зайнята база — з порадою); успіх —
/// кількість файлів у теці.
pub fn dump_config(
    d: &Designer,
    target: &Target,
    dir: &Path,
    infobase_name: &str,
) -> Result<usize, String> {
    let r = run_designer(
        d,
        &[format!(
            "/DumpConfigToFiles \"{}\"{}",
            dir.display(),
            extension_arg(target)
        )],
    )?;
    if r.exit_code != 0 {
        assert_not_busy(&r.output, infobase_name)?;
        return Err(format!(
            "Вивантаження {} не вдалося: {}",
            target.key, r.output
        ));
    }
    count_files(dir)
}

/// `Invoke-KitStorageCheckout`: версія сховища → порожня тека `target_dir`: UpdateCfg, DumpConfigToFiles, без
/// службових файлів платформи. Повертає кількість файлів у дампі.
#[allow(clippy::too_many_arguments)]
pub fn checkout_version(
    d: &Designer,
    repo: &Repository,
    target: &Target,
    version: u64,
    target_dir: &Path,
    must_be_under: &Path,
    repo_root: &Path,
) -> Result<usize, CheckoutError> {
    update_cfg(d, repo, target, version)?;

    // /DumpConfigToFiles не видаляє зниклих об'єктів — тека завжди порожня перед дампом.
    assert_build_path(
        target_dir,
        must_be_under,
        repo_root,
        &format!("тека дампу версії {version}"),
    )?;
    remove_directory(target_dir)?;
    fs::create_dir_all(target_dir).map_err(|e| format!("'{}': {e}", target_dir.display()))?;

    let dump = run_designer(
        d,
        &[format!(
            "/DumpConfigToFiles \"{}\"{}",
            target_dir.display(),
            extension_arg(target)
        )],
    )?;
    if dump.exit_code != 0 {
        assert_not_busy(&dump.output, "агента")?;
        return Err(CheckoutError::DumpFailed {
            version,
            platform_path: d.v8_path.display().to_string(),
            output: dump.output,
        });
    }
    for junk in PLATFORM_JUNK {
        let _ = fs::remove_file(target_dir.join(junk));
    }
    Ok(count_files(target_dir)?)
}

/// Корені платформ (`$script:DefaultPlatformRoots`): x64 і x86. Явні корені — параметри `-PlatformRoot` і
/// `-PlatformRootX86` команди (ADR-0014 п. 3: шов тестів — параметр, не змінна оточення).
#[derive(Debug, Clone)]
pub struct Roots {
    pub x64: PathBuf,
    pub x86: PathBuf,
}

impl Roots {
    pub fn new(x64: Option<PathBuf>, x86: Option<PathBuf>) -> Roots {
        Roots {
            x64: x64.unwrap_or_else(|| PathBuf::from(DEFAULT_ROOT)),
            x86: x86.unwrap_or_else(|| PathBuf::from("C:\\Program Files (x86)\\1cv8")),
        }
    }
}

/// Встановлена платформа (`Get-KitInstalledPlatforms`): версія, розрядність, шлях до `1cv8.exe`.
#[derive(Debug, Clone)]
pub struct Installed {
    pub version: String,
    pub arch: &'static str,
    pub path: PathBuf,
}

fn is_version_name(name: &str) -> bool {
    let parts: Vec<&str> = name.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

fn version_key(v: &str) -> Vec<u64> {
    v.split('.')
        .map(|p| p.parse::<u64>().unwrap_or(u64::MAX))
        .collect()
}

/// `Get-KitInstalledPlatforms`: теки-версії під x64- і x86-коренем з наявним `bin\1cv8.exe`; найвища версія першою,
/// за рівної версії x64 перед x86. Корінь, якого немає, пропускається.
pub fn installed_platforms(roots: &Roots) -> Vec<Installed> {
    let mut found: Vec<Installed> = Vec::new();
    for (arch, root) in [("x64", &roots.x64), ("x86", &roots.x86)] {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !entry.path().is_dir() || !is_version_name(&name) {
                continue;
            }
            let exe = entry.path().join("bin").join(EXE_NAME);
            if exe.is_file() {
                found.push(Installed {
                    version: name,
                    arch,
                    path: exe,
                });
            }
        }
    }
    found.sort_by(|a, b| {
        version_key(&b.version)
            .cmp(&version_key(&a.version))
            .then(a.arch.cmp(b.arch))
    });
    found
}

/// `Get-V8Path -Version`: точний збіг версії в будь-якому корені, x64 першим.
pub fn platform_for_version(roots: &Roots, version: &str) -> Result<PathBuf, String> {
    let installed = installed_platforms(roots);
    if let Some(p) = installed.iter().find(|p| p.version == version) {
        return Ok(p.path.clone());
    }
    let have: Vec<String> = installed
        .iter()
        .map(|p| format!("{} ({})", p.version, p.arch))
        .collect();
    Err(format!(
        "Платформи {version} в оточенні немає. Встановлено: {}.",
        if have.is_empty() {
            "жодної".to_string()
        } else {
            have.join(", ")
        }
    ))
}

/// `Get-StorageVersions`, платформний крок: звіт сховища в MXL-файл `report_path` (його читає `storage_report`).
/// Помилка — відмова автентифікації у сховищі чи будь-який інший збій побудови звіту.
pub fn storage_report(
    d: &Designer,
    repo: &Repository,
    target: &Target,
    report_path: &Path,
) -> Result<(), String> {
    if let Some(parent) = report_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("'{}': {e}", parent.display()))?;
    }
    if report_path.exists() {
        let _ = fs::remove_file(report_path);
    }
    // -IncludeCommentLinesWithDoubleSlash: без ключа звіт сам трактує «//» у коментарі версії як межу коментаря.
    let mut args = repository_args(repo);
    args.push(format!(
        "/ConfigurationRepositoryReport \"{}\" -NBegin 1 -IncludeCommentLinesWithDoubleSlash{}",
        report_path.display(),
        extension_arg(target)
    ));
    let r = run_designer(d, &args)?;
    if r.exit_code != 0 || !report_path.exists() {
        if r.output.contains("Ошибка аутентификации в хранилище") {
            return Err(format!(
                "Сховище {} відхилило користувача '{}'. Заведіть у сховищі користувача gitbot (читання, порожній пароль) або вкажіть наявного через storage.user у маніфесті; пароль — лише в v8storagekit.local.yaml (storages.<ключ>.password)",
                repo.path, repo.user
            ));
        }
        return Err(format!(
            "Не вдалося побудувати звіт сховища {} : {}",
            repo.path, r.output
        ));
    }
    Ok(())
}

/// `New-V8FileInfobase -NoReplace`: створити порожню файлову базу за шляхом, якого ще немає. Kit базу агента не
/// видаляє й не перезаписує ніколи: будь-який наявний шлях — зупинка, а не стирання. Перевірка межі — до всього;
/// сама тека створюється без «створити, якщо немає» (`create_dir`), тож тека, що з'явилась між перевіркою й
/// створенням, дає відмову. Платформу кличе лише цей модуль; пароля тут немає (порожня база без користувачів).
pub fn create_file_infobase(
    path: &Path,
    must_be_under: &Path,
    repo_root: &Path,
    owned_root: Option<&Path>,
    v8_path: &Path,
) -> Result<(), String> {
    crate::path_safety::assert_safe_work_path(
        path,
        must_be_under,
        repo_root,
        owned_root,
        "Path інфобази",
    )?;
    if path.exists() {
        return Err(format!(
            "Шлях бази '{}' уже існує — із -NoReplace kit його не стирає й нічого не створює. Прибирає наявне людина.",
            path.display()
        ));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    fs::create_dir(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let log = path.join("create.log");
    let line = format!(
        "CREATEINFOBASE File=\"{}\"; /DisableStartupDialogs /Out \"{}\"",
        path.display(),
        log.display()
    );
    let status = platform_command(v8_path, &line)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| {
            format!(
                "Платформа {} ({EXE_NAME}) не запустилась: {e}",
                v8_path.display()
            )
        })?;
    let output = match fs::read(&log) {
        Ok(bytes) => {
            let _ = fs::remove_file(&log);
            String::from_utf8_lossy(&bytes)
                .trim_start_matches('\u{feff}')
                .trim()
                .to_string()
        }
        Err(_) => String::new(),
    };
    assert_no_license_problem(&output)?;
    if status.code() != Some(0) {
        return Err(format!(
            "Не вдалося створити файлову ІБ у {} : {output}",
            path.display()
        ));
    }
    Ok(())
}

/// `New-V8FileInfobase` (без `-NoReplace`): файлова ІБ за `path`, наявна тека спершу стирається. Межа — `must_be_under`.
pub fn create_file_infobase_replacing(
    v8_path: &Path,
    path: &Path,
    must_be_under: &Path,
    repo_root: &Path,
    owned_root: Option<&Path>,
) -> Result<(), String> {
    assert_safe_work_path(path, must_be_under, repo_root, owned_root, "Path інфобази")?;
    remove_directory(path)?;
    fs::create_dir_all(path).map_err(|e| format!("'{}': {e}", path.display()))?;
    let log = path.join("create.log");
    let line = format!(
        "CREATEINFOBASE File=\"{}\"; /DisableStartupDialogs /Out \"{}\"",
        path.display(),
        log.display()
    );
    let status = platform_command(v8_path, &line)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| {
            format!(
                "Платформа {} ({EXE_NAME}) не запустилась: {e}",
                v8_path.display()
            )
        })?;
    let msg = match fs::read(&log) {
        Ok(bytes) => {
            let _ = fs::remove_file(&log);
            String::from_utf8_lossy(&bytes)
                .trim_start_matches('\u{feff}')
                .trim()
                .to_string()
        }
        Err(_) => String::new(),
    };
    assert_no_license_problem(&msg)?;
    if status.code() != Some(0) {
        return Err(format!(
            "Не вдалося створити файлову ІБ у {} : {msg}",
            path.display()
        ));
    }
    Ok(())
}

/// `New-ExtensionInfobase`: тимчасова файлова ІБ зі стабом розширення під іменем джерела. Повертає перемикач `/F "…"`.
pub fn create_extension_infobase(
    v8_path: &Path,
    ib_path: &Path,
    extension: &str,
    stub_path: &Path,
    must_be_under: &Path,
    repo_root: &Path,
    owned_root: Option<&Path>,
) -> Result<String, String> {
    create_file_infobase_replacing(v8_path, ib_path, must_be_under, repo_root, owned_root)?;
    let switch = format!("/F \"{}\"", ib_path.display());
    let stub = fs::canonicalize(stub_path)
        .map(|p| {
            let s = p.display().to_string();
            s.strip_prefix("\\\\?\\").unwrap_or(&s).to_string()
        })
        .map_err(|e| format!("'{}': {e}", stub_path.display()))?;
    let d = Designer {
        v8_path,
        ib_switch: &switch,
        user: "",
        password: "",
    };
    let r = run_designer(
        &d,
        &[format!(
            "/LoadConfigFromFiles \"{stub}\" -Extension {extension}"
        )],
    )?;
    if r.exit_code != 0 {
        return Err(format!(
            "Не вдалося створити розширення {extension} у тимчасовій ІБ: {}",
            r.output
        ));
    }
    Ok(switch)
}

/// Перелік платформ, потрібний лише для `-DumpPlatform`: без нього перелік не питається взагалі.
pub fn installed_for_dump(roots: &Roots, dump_platform: Option<&str>) -> Option<Vec<Installed>> {
    dump_platform.map(|_| installed_platforms(roots))
}

/// Шлях обраної платформи — лише з `-DumpPlatform` і лише з `-Apply`: у прев'ю обрана платформа не потрібна й не
/// шукається (відсутня платформа в прев'ю не зупиняє).
pub fn alt_platform_path(
    roots: &Roots,
    dump_platform: Option<&str>,
    apply: bool,
) -> Result<Option<PathBuf>, String> {
    match (dump_platform, apply) {
        (Some(v), true) => platform_for_version(roots, v).map(Some),
        _ => Ok(None),
    }
}

/// `Test-KitExtensionNotFound` для викликачів поза модулем.
pub fn is_extension_not_found(output: &str) -> bool {
    extension_not_found(output)
}

/// `Invoke-KitStorageCheckoutViaPlatform`: основна платформа робить UpdateCfg і `/DumpCfg` у базі агента, обрана —
/// `/LoadCfg` того `.cf` у власну тимчасову ІБ `<work_dir>\alt-ib` і `/DumpConfigToFiles`. Лише CONFIGURATION.
/// Обрана платформа не торкається ні бази агента, ні аргументів сховища.
#[allow(clippy::too_many_arguments)]
pub fn checkout_version_via_platform(
    d: &Designer,
    repo: &Repository,
    target: &Target,
    version: u64,
    target_dir: &Path,
    must_be_under: &Path,
    work_dir: &Path,
    alt_v8_path: &Path,
    repo_root: &Path,
) -> Result<usize, String> {
    if target.is_extension {
        return Err(format!(
            "Вивантаження іншою платформою для EXTENSION не підтримується в 1.3.1 (джерело '{}').",
            target.key
        ));
    }
    update_cfg(d, repo, target, version)?;

    let cf = work_dir.join(format!("v{version}.cf"));
    assert_build_path(
        &cf,
        work_dir,
        repo_root,
        &format!("файл .cf версії {version}"),
    )?;
    fs::create_dir_all(work_dir).map_err(|e| format!("'{}': {e}", work_dir.display()))?;
    if cf.exists() {
        fs::remove_file(&cf).map_err(|e| format!("'{}': {e}", cf.display()))?;
    }
    let main_path = d.v8_path.display().to_string();
    let dump_cf = run_designer(d, &[format!("/DumpCfg \"{}\"", cf.display())])?;
    if dump_cf.exit_code != 0 {
        assert_not_busy(&dump_cf.output, "агента")?;
        return Err(format!(
            "Крок DumpCfg основної платформи ({main_path}) для версії {version} не вдався: {}",
            dump_cf.output
        ));
    }
    if !cf.is_file() {
        return Err(format!(
            "Крок DumpCfg основної платформи ({main_path}) для версії {version} не створив файл {}, хоча повернув код 0: {}",
            cf.display(),
            dump_cf.output
        ));
    }

    let alt_ib = work_dir.join("alt-ib");
    assert_build_path(
        &alt_ib,
        work_dir,
        repo_root,
        "тимчасова ІБ обраної платформи",
    )?;
    let build = repo_root.join("build");
    create_file_infobase_replacing(alt_v8_path, &alt_ib, work_dir, repo_root, Some(&build))?;
    let alt_switch = format!("/F \"{}\"", alt_ib.display());
    let alt = Designer {
        v8_path: alt_v8_path,
        ib_switch: &alt_switch,
        user: "",
        password: "",
    };
    let alt_name = alt_v8_path.display().to_string();
    let load = run_designer(&alt, &[format!("/LoadCfg \"{}\"", cf.display())])?;
    if load.exit_code != 0 {
        return Err(format!(
            "Крок LoadCfg платформи {alt_name} для версії {version} не вдався: {}",
            load.output
        ));
    }

    assert_build_path(
        target_dir,
        must_be_under,
        repo_root,
        &format!("тека дампу версії {version}"),
    )?;
    remove_directory(target_dir)?;
    fs::create_dir_all(target_dir).map_err(|e| format!("'{}': {e}", target_dir.display()))?;
    let dump = run_designer(
        &alt,
        &[format!("/DumpConfigToFiles \"{}\"", target_dir.display())],
    )?;
    if dump.exit_code != 0 {
        return Err(format!(
            "Крок DumpConfigToFiles платформи {alt_name} для версії {version} не вдався: {}",
            dump.output
        ));
    }
    for junk in PLATFORM_JUNK {
        let _ = fs::remove_file(target_dir.join(junk));
    }

    // Проміжні .cf і тимчасова ІБ своє відслужили; прибирання непринципове — лише попередження (шлях alt-ib
    // перевірено вище в цій же функції).
    if let Err(e) = fs::remove_file(&cf) {
        eprintln!(
            "ПОПЕРЕДЖЕННЯ: Не вдалося прибрати {} після вивантаження версії {version} (прибере наступний прогін): {e}",
            cf.display()
        );
    }
    if let Err(e) = remove_directory(&alt_ib) {
        eprintln!(
            "ПОПЕРЕДЖЕННЯ: Не вдалося прибрати {} після вивантаження версії {version} (прибере наступний прогін): {e}",
            alt_ib.display()
        );
    }
    count_files(target_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Перелік платформ і шлях обраної платформи не питаються, поки їх не просили (шпигуни `Get-KitInstalledPlatforms`
    // і `Get-V8Path` з Pester-версії).
    #[test]
    fn platforms_are_not_consulted_without_dump_platform() {
        let dir = std::env::temp_dir().join(format!("kit-sync-roots-{}", std::process::id()));
        let bin = dir.join("8.3.25.1445").join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join(EXE_NAME), b"").unwrap();
        let roots = Roots::new(Some(dir.clone()), Some(dir.join("немає-x86")));
        assert!(installed_for_dump(&roots, None).is_none());
        assert_eq!(
            installed_for_dump(&roots, Some("8.3.25.1445"))
                .unwrap()
                .len(),
            1
        );
        // Без -Apply обрана платформа не шукається: відсутня платформа в прев'ю не зупиняє.
        assert!(
            alt_platform_path(&roots, Some("8.9.9.9"), false)
                .unwrap()
                .is_none()
        );
        assert!(alt_platform_path(&roots, None, true).unwrap().is_none());
        let e = alt_platform_path(&roots, Some("8.9.9.9"), true).unwrap_err();
        assert!(e.starts_with("Платформи 8.9.9.9 в оточенні немає."), "{e}");
        let found = alt_platform_path(&roots, Some("8.3.25.1445"), true).unwrap();
        assert!(found.unwrap().ends_with(Path::new("bin").join(EXE_NAME)));
    }

    #[test]
    fn license_words_stop_in_any_language_and_case() {
        for text in [
            "Не удалось получить лицензию",
            "Не вдалося отримати ліцензію",
            "License not found",
            "Ошибка: HASP-ключ не найден",
            "ЛИЦЕНЗИЯ",
            "hasp",
        ] {
            let e = assert_no_license_problem(text).unwrap_err();
            assert!(e.contains("ліцензією") && e.contains(text), "{text}: {e}");
        }
        for text in ["Конфигурация обновлена успешно", ""] {
            assert!(assert_no_license_problem(text).is_ok(), "{text}");
        }
    }

    #[test]
    fn every_busy_pattern_stops_and_clean_text_passes() {
        for p in BUSY_PATTERNS {
            for text in [
                p.to_string(),
                p.to_uppercase(),
                format!("перед. {p}. після"),
            ] {
                let e = assert_not_busy(&text, "devBase").unwrap_err();
                assert!(e.starts_with("База 'devBase' зайнята"), "{p}: {e}");
                assert!(e.ends_with(&format!("Платформа відповіла: {text}")), "{p}");
            }
        }
        for text in ["Неверные или отсутствующие параметры соединения", ""]
        {
            assert!(assert_not_busy(text, "devBase").is_ok(), "{text}");
        }
    }

    #[test]
    fn quote_in_a_secret_stops_without_echoing_it() {
        let e = assert_secret_quote_free("pa\"ss", "Пароль бази агента").unwrap_err();
        assert!(e.starts_with("Пароль бази агента містить подвійну лапку"));
        assert!(!e.contains("pa\"ss") && !e.contains("pa"));
        assert!(assert_secret_quote_free("pass", "x").is_ok());
        assert!(assert_secret_quote_free("", "x").is_ok());
    }

    #[test]
    fn missing_extension_is_recognised_in_both_languages_on_one_line_only() {
        for yes in [
            "Расширение конфигурации с указанным именем не найдено",
            "Не вдалося побудувати звіт сховища R:/x :Расширение конфигурации ExtA не найдено",
            "Розширення конфігурації з вказаним ім'ям не знайдено",
            "РАСШИРЕНИЕ КОНФИГУРАЦИИ НЕ НАЙДЕНО",
        ] {
            assert!(extension_not_found(yes), "{yes}");
        }
        for no in [
            "Ошибка аутентификации в хранилище конфигурации",
            "Информационная база используется другим пользователем",
            "Расширение конфигурации\nне найдено",
            "Розширення\nконфігурації не знайдено",
            "",
        ] {
            assert!(!extension_not_found(no), "{no}");
        }
    }
}
