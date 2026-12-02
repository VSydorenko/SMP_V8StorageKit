// Фальшива платформа 1С для тестів контуру сховища (#54, п. 2): програма замість `1cv8.exe`. Відповідає на ті виклики
// Конфігуратора, які роблять `sync`, `verify`, `dump`, `provision`, за файлом сценарію, який кладе тест. Ціль у `bin/`
// не потрапляє: `tools/build-kit-exe.ps1` збирає лише `--bin kit`; Pester збирає її `cargo build --bin fake-1cv8`
// (фікстура `Initialize-KitFakePlatform`).
//
// Усі файли — поруч із exe (тест копіює exe у свою теку, наприклад `<TestDrive>\1cv8\8.3.27.9999\bin\1cv8.exe`):
//  scenario.json — сценарій (нема файла — порожній сценарій);
//  calls.jsonl   — журнал: на кожен виклик рядок `{"argv":[…],"op":"…"}` (замість `Should -Invoke` у тестах);
//  state.json    — пам'ять між викликами: яка версія якого сховища стоїть у базі (`UpdateCfg`, `LoadCfg`).
// Змінних оточення програма не читає.
//
// Сценарій (усі поля необов'язкові):
//  {
//    "storages":  [ { "path": "<шлях сховища як у /ConfigurationRepositoryF>",
//                     "versions": [ { "version": 1, "user": "gitbot", "date": "01.01.2026", "time": "09:00:00",
//                                     "comment": "…", "configVersion": "…", "label": "…", "labelComment": "…",
//                                     "added": [], "modified": [], "deleted": [],
//                                     "files": { "<відносний шлях>": "<вміст UTF-8>" } } ] } ],
//    "infobases": [ { "ib": "<шлях бази як у /F чи File=>", "extension": "<ім'я або порожньо>",
//                     "files": { … } } ],
//    "failures":  [ { "op": "<операція>", "version": 2, "extension": "ExtA", "storage": "<шлях>", "ib": "<шлях>",
//                     "exit": 1, "out": "<текст у /Out>" } ],
//    "hooks":     [ { "op": "<операція>", "run": ["<програма>", "<аргумент>", …] } ]
//  }
// Операції: CreateInfobase, Report, Bind, Unbind, UpdateCfg, DumpConfigToFiles, DumpCfg, LoadCfg, LoadConfigFromFiles.
// Збій спрацьовує, коли збігаються op і кожне задане поле (шляхи — без регістру й кінцевого `\`); перший збіг — його
// `exit` (типово 1) і `out`. Для DumpConfigToFiles і DumpCfg `version` — версія, що стоїть у базі (UpdateCfg). Невідома
// команда — код 64.
//
// `hooks` — дії поза платформою: після операції `op` (і після запису в журнал) фальшива платформа запускає програму
// `run` з аргументами й чекає її завершення; код і вивід програми ігноруються. Так тест робить чужу зміну (наприклад,
// коміт у git) у вікні між вивантаженням і наступним кроком команди kit. Хук спрацьовує після кожного виклику `op`.
//
// DumpConfigToFiles бере файли версії, що стоїть у базі (state.json), а для бази без версії — запис `infobases` (без
// поля `extension` — будь-яке розширення). Нічого не знайдено — збій, а не порожня тека: порожній дамп задають явним
// `"files": {}`. Кожна копія exe має власні сценарій і пам'ять: друга платформа (`-DumpPlatform`, LoadCfg →
// DumpConfigToFiles) потребує в своєму сценарії тих самих `storages`.

