// Страховка перед стиранням дерева набору (еталон — tools/lib/TreeBackup.psm1): незакомічені записи `git status`,
// їхня резервна копія (з диска й з індексу), невидима для `git status` робота під набором і текст зупинки на ній.
// Копія для `adopt` і `dump`. Модуль без друку: попередження копії
// повертаються викликачу. git — лише через ядро `git`.

use crate::git;
use crate::path_safety::{assert_safe_work_path, remove_directory};
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Запис `git status --porcelain -z`: статус `XY`, шлях і (для R/C) старий шлях — відносно кореня репозиторію.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirtyRecord {
    pub status: String,
    pub path: String,
    pub old_path: Option<String>,
}

fn git_text(repo_root: &Path, args: &[&str], what: &str) -> Result<String, String> {
    let out = git::run(repo_root, args, None, true).map_err(|e| e.to_string())?;
    if out.code != 0 {
        return Err(format!(
            "{what} завершився з кодом {}: {}",
            out.code,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `Get-KitDirtyRecords`: `git status --porcelain -z -uall -- <repo_path>`, розібраний на записи (R/C несуть два
/// NUL-поля: новий, тоді старий шлях).
pub fn dirty_records(repo_root: &Path, repo_path: &str) -> Result<Vec<DirtyRecord>, String> {
    let text = git_text(
        repo_root,
        &["status", "--porcelain", "-z", "-uall", "--", repo_path],
        &format!("git status для '{repo_path}'"),
    )?;
    let tokens: Vec<&str> = text.split('\0').filter(|t| !t.trim().is_empty()).collect();
    let mut records = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok.chars().count() < 4 || !tok.is_char_boundary(3) || !tok.is_char_boundary(2) {
            return Err(format!(
                "git status: незрозумілий запис '{tok}' — задовгий/закороткий для формату 'XY <шлях>'."
            ));
        }
        let status = tok[..2].to_string();
        let path = tok[3..].to_string();
        i += 1;
        let mut old_path = None;
        if status.contains(['R', 'C']) {
            if i >= tokens.len() {
                return Err(format!(
                    "git status: запис перейменування/копії '{tok}' без другого (старого) шляху."
                ));
            }
            old_path = Some(tokens[i].to_string());
            i += 1;
        }
        records.push(DirtyRecord {
            status,
            path,
            old_path,
        });
    }
    Ok(records)
}

/// Межа для копії: тека, під якою вона мусить лежати, і корінь власності.
pub struct BackupBounds<'a> {
    pub repo_root: &'a Path,
    pub must_be_under: &'a Path,
    pub owned_root: Option<&'a Path>,
}

/// `Backup-KitDirtyFiles`: копія перелічених шляхів з диска (відносно кореня джерела) і, для записів з першою
/// літерою статусу не пробіл і не `?`, — версій з індексу в підтеку `index/`. Повертає попередження (невдала копія
/// з індексу — не зупинка: основна копія з диска вже на місці).
pub fn backup_dirty_files(
    bounds: &BackupBounds<'_>,
    repo_path: &str,
    records: &[DirtyRecord],
    backup_root: &Path,
) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    if records.is_empty() {
        return Ok(warnings);
    }
    let repo_root = bounds.repo_root;
    assert_safe_work_path(
        backup_root,
        bounds.must_be_under,
        repo_root,
        bounds.owned_root,
        "резервна копія перед видаленням",
    )?;
    let err = |p: &Path, e: std::io::Error| format!("'{}': {e}", p.display());
    fs::create_dir_all(backup_root).map_err(|e| err(backup_root, e))?;
    let prefix = format!("{}/", repo_path.replace('\\', "/").trim_end_matches('/'));
    let copy = |from: &Path, to: &Path| -> Result<(), String> {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| err(parent, e))?;
        }
        fs::copy(from, to).map(|_| ()).map_err(|e| err(from, e))
    };
    for rec in records {
        for p in std::iter::once(&rec.path).chain(rec.old_path.iter()) {
            let Some(rel) = p.strip_prefix(&prefix) else {
                continue;
            };
            let src = repo_root.join(p);
            if !src.is_file() {
                continue;
            }
            copy(&src, &backup_root.join(rel))?;
        }
    }
    let index_paths: Vec<&str> = records
        .iter()
        .filter(|r| !r.status.starts_with(' ') && !r.status.starts_with('?'))
        .map(|r| r.path.as_str())
        .filter(|p| p.starts_with(&prefix))
        .collect();
    if !index_paths.is_empty() {
        let index_root = backup_root.join("index");
        let raw_root = backup_root.join(".index-raw");
        let prefix_arg = format!(
            "--prefix={}/",
            raw_root
                .to_string_lossy()
                .replace('\\', "/")
                .trim_end_matches('/')
        );
        let mut args: Vec<&str> = vec!["checkout-index", &prefix_arg, "--"];
        args.extend(index_paths.iter().copied());
        let co = git::run(repo_root, &args, None, true).map_err(|e| e.to_string())?;
        if co.code != 0 {
            warnings.push(format!(
                "Резервна копія застейджених версій (git checkout-index) не повністю вдалася (код {}): {} — основна копія з диска вже збережена в '{}'; деякі застейджені версії могли лишитися без окремого знімка (типово — застейджене видалення, для якого в індексі вже нічого немає).",
                co.code,
                String::from_utf8_lossy(&co.stderr),
                backup_root.display()
            ));
        }
        for p in &index_paths {
            let raw_file = raw_root.join(p);
            if !raw_file.is_file() {
                continue;
            }
            let dst = index_root.join(&p[prefix.len()..]);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| err(parent, e))?;
            }
            fs::rename(&raw_file, &dst).map_err(|e| err(&raw_file, e))?;
        }
        assert_safe_work_path(
            &raw_root,
            bounds.must_be_under,
            repo_root,
            bounds.owned_root,
            "проміжна тека копії застейджених версій",
        )?;
        remove_directory(&raw_root)?;
    }
    Ok(warnings)
}

