// Спільні для команд kit операції над зовнішніми процесами: пошук програми й убивство дерева процесів.
// Одне місце на все, щоб `pwsh` (передача диспетчеру) і `gh` (session-board) шукались однаково, а
// стеля часу вбивала нащадків так само (ADR-0014; запобіжник git знає тут `&taskkill`); `kill_tree` кличе й хук старту.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

/// Пошук програми так, як її шукає оболонка Windows: теки `PATH` по черзі, у кожній — розширення з
/// `PATHEXT`. Одна функція для всіх зовнішніх програм; швів через змінні оточення немає.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    for dir in std::env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for ext in exts.split(';').filter(|e| !e.is_empty()) {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

unsafe extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    fn GetWindowsDirectoryW(buffer: *mut u16, size: u32) -> u32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
    fn GetProcessTimes(
        process: *mut core::ffi::c_void,
        creation: *mut u64,
        exit: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
    fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
}

/// Час створення живого процесу `pid` — `FILETIME` (100 нс від 1601-01-01 UTC), як `Process.StartTime.ToFileTimeUtc()`.
/// `None` — процесу немає (чи його не відкрито): замок `codex-audit` мертвого власника не тримає.
pub fn process_start_time(pid: u32) -> Option<u64> {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    // SAFETY: хендл відкрито й закрито тут; чотири вихідні покажчики — на локальні змінні.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let (mut c, mut e, mut k, mut u) = (0u64, 0u64, 0u64, 0u64);
        let ok = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u);
        CloseHandle(h);
        (ok != 0).then_some(c)
    }
}

/// Тека з системного виклику `GetSystemDirectoryW`/`GetWindowsDirectoryW`; збій — `None`. Виклик повертає
/// довжину без нуля, коли буфера досить, і потрібний розмір з нулем, коли ні.
fn windows_dir(call: unsafe extern "system" fn(*mut u16, u32) -> u32) -> Option<PathBuf> {
    let mut buf = vec![0u16; 260];
    for _ in 0..2 {
        let size = u32::try_from(buf.len()).ok()?;
        // SAFETY: буфер належить нам і має рівно `size` елементів u16.
        let n = usize::try_from(unsafe { call(buf.as_mut_ptr(), size) }).ok()?;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            buf.truncate(n);
            return Some(PathBuf::from(OsString::from_wide(&buf)));
        }
        buf.resize(n, 0);
    }
    None
}

/// Убиває дерево процесів дочірнього (`taskkill /T /F`; session-check запускає git і раннер, gh — git і
/// браузер), потім — сам процес на випадок, коли taskkill не спрацював, і чекає його завершення.
///
/// Шлях `taskkill.exe` — із системної теки за `GetSystemDirectoryW` (збій — `C:\Windows\System32`), не зі змінної
/// оточення: підставний `SystemRoot` процесу kit інакше запускав би чужий `taskkill.exe`. Самому `taskkill`
/// змінна `SystemRoot` задається явно з `GetWindowsDirectoryW` (збій — `C:\Windows`): успадкована підставна могла б зламати його запуск.
pub fn kill_tree(child: &mut Child) {
    let system =
        windows_dir(GetSystemDirectoryW).unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32"));
    let taskkill = system.join("taskkill.exe");
    let mut cmd = Command::new(&taskkill);
    let windows = windows_dir(GetWindowsDirectoryW).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let _ = cmd
        .env("SystemRoot", windows)
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

/// Непорожні рядки виводу `<exe> <args>` (stdout, а коли його немає — stderr), без країв: версії зовнішніх
/// інструментів (`gh --version`, `node --version`, `pwsh`) для `kit env`. Помилка запуску — текст помилки.
pub fn output_lines(exe: &std::path::Path, args: &[&str]) -> Result<Vec<String>, String> {
    let out = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let lines = |bytes: &[u8]| -> Vec<String> {
        String::from_utf8_lossy(bytes)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    };
    let from_out = lines(&out.stdout);
    Ok(if from_out.is_empty() {
        lines(&out.stderr)
    } else {
        from_out
    })
}