use serde_json::{Map, Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

fn norm(p: &str) -> String {
    p.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

fn eq_ci(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Значення після прапорця (без регістру): `/F "C:\ib"` → `C:\ib` (лапки знімає розбір argv).
fn value_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| eq_ci(a, flag))
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn has(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| eq_ci(a, flag))
}

struct Call {
    op: &'static str,
    ib: Option<String>,
    extension: String,
    storage: Option<String>,
    version: Option<i64>,
}

fn read_json(path: &Path) -> Value {
    fs::read(path)
        .ok()
        .and_then(|b| {
            let b = b.strip_prefix(b"\xEF\xBB\xBF".as_slice()).unwrap_or(&b);
            serde_json::from_slice(b).ok()
        })
        .unwrap_or_else(|| json!({}))
}

fn arr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn find_failure<'a>(scenario: &'a Value, call: &Call) -> Option<&'a Value> {
    arr(scenario, "failures").iter().find(|f| {
        if !eq_ci(text(f, "op"), call.op) {
            return false;
        }
        if let Some(v) = f.get("version").and_then(Value::as_i64)
            && call.version != Some(v)
        {
            return false;
        }
        if let Some(e) = f.get("extension").and_then(Value::as_str)
            && !eq_ci(e, &call.extension)
        {
            return false;
        }
        if let Some(s) = f.get("storage").and_then(Value::as_str)
            && call.storage.as_deref().map(norm) != Some(norm(s))
        {
            return false;
        }
        if let Some(i) = f.get("ib").and_then(Value::as_str)
            && call.ib.as_deref().map(norm) != Some(norm(i))
        {
            return false;
        }
        true
    })
}

fn find_storage<'a>(scenario: &'a Value, path: &str) -> Option<&'a Value> {
    arr(scenario, "storages")
        .iter()
        .find(|s| norm(text(s, "path")) == norm(path))
}

fn find_version(storage: &Value, version: i64) -> Option<&Value> {
    arr(storage, "versions")
        .iter()
        .find(|v| v.get("version").and_then(Value::as_i64) == Some(version))
}

fn state_key(ib: &str, extension: &str) -> String {
    format!("{}|{}", norm(ib), extension.to_lowercase())
}

/// MXL звіту сховища: лише рядки комірок `{"#","…"}` (їх і читає `Get-MxlStringCells`), лапки подвоєно.
fn report_mxl(storage: &Value) -> String {
    let mut out = String::from("\u{feff}{8,1,12,\n");
    let mut cell = |s: &str| {
        out.push_str("{\"#\",\"");
        out.push_str(&s.replace('"', "\"\""));
        out.push_str("\"}\n");
    };
    cell("Дата отчета:");
    cell("01.01.2026");
    cell("Время отчета:");
    cell("09:00:00");
    for v in arr(storage, "versions") {
        let n = v.get("version").and_then(Value::as_i64).unwrap_or(0);
        cell("Версия:");
        cell(&n.to_string());
        cell("Пользователь:");
        cell(v.get("user").and_then(Value::as_str).unwrap_or("gitbot"));
        cell("Дата создания:");
        cell(
            v.get("date")
                .and_then(Value::as_str)
                .unwrap_or("01.01.2026"),
        );
        cell("Время создания:");
        cell(v.get("time").and_then(Value::as_str).unwrap_or("09:00:00"));
        for (label, key) in [
            ("Версия конфигурации:", "configVersion"),
            ("Комментарий:", "comment"),
            ("Метка:", "label"),
            ("Комментарий метки:", "labelComment"),
        ] {
            let value = text(v, key);
            if !value.is_empty() {
                cell(label);
                cell(value);
            }
        }
        for (label, key) in [
            ("Добавлены:", "added"),
            ("Изменены:", "modified"),
            ("Удалены:", "deleted"),
        ] {
            let items = arr(v, key);
            if !items.is_empty() {
                cell(label);
                for item in items {
                    cell(item.as_str().unwrap_or(""));
                }
            }
        }
    }
    out.push_str("}\n");
    out
}

