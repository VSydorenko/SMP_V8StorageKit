// Безпечний шлях роботи (еталон — tools/lib/PathSafety.psm1, ADR-0023 п. 1): перевірка перед кожним рекурсивним
// видаленням і ЄДИНЕ місце рекурсивного видалення тек у крейті (`remove_directory`). Лексичний запобіжник
// rust/tests/git_guard.rs відхиляє `remove_dir_all` поза цим модулем.
//
// Правила `assert_safe_work_path` (паритет з `Assert-SafeWorkPath`): шлях не порожній; без сегмента `..` на сирому
// рядку (до нормалізації); нормалізований шлях — ВЛАСНЕ підтека межі (рівність з межею теж відмова); жоден наявний
// компонент від кореня репозиторію (для шляху в репо) чи від межі (поза репо) до самого шляху не є посиланням
// (reparse point), крім кореня власності, який викликач називає явно. Помилка читання атрибута наявного
// компонента — відмова, а не «посилання немає».

use crate::case_guard::fold;
use std::fs;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

const REPARSE_POINT: u32 = 0x400;
const READONLY: u32 = 0x1;
const SEPARATORS: [char; 2] = ['\\', '/'];

/// Повний шлях без розкриття посилань (`GetFullPath`): `std::path::absolute`, без кінцевих роздільників.
fn full_path(path: &Path, description: &str) -> Result<String, String> {
    let abs = std::path::absolute(path).map_err(|e| {
        format!(
            "{description} ('{}') не перетворюється на повний шлях ({e}) — відмовляюсь видаляти чи створювати за таким шляхом.",
            path.display()
        )
    })?;
    Ok(abs
        .to_string_lossy()
        .trim_end_matches(SEPARATORS)
        .to_string())
}

/// `StartsWith(prefix, OrdinalIgnoreCase)`.
fn starts_with_ci(text: &str, prefix: &str) -> bool {
    fold(text).starts_with(&fold(prefix))
}

/// Атрибути наявного компонента без слідування за посиланням: `None` — компонента немає (глибше нічого немає);
/// інша помилка — відмова.
fn component_attributes(path: &Path, description: &str) -> Result<Option<u32>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m.file_attributes())),
        Err(e) if matches!(e.raw_os_error(), Some(2) | Some(3)) => Ok(None),
        Err(e) => Err(format!(
            "{description}: не вдалося перевірити компонент шляху '{}' на посилання ({e}) — відмовляюсь видаляти чи створювати за таким шляхом.",
            path.display()
        )),
    }
}

/// `Assert-SafeWorkPath`: шлях, який ось-ось видалятимуть чи створюватимуть, — власне підтека `must_be_under`,
/// без `..` і без посилань дорогою (крім `owned_root`).
pub fn assert_safe_work_path(
    path: &Path,
    must_be_under: &Path,
    repo_root: &Path,
    owned_root: Option<&Path>,
    description: &str,
) -> Result<(), String> {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty() {
        return Err(format!(
            "{description} порожній або складається лише з пробілів — відмовляюсь видаляти чи створювати за таким шляхом."
        ));
    }
    if raw.split(SEPARATORS).any(|s| s == "..") {
        return Err(format!(
            "{description} містить сегмент '..' ('{raw}') — відмовляюсь видаляти чи створювати за таким шляхом."
        ));
    }
    let boundary = full_path(must_be_under, description)?;
    let full = full_path(path, description)?;
    let prefix = format!("{boundary}\\");
    if fold(&full) == fold(&boundary) || !starts_with_ci(&full, &prefix) {
        return Err(format!(
            "{description} ('{raw}') не є підтекою '{}' — відмовляюсь видаляти чи створювати за таким шляхом.",
            must_be_under.display()
        ));
    }
    let repo_full = full_path(repo_root, description)?;
    let scan_from = if starts_with_ci(&full, &format!("{repo_full}\\")) {
        repo_full
    } else {
        boundary
    };
    let owned = match owned_root {
        Some(o) => Some(fold(&full_path(o, description)?)),
        None => None,
    };
    let scan_prefix_len = scan_from.len() + 1;
    let mut current = PathBuf::from(&scan_from);
    for seg in full[scan_prefix_len..]
        .split(SEPARATORS)
        .filter(|s| !s.is_empty())
    {
        current.push(seg);
        let Some(attr) = component_attributes(&current, description)? else {
            break;
        };
        if attr & REPARSE_POINT != 0 {
            let cur = current.to_string_lossy();
            let cur = cur.trim_end_matches(SEPARATORS);
            if owned.as_deref() == Some(fold(cur).as_str()) {
                continue;
            }
            let rel = &cur[scan_prefix_len.min(cur.len())..];
            return Err(format!(
                "{description}: компонент шляху '{rel}' є посиланням (junction чи symlink) — kit нічого не видаляє крізь посилання; приберіть посилання з шляху."
            ));
        }
    }
    Ok(())
}

