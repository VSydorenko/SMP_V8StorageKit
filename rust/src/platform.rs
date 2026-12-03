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

use crate::path_safety::{assert_build_path, remove_directory};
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
    pub repo_root: &'a str,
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
        let push = unica_step::push_step(
            &unica_step::workspace_address(target.repo_root, target.workspace),
            target.key,
        );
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

/// `Test-KitExtensionNotFound` для викликачів поза модулем.
pub fn is_extension_not_found(output: &str) -> bool {
    extension_not_found(output)
}

#[cfg(test)]
mod tests {
    use super::*;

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