/// Запис невидимої роботи: вид (`ignored`, `flagged`, `gitlink`, `nested-repo`, `link`) і шлях від кореня репозиторію.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvisibleWork {
    pub kind: &'static str,
    pub path: String,
}

/// Похідне під набором (службові файли платформи й kit; поставка) — гітігнороване законно. Одне джерело з
/// `templates/gitignore` і `$script:KitDerivedIgnoredPattern`.
/// Без регістру, як `-notmatch` у PowerShell.
fn is_derived(path: &str) -> bool {
    let path = crate::case_guard::fold(path);
    let leaf = path.rsplit('/').next().unwrap_or(&path);
    leaf == "CONFIGDUMPINFO.XML"
        || leaf == "DUMPFILESINDEX.TXT"
        || path.starts_with("EXT/PARENTCONFIGURATIONS/")
        || path.contains("/EXT/PARENTCONFIGURATIONS/")
}

const REPARSE_POINT: u32 = 0x400;

fn is_link(path: &Path) -> Result<Option<bool>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m.file_attributes() & REPARSE_POINT != 0)),
        Err(_) => Ok(None),
    }
}

/// `Get-KitInvisibleWork` без `-WholeTreeDerived`: робота під набором, якої не бачить `git status --porcelain`, а
/// стирання знищило б безслідно.
pub fn invisible_work(repo_root: &Path, repo_path: &str) -> Result<Vec<InvisibleWork>, String> {
    invisible_work_with(repo_root, repo_path, false)
}