/// `Assert-KitBuildPath`: `assert_safe_work_path` з єдиним коренем власності `<корінь>/build`.
pub fn assert_build_path(
    path: &Path,
    must_be_under: &Path,
    repo_root: &Path,
    description: &str,
) -> Result<(), String> {
    let owned = repo_root.join("build");
    assert_safe_work_path(path, must_be_under, repo_root, Some(&owned), description)
}

/// Усі записи під текою, не заходячи в посилання й не перелічуючи їх (`Get-KitDirectoryEntriesNoLinks`).
fn entries_no_links(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let meta = fs::symlink_metadata(e.path())?;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            continue;
        }
        out.push(e.path());
        if meta.is_dir() {
            entries_no_links(&e.path(), out)?;
        }
    }
    Ok(())
}

/// Знімає ReadOnly з теки й усього під нею (без входу в посилання).
// Крейт лише для Windows (build.rs): ReadOnly — атрибут файла, а не біти доступу Unix.
#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly(root: &Path) -> io::Result<()> {
    let mut all = vec![root.to_path_buf()];
    entries_no_links(root, &mut all)?;
    for entry in all {
        let meta = fs::symlink_metadata(&entry)?;
        if meta.file_attributes() & READONLY != 0 {
            let mut perm = meta.permissions();
            perm.set_readonly(false);
            fs::set_permissions(&entry, perm)?;
        }
    }
    Ok(())
}

