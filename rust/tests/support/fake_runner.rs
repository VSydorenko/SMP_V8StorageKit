// Фальшивий раннер і argv-луна для тестів модуля `runner` (rust/tests/runner_core.rs). Справжній PE, а не
// `.cmd`: для пакетних файлів `std::process::Command` лапкує за правилами cmd.exe, і тест лапкування
// виміряв би не те. argv розбирається через `std::env::args_os` свідомо: справжній раннер — Rust-бінарник,
// тож розбирає так само. Ціль у `bin/` не потрапляє: `tools/build-kit-exe.ps1` збирає лише `--bin kit`.
//
// Режим — перший аргумент, що не є `--config <шлях>` і не `--json-message`; `--version` — як раннер:
// `v8-runner <версія>`, версія з `version.txt` поруч із exe (інакше 0.18.1).
//  echo      — друкує `{"argv":[аргументи після режиму]}`, без конверта;
//  envelope  — конверт ok:true з data.argv (усі аргументи після імені програми) і data.cwd;
//  fail      — конверт ok:false з error, код виходу 2;
//  notjson   — не JSON; noook — JSON без ok;
//  big       — по 2 МіБ у stdout і stderr (дедлок на непрочитаному каналі), код 0;
//  sleep     — спить 60 с;
//  partial   — друкує рядок у stdout і stderr, потім спить 60 с (вивід, що встиг прийти);
//  grandchild — запускає онука (режим hold), що успадковує канали, друкує `pid:<PID онука>` і виходить;
//  hold      — спить 10 с;
//  tail <файл> [<мс>] — запускає онука (режим tailwait), що успадковує канали, друкує `head` і виходить; без
//              `<мс>` — одразу, з `<мс>` — коли з'явиться сигнальний файл (не довше 30 с);
//  tailwait <файл> [<мс>] — чекає появи сигнального файла (не довше 30 с), спить `<мс>` (типово 0), друкує `tail`;
//  code7     — код виходу 7.
//
// Копія під ім'ям `taskkill.exe` (будь-який регістр) режиму не розбирає: пише маркер `taskkill-ran.txt` поруч із
// exe і виходить з кодом 0 — підставний `taskkill` у підставному `SystemRoot` (тест `kill_tree`).
//
// `--version` спить N с, коли поруч з exe є файл `version-sleep.txt` з числом N (порожній — 60): стеля
// `runner::version`. Файл `version-grandchild.txt` (будь-який вміст) додає до цього сну онука, що тримає канали
// (див. код); pid онука — `grandchild-pid.txt`.

use std::io::Write;

/// Чекає появи сигнального файла не довше 30 с.
fn wait_for(signal: &std::path::Path) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !signal.exists() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn json_array(items: &[String]) -> String {
    serde_json::to_string(items).unwrap()
}

fn main() {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let exe = std::env::current_exe().unwrap();
    if exe
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("taskkill.exe"))
    {
        std::fs::write(exe.with_file_name("taskkill-ran.txt"), args.join(" ")).unwrap();
        return;
    }
    if args.first().map(String::as_str) == Some("--version") {
        let exe = std::env::current_exe().unwrap();
        // Файл `version-grandchild.txt` поруч з exe: до сну `--version` породжує онука (режим hold), що успадковує
        // канали stdout/stderr і переживає батька; його pid — у `grandchild-pid.txt` поруч (не в stdout: вивід
        // `--version` розбирає `runner::version`). Для тестів хука: онук, що тримає вивід, не має підвісити хук.
        if exe.with_file_name("version-grandchild.txt").exists() {
            #[allow(clippy::zombie_processes)] // онук навмисно переживає батька
            let child = std::process::Command::new(&exe)
                .arg("hold")
                .spawn()
                .unwrap();
            std::fs::write(
                exe.with_file_name("grandchild-pid.txt"),
                child.id().to_string(),
            )
            .unwrap();
        }
        // Файл `version-sleep.txt` поруч з exe: `--version` спить стільки секунд, скільки в файлі (порожній чи
        // не число — 60), потім відповідає як зазвичай.
        if let Ok(text) = std::fs::read_to_string(exe.with_file_name("version-sleep.txt")) {
            let secs = text.trim().parse::<u64>().unwrap_or(60);
            std::thread::sleep(std::time::Duration::from_secs(secs));
        }
        let version = std::fs::read_to_string(exe.with_file_name("version.txt"))
            .unwrap_or_else(|_| "0.18.1".to_string());
        println!("v8-runner {}", version.trim());
        return;
    }
    let mut i = 0;
    let mut mode_at = None;
    while i < args.len() {
        match args[i].as_str() {
            "--config" => i += 2,
            "--json-message" => i += 1,
            _ => {
                mode_at = Some(i);
                break;
            }
        }
    }
    let Some(at) = mode_at else {
        std::process::exit(64)
    };
    let rest = &args[at + 1..];
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    match args[at].as_str() {
        "echo" => writeln!(out, "{{\"argv\":{}}}", json_array(rest)).unwrap(),
        "envelope" => {
            let cwd = std::env::current_dir().unwrap().display().to_string();
            let v = serde_json::json!({"ok": true, "command": "envelope", "data": {"argv": args, "cwd": cwd}, "warnings": ["w1"]});
            writeln!(out, "{v}").unwrap();
        }
        "fail" => {
            let v = serde_json::json!({"ok": false, "command": "fail", "data": {"message": "boom"},
                "error": {"code": "E42", "kind": "config", "message": "no infobase is selected"}});
            writeln!(out, "{v}").unwrap();
            drop(out);
            std::process::exit(2);
        }
        "notjson" => writeln!(out, "это не json").unwrap(),
        "noook" => writeln!(out, "{{\"data\":1}}").unwrap(),
        "big" => {
            let chunk = vec![b'x'; 1024];
            let mut err = std::io::stderr().lock();
            for _ in 0..2048 {
                out.write_all(&chunk).unwrap();
                err.write_all(&chunk).unwrap();
            }
        }
        "sleep" => std::thread::sleep(std::time::Duration::from_secs(60)),
        "partial" => {
            writeln!(out, "pre-out").unwrap();
            out.flush().unwrap();
            eprintln!("pre-err");
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
        "hold" => std::thread::sleep(std::time::Duration::from_secs(10)),
        "grandchild" => {
            #[allow(clippy::zombie_processes)] // онук навмисно переживає батька
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("hold")
                .spawn()
                .unwrap();
            writeln!(out, "pid:{}", child.id()).unwrap();
        }
        "tail" => {
            #[allow(clippy::zombie_processes)] // онук навмисно переживає батька
            let _child = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("tailwait")
                .args(rest)
                .spawn()
                .unwrap();
            if rest.len() > 1 {
                wait_for(std::path::Path::new(&rest[0]));
            }
            writeln!(out, "head").unwrap();
        }
        "tailwait" => {
            wait_for(std::path::Path::new(&rest[0]));
            let ms = rest.get(1).map_or(0, |m| m.parse::<u64>().unwrap());
            std::thread::sleep(std::time::Duration::from_millis(ms));
            writeln!(out, "tail").unwrap();
        }
        "code7" => {
            drop(out);
            std::process::exit(7);
        }
        _ => std::process::exit(64),
    }
}