/// `Get-KitInvisibleWork -WholeTreeDerived:<whole_tree_derived>`: `true` лише для `truth: vendor` у `dump` — дерево,
/// яке вивантаження відтворює повністю й яке `.gitignore` ховає цілком за задумом; вид `ignored` тоді не обчислюється
/// зовсім (решта видів — посилання, прапорець, gitlink, вкладений репозиторій — зупиняє й там).
pub fn invisible_work_with(
    repo_root: &Path,
    repo_path: &str,
    whole_tree_derived: bool,
) -> Result<Vec<InvisibleWork>, String> {
    let mut records = Vec::new();
    // Посилання на компоненті від кореня репозиторію (не включно) до кореня набору (включно): лише він, без git.
    let repo_full = std::path::absolute(repo_root).map_err(|e| e.to_string())?;
    let mut walk = repo_full.clone();
    let mut rel_parts: Vec<&str> = Vec::new();
    for seg in repo_path.split(['\\', '/']).filter(|s| !s.is_empty()) {
        walk.push(seg);
        rel_parts.push(seg);
        match is_link(&walk)? {
            None => break,
            Some(true) => {
                records.push(InvisibleWork {
                    kind: "link",
                    path: rel_parts.join("/"),
                });
                return Ok(records);
            }
            Some(false) => {}
        }
    }
    let run = |args: &[&str]| -> Result<Vec<String>, String> {
        let mut full: Vec<&str> = args.to_vec();
        full.extend(["--", repo_path]);
        let text = git_text(
            repo_root,
            &full,
            &format!("git {} для '{repo_path}'", args.join(" ")),
        )?;
        Ok(text
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect())
    };
    if !whole_tree_derived {
        for p in run(&[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
        ])? {
            if !is_derived(&p) {
                records.push(InvisibleWork {
                    kind: "ignored",
                    path: p,
                });
            }
        }
    }
    for e in run(&["ls-files", "-z", "-v"])? {
        let first = e.chars().next().unwrap_or(' ');
        if e.len() > 2 && (first.is_ascii_lowercase() || first == 'S') {
            records.push(InvisibleWork {
                kind: "flagged",
                path: e[2..].to_string(),
            });
        }
    }
    for e in run(&["ls-files", "-z", "-s"])? {
        if let Some(rest) = e.strip_prefix("160000 ")
            && let Some((_, path)) = rest.split_once('\t')
        {
            records.push(InvisibleWork {
                kind: "gitlink",
                path: path.to_string(),
            });
        }
    }
    let gitlinks: Vec<String> = records
        .iter()
        .filter(|r| r.kind == "gitlink")
        .map(|r| r.path.trim_end_matches('/').to_string())
        .collect();
    // `GetFullPath`: `.` і `..` у шляху набору згорнуто.
    let root_full = std::path::absolute(repo_full.join(repo_path)).map_err(|e| e.to_string())?;
    let repo_str = repo_full
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_string();
    let rel_of = |p: &Path| -> String {
        let s = p.to_string_lossy();
        s.get(repo_str.len()..)
            .unwrap_or(&s)
            .trim_start_matches(['\\', '/'])
            .replace('\\', "/")
    };
    if root_full.is_dir() {
        let mut stack: Vec<PathBuf> = vec![root_full];
        while let Some(dir) = stack.pop() {
            let mut has_git = false;
            let entries = fs::read_dir(&dir).map_err(|e| format!("'{}': {e}", dir.display()))?;
            for item in entries {
                let item = item.map_err(|e| format!("'{}': {e}", dir.display()))?;
                if item.file_name() == ".git" {
                    has_git = true;
                    continue;
                }
                let meta = fs::symlink_metadata(item.path())
                    .map_err(|e| format!("'{}': {e}", item.path().display()))?;
                if meta.file_attributes() & REPARSE_POINT != 0 {
                    records.push(InvisibleWork {
                        kind: "link",
                        path: rel_of(&item.path()),
                    });
                } else if meta.is_dir() {
                    stack.push(item.path());
                }
            }
            if has_git {
                let rel = rel_of(&dir);
                if !gitlinks.contains(&rel) {
                    records.push(InvisibleWork {
                        kind: "nested-repo",
                        path: rel,
                    });
                }
            }
        }
    }
    Ok(records)
}

/// `Format-KitInvisibleWorkStop`: текст зупинки на невидимій роботі; записи — (ключ набору, запис).
pub fn format_invisible_work_stop(
    command: &str,
    records: &[(String, InvisibleWork)],
    backup: &str,
    untouched: &str,
) -> String {
    let list = records
        .iter()
        .map(|(key, r)| format!("  [{}] {}  (набір {key})", r.kind, r.path))
        .collect::<Vec<_>>()
        .join("\n");
    let copy = if backup.is_empty() {
        String::new()
    } else {
        format!(", і копія {backup} її не покриває")
    };
    format!(
        "{command} -Apply зупинено: невидима робота під набором — git status її не бачить, а {command} стер би теку набору разом з нею{copy}:\n{list}\n{untouched} Для кожного шляху: закомітити (ignored — зняти з ігнору й закомітити); зняти прапорець — git update-index --no-assume-unchanged / --no-skip-worktree <шлях>; підмодуль (gitlink) або вкладений репозиторій (nested-repo) — винести за межі набору; посилання (link, junction чи symlink) — прибрати посилання з набору; або перенести файл за межі набору. Потім повторіть {command}."
    )
}