fn write_files(target: &Path, files: Option<&Map<String, Value>>) -> Result<(), String> {
    fs::create_dir_all(target).map_err(|e| format!("{}: {e}", target.display()))?;
    for (rel, content) in files.into_iter().flatten() {
        let path = target.join(rel.replace('/', "\\"));
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        fs::write(&path, content.as_str().unwrap_or("").as_bytes())
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// Результат операції: код і текст, що піде в `/Out`.
fn ok() -> (i32, String) {
    (0, String::new())
}

fn fail(text: impl Into<String>) -> (i32, String) {
    (1, text.into())
}

fn run(args: &[String], dir: &Path, scenario: &Value) -> (i32, String, &'static str) {
    let state_path = dir.join("state.json");
    let mut state = read_json(&state_path);
    if !state.is_object() {
        state = json!({});
    }
    let mode = args.first().map(|a| a.to_uppercase()).unwrap_or_default();
    let extension = value_after(args, "-Extension").unwrap_or("").to_string();
    let storage = value_after(args, "/ConfigurationRepositoryF").map(str::to_string);

    if mode == "CREATEINFOBASE" {
        let ib = args
            .iter()
            .find_map(|a| {
                let lower = a.to_lowercase();
                lower
                    .starts_with("file=")
                    .then(|| a[5..].trim_end_matches(';').trim_matches('"').to_string())
            })
            .unwrap_or_default();
        let call = Call {
            op: "CreateInfobase",
            ib: Some(ib.clone()),
            extension,
            storage,
            version: None,
        };
        if let Some(f) = find_failure(scenario, &call) {
            return failure(f, call.op);
        }
        let base = PathBuf::from(&ib);
        if let Err(e) =
            fs::create_dir_all(&base).and_then(|_| fs::write(base.join("1Cv8.1CD"), b"fake"))
        {
            return (1, format!("fake-1cv8: база {ib} не створена: {e}"), call.op);
        }
        return (0, String::new(), call.op);
    }
    if mode != "DESIGNER" {
        return (
            64,
            format!("fake-1cv8: невідомий режим '{mode}'"),
            "Unknown",
        );
    }

    let ib = value_after(args, "/F")
        .or_else(|| value_after(args, "/S"))
        .map(str::to_string);
    let mut version = value_after(args, "-v").and_then(|v| v.parse::<i64>().ok());
    let op: &'static str = if has(args, "/ConfigurationRepositoryReport") {
        "Report"
    } else if has(args, "/ConfigurationRepositoryBindCfg") {
        "Bind"
    } else if has(args, "/ConfigurationRepositoryUnbindCfg") {
        "Unbind"
    } else if has(args, "/ConfigurationRepositoryUpdateCfg") {
        "UpdateCfg"
    } else if has(args, "/DumpConfigToFiles") {
        "DumpConfigToFiles"
    } else if has(args, "/DumpCfg") {
        "DumpCfg"
    } else if has(args, "/LoadCfg") {
        "LoadCfg"
    } else if has(args, "/LoadConfigFromFiles") {
        "LoadConfigFromFiles"
    } else {
        return (
            64,
            "fake-1cv8: невідома команда Конфігуратора".to_string(),
            "Unknown",
        );
    };
    let ib_text = ib.clone().unwrap_or_default();
    let key = state_key(&ib_text, &extension);
    // Вивантаження й `.cf` не несуть `-v`: для збою за версією беремо ту, що стоїть у базі (state.json).
    if version.is_none() && matches!(op, "DumpConfigToFiles" | "DumpCfg") {
        version = state
            .get(&key)
            .and_then(|st| st.get("version"))
            .and_then(Value::as_i64);
    }
    let call = Call {
        op,
        ib: ib.clone(),
        extension: extension.clone(),
        storage: storage.clone(),
        version,
    };
    if let Some(f) = find_failure(scenario, &call) {
        return failure(f, op);
    }
    let ib = ib_text;

    let (code, out) = match op {
        "Report" => {
            let target = value_after(args, "/ConfigurationRepositoryReport").unwrap_or("");
            match storage.as_deref().and_then(|s| find_storage(scenario, s)) {
                Some(s) => match fs::write(target, report_mxl(s)) {
                    Ok(()) => ok(),
                    Err(e) => fail(format!("fake-1cv8: звіт {target} не записано: {e}")),
                },
                None => fail(format!(
                    "fake-1cv8: сховища '{}' немає в сценарії",
                    storage.unwrap_or_default()
                )),
            }
        }
        "Bind" | "Unbind" | "LoadConfigFromFiles" => ok(),
        "UpdateCfg" => {
            let s = storage.unwrap_or_default();
            let v = version.unwrap_or(-1);
            match find_storage(scenario, &s).and_then(|st| find_version(st, v)) {
                Some(_) => {
                    state[key] = json!({ "storage": s, "version": v });
                    ok()
                }
                None => fail(format!(
                    "fake-1cv8: версії {v} сховища '{s}' немає в сценарії"
                )),
            }
        }
        "DumpConfigToFiles" => {
            let target = PathBuf::from(value_after(args, "/DumpConfigToFiles").unwrap_or(""));
            let files = match state.get(&key) {
                Some(st) => find_storage(scenario, text(st, "storage"))
                    .and_then(|s| {
                        find_version(s, st.get("version").and_then(Value::as_i64).unwrap_or(-1))
                    })
                    .and_then(|v| v.get("files"))
                    .and_then(Value::as_object),
                None => arr(scenario, "infobases")
                    .iter()
                    .find(|b| {
                        norm(text(b, "ib")) == norm(&ib)
                            && b.get("extension")
                                .and_then(Value::as_str)
                                .is_none_or(|e| eq_ci(e, &extension))
                    })
                    .and_then(|b| b.get("files"))
                    .and_then(Value::as_object),
            };
            match files {
                None => fail(format!(
                    "fake-1cv8: у сценарії немає файлів вивантаження для бази '{ib}' (розширення '{extension}')"
                )),
                Some(files) => match write_files(&target, Some(files)) {
                    Ok(()) => ok(),
                    Err(e) => fail(format!("fake-1cv8: вивантаження не записано: {e}")),
                },
            }
        }
        "DumpCfg" => {
            let target = value_after(args, "/DumpCfg").unwrap_or("");
            match state.get(&key) {
                Some(st) => match fs::write(target, serde_json::to_vec(st).unwrap_or_default()) {
                    Ok(()) => ok(),
                    Err(e) => fail(format!("fake-1cv8: .cf {target} не записано: {e}")),
                },
                None => fail("fake-1cv8: у базі немає версії сховища для DumpCfg"),
            }
        }
        "LoadCfg" => {
            let source = value_after(args, "/LoadCfg").unwrap_or("");
            let loaded = read_json(Path::new(source));
            if loaded.get("storage").is_some() {
                state[key] = loaded;
                ok()
            } else {
                fail(format!("fake-1cv8: {source} — не .cf фальшивої платформи"))
            }
        }
        _ => unreachable!(),
    };
    if code == 0 {
        let _ = fs::write(
            &state_path,
            serde_json::to_vec_pretty(&state).unwrap_or_default(),
        );
    }
    (code, out, op)
}

fn failure(f: &Value, op: &'static str) -> (i32, String, &'static str) {
    let code = f.get("exit").and_then(Value::as_i64).unwrap_or(1) as i32;
    (code, text(f, "out").to_string(), op)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exe = std::env::current_exe().expect("шлях exe");
    let dir = exe.parent().expect("тека exe").to_path_buf();
    let scenario = read_json(&dir.join("scenario.json"));
    let (code, out, op) = run(&args, &dir, &scenario);
    if let Ok(mut journal) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("calls.jsonl"))
    {
        let line = json!({ "argv": args, "op": op, "exit": code });
        let _ = writeln!(journal, "{line}");
    }
    for hook in arr(&scenario, "hooks") {
        if text(hook, "op") != op {
            continue;
        }
        let argv: Vec<&str> = arr(hook, "run").iter().filter_map(Value::as_str).collect();
        if let Some((program, rest)) = argv.split_first() {
            let _ = std::process::Command::new(program).args(rest).status();
        }
    }
    if let Some(log) = value_after(&args, "/Out") {
        let _ = fs::write(log, out.as_bytes());
    } else if !out.is_empty() {
        eprintln!("{out}");
    }
    std::process::exit(code);
}