/// `Remove-KitDirectory`: рекурсивне видалення теки з повторами (#34) — єдине місце рекурсивного видалення в крейті.
/// Межу шляху перевіряє викликач (`assert_safe_work_path`) ДО виклику. Перед повтором знімається ReadOnly з усього
/// дерева; на інших збоях — ще й пауза, що росте з номером спроби.
pub fn remove_directory(path: &Path) -> Result<(), String> {
    const ATTEMPTS: u32 = 5;
    const DELAY_MS: u64 = 200;
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("'{}': {e}", path.display())),
    }
    if !path.is_dir() {
        return Err(format!(
            "Remove-KitDirectory: '{}' не тека — файли видаляє викликач сам, звичайним видаленням файлу.",
            path.display()
        ));
    }
    let full = std::path::absolute(path).map_err(|e| format!("'{}': {e}", path.display()))?;
    let mut attempt = 1;
    loop {
        match fs::remove_dir_all(&full) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                if attempt >= ATTEMPTS {
                    return Err(format!(
                        "видалення теки '{}' не вдалося після {ATTEMPTS} спроб: {e}",
                        full.display()
                    ));
                }
                if e.kind() == io::ErrorKind::PermissionDenied {
                    clear_readonly(&full).map_err(|e| format!("'{}': {e}", full.display()))?;
                } else {
                    let _ = clear_readonly(&full);
                    std::thread::sleep(std::time::Duration::from_millis(
                        DELAY_MS * u64::from(attempt),
                    ));
                }
            }
        }
        attempt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = remove_directory(&self.0);
        }
    }
    fn tmp(name: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!(
            "kit-path-safety-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = remove_directory(&d);
        fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }

    #[test]
    fn rejects_empty_dotdot_boundary_and_outside() {
        let t = tmp("rules");
        let root = &t.0;
        let under = root.join("build");
        let e = |p: &Path| assert_safe_work_path(p, &under, root, None, "тест").unwrap_err();
        assert!(e(Path::new(" ")).contains("порожній"));
        assert!(e(&under.join("a").join("..").join("b")).contains("'..'"));
        assert!(e(&under).contains("не є підтекою"));
        assert!(e(&root.join("other")).contains("не є підтекою"));
        assert!(assert_safe_work_path(&under.join("x"), &under, root, None, "тест").is_ok());
    }

    #[test]
    fn link_on_the_way_is_refused_unless_owned_root() {
        let t = tmp("link");
        let root = &t.0;
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let link = repo.join("build");
        let st = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(st.status.success(), "{st:?}");
        let wd = link.join("adopt").join("K");
        let err = assert_safe_work_path(&wd, &link.join("adopt"), &repo, None, "тест").unwrap_err();
        assert!(
            err.contains("компонент шляху 'build' є посиланням"),
            "{err}"
        );
        assert!(assert_build_path(&wd, &link.join("adopt"), &repo, "тест").is_ok());
        fs::remove_dir(&link).unwrap();
    }

    #[test]
    fn remove_directory_takes_readonly_and_keeps_link_target() {
        let t = tmp("remove");
        let root = &t.0;
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep.txt"), "чужа ціль").unwrap();
        let dir = root.join("dir");
        fs::create_dir_all(dir.join("sub")).unwrap();
        let ro = dir.join("sub").join("ro.txt");
        fs::write(&ro, "x").unwrap();
        let mut perm = fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(&ro, perm).unwrap();
        let st = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(dir.join("link"))
            .arg(&target)
            .output()
            .unwrap();
        assert!(st.status.success(), "{st:?}");
        remove_directory(&dir).unwrap();
        assert!(!dir.exists());
        assert!(target.join("keep.txt").exists());
        assert!(remove_directory(&target.join("keep.txt")).is_err());
        remove_directory(&root.join("absent")).unwrap();
    }

    fn junction(link: &Path, target: &Path) {
        let st = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(st.status.success(), "{st:?}");
    }

    #[test]
    fn refusal_names_the_field_and_never_the_link_target() {
        let t = tmp("describe");
        let root = &t.0;
        let outside = root.join("outside-secret-target");
        fs::create_dir_all(&outside).unwrap();
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let err = assert_safe_work_path(&repo, &repo, &repo, None, "sourceDir").unwrap_err();
        assert!(err.starts_with("sourceDir "), "{err}");
        let ws = repo.join("ws");
        fs::create_dir_all(&ws).unwrap();
        junction(&ws.join("mid"), &outside);
        let err =
            assert_safe_work_path(&ws.join("mid").join("x"), &ws, &repo, None, "поле").unwrap_err();
        assert!(err.contains(r"'ws\mid'"), "{err}");
        assert!(!err.contains("outside-secret-target"), "{err}");
        // Сама ціль видалення — посилання: теж відмова.
        let err2 = assert_safe_work_path(&ws.join("mid"), &ws, &repo, None, "поле").unwrap_err();
        assert!(err2.contains("посиланням"), "{err2}");
        fs::remove_dir(ws.join("mid")).unwrap();
    }

    #[test]
    fn links_above_the_scan_start_are_outside_the_rule() {
        let t = tmp("scanstart");
        let root = &t.0;
        let real = root.join("real");
        fs::create_dir_all(real.join("repo").join("build")).unwrap();
        // Корінь репозиторію сам за посиланням: правило дивиться від кореня вниз, тож видалення під ним дозволене.
        let via = root.join("via");
        junction(&via, &real);
        let repo = via.join("repo");
        assert!(
            assert_safe_work_path(
                &repo.join("build").join("x"),
                &repo.join("build"),
                &repo,
                None,
                "тест"
            )
            .is_ok()
        );
        // Шлях поза репозиторієм: перевіряється від межі, посилання на самій межі й вище правило не чіпає.
        let outside_repo = root.join("elsewhere");
        fs::create_dir_all(&outside_repo).unwrap();
        let boundary_link = outside_repo.join("b");
        junction(&boundary_link, &real);
        assert!(
            assert_safe_work_path(
                &boundary_link.join("x"),
                &boundary_link,
                &repo,
                None,
                "тест"
            )
            .is_ok()
        );
        // Нижче межі посилання — відмова.
        let err = assert_safe_work_path(
            &boundary_link.join("repo").join("x"),
            &outside_repo,
            &repo,
            None,
            "тест",
        );
        assert!(err.is_err());
        fs::remove_dir(&via).unwrap();
        fs::remove_dir(&boundary_link).unwrap();
    }

    #[test]
    fn remove_directory_edge_cases() {
        let t = tmp("edges");
        let root = &t.0;
        // Шлях до файлу — відмова, файл цілий.
        let f = root.join("f.txt");
        fs::write(&f, "x").unwrap();
        assert!(remove_directory(&f).unwrap_err().contains("не тека"));
        assert!(f.exists());
        // Тека з атрибутом ReadOnly й прихований ReadOnly-файл у ній.
        let d = root.join("rodir");
        let sub = d.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let hidden = sub.join("h.txt");
        fs::write(&hidden, "x").unwrap();
        for target in [&hidden, &sub] {
            let st = std::process::Command::new("cmd")
                .args(["/c", "attrib", "+r"])
                .arg(target)
                .output()
                .unwrap();
            assert!(st.status.success(), "{st:?}");
        }
        let st = std::process::Command::new("cmd")
            .args(["/c", "attrib", "+h"])
            .arg(&hidden)
            .output()
            .unwrap();
        assert!(st.status.success(), "{st:?}");
        remove_directory(&d).unwrap();
        assert!(!d.exists());
        // Зайнятий файл: відмова після всіх спроб, тека ціла.
        let busy = root.join("busy");
        fs::create_dir_all(&busy).unwrap();
        let held = busy.join("x.txt");
        fs::write(&held, "x").unwrap();
        let handle = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&held)
                .unwrap()
        };
        let err = remove_directory(&busy).unwrap_err();
        assert!(err.contains("не вдалося після 5 спроб"), "{err}");
        assert!(busy.exists());
        drop(handle);
        remove_directory(&busy).unwrap();
    }
}
