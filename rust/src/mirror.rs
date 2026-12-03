// Дзеркало сховища `storage/<ключ>`, яке пише `sync` (еталон — tools/lib/StorageBranch.psm1, GitMerge.psm1,
// StorageImprint.psm1): worktree гілки під `build/sync`, коміт версії, push, відбиток сховища, вибір нових версій.
// git — лише через ядро `git`. Кожному `remove_directory` у цьому модулі передує `assert_build_path` чи
// `assert_safe_work_path` у ТІЙ САМІЙ функції (#251: структурного запобіжника ще немає, правило тримається вручну).
//
// `V8KIT_SYNC=1` — дозвіл для хука pre-commit гілок `storage/*`: виставляється лише на дочірній процес `git commit`
// дзеркала (змінні оточення самого kit не чіпаються). Дати автора й комітера — дата версії сховища.

use crate::authors::Author;
use crate::case_guard::assert_index_matches_disk;
use crate::git;
use crate::git_merge::current_branch;
use crate::ojson::{self, J};
use crate::path_safety::{assert_build_path, remove_directory};
use crate::session_check::activity::{StorageReading, read_storage};
use crate::session_check::ticks;
use crate::storage_branch::{OriginGap, branch_exists, origin_gap};
use crate::storage_report::{Stamp, VersionRecord};
use crate::supply::remove_supply_dir;
use std::fs;
use std::path::{Path, PathBuf};

/// Поріг, після якого зупинка на `-FromVersion` поза звітом показує лише мінімум/максимум, а не повний перелік.
const MANY_VERSIONS_THRESHOLD: usize = 20;

/// Тайм-аути мережі для `fetch` і `push`: ключ під passphrase без агента підвісив би git назавжди.
pub const NETWORK_GUARD: [&str; 6] = [
    "-c",
    "core.sshCommand=ssh -o BatchMode=yes -o ConnectTimeout=5",
    "-c",
    "http.lowSpeedLimit=1000",
    "-c",
    "http.lowSpeedTime=10",
];

fn out_text(o: &git::Output) -> String {
    let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
    let out = String::from_utf8_lossy(&o.stdout).trim().to_string();
    [err, out]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn g(root: &Path, args: &[&str]) -> Result<git::Output, String> {
    git::run(root, args, None, true).map_err(|e| e.to_string())
}

/// `Get-KitPendingVersions`: версії зі звіту, яких ще немає в дзеркалі (перелік із версіями > `last`, не діапазон).
pub fn pending_versions(
    all: &[VersionRecord],
    last: Option<u64>,
    max_versions: usize,
    from_version: Option<i64>,
    from_latest: bool,
) -> Result<Vec<VersionRecord>, String> {
    let max = all.iter().map(|v| v.version).max();
    let last_i = last.map(|l| l as i64);
    if let Some(l) = last_i {
        if all.is_empty() {
            return Err(format!(
                "Звіт сховища порожній (жодної версії), а дзеркало вже тримає версію {l}. Порожній звіт не підтверджує це — сховище могло стати недоступним чи звіт пошкодженим. Синхронізацію зупинено."
            ));
        }
        if let Some(m) = max
            && l > m
        {
            return Err(format!(
                "Дзеркало попереду сховища: у storage/* версія {l}, а у сховищі максимум {m}. Синхронізацію зупинено, розберіться з розбіжністю вручну."
            ));
        }
    }
    if (from_latest || from_version.is_some()) && all.is_empty() {
        return Err("Звіт сховища порожній (жодної версії) — -FromVersion/-FromLatest нема з чого застосувати: версії, яку просили, у сховищі немає. Сховище або справді ще порожнє, або тимчасово недоступне.".to_string());
    }
    let effective_from: Option<i64> = if from_latest {
        max
    } else if let Some(f) = from_version {
        if f <= 0 {
            return Err(format!(
                "Значення -FromVersion має бути додатним номером версії сховища, отримано: {f}."
            ));
        }
        if let Some(m) = max
            && f > m
        {
            let mut sorted: Vec<i64> = all.iter().map(|v| v.version).collect();
            sorted.sort_unstable();
            let list = if sorted.len() <= MANY_VERSIONS_THRESHOLD {
                let items: Vec<String> = sorted.iter().map(i64::to_string).collect();
                format!("Доступні версії: {}.", items.join(", "))
            } else {
                format!(
                    "Доступні версії: від {} до {m} ({} версій).",
                    sorted[0],
                    sorted.len()
                )
            };
            return Err(format!(
                "Версії {f} немає у звіті сховища (максимум {m}). {list}"
            ));
        }
        Some(f)
    } else {
        None
    };
    let mut pending: Vec<VersionRecord> = all
        .iter()
        .filter(|v| {
            last_i.is_none_or(|l| v.version > l) && effective_from.is_none_or(|f| v.version >= f)
        })
        .cloned()
        .collect();
    pending.sort_by_key(|v| v.version);
    if max_versions > 0 {
        pending.truncate(max_versions);
    }
    Ok(pending)
}

/// `Get-KitVersionGapNote`: інформаційний рядок, коли мінімум серед нових версій > остання + 1.
pub fn version_gap_note(pending: &[VersionRecord], last: Option<u64>) -> Option<String> {
    let last = last? as i64;
    let min = pending.iter().map(|v| v.version).min()?;
    (min > last + 1).then(|| {
        format!(
            "У звіті найменша нова версія {min}, а дзеркало на {last} — проміжних версій у сховищі вже немає (оптимізовано)."
        )
    })
}

/// `New-KitStorageCommitMessage`: коментар версії + трейлери. `Storage-User` — сирий рядок зі звіту.
pub fn commit_message(
    v: &VersionRecord,
    source_key: &str,
    source_type: &str,
    dump_platform: Option<&str>,
    main_platform: Option<&str>,
    skipped: &[i64],
) -> String {
    let lines: Vec<String> = v
        .comment
        .split('\n')
        .map(|l| l.trim_end_matches('\r').trim_end().to_string())
        .collect();
    let subject_at = lines.iter().position(|l| !l.trim().is_empty());
    let subject = subject_at
        .map(|i| lines[i].clone())
        .unwrap_or_else(|| format!("Версія сховища {}", v.version));
    // `[array]::IndexOf($lines, $subject)` — перший рядок, рівний темі (без регістру), не позиція непорожнього.
    let first_eq = lines
        .iter()
        .position(|l| *l == subject)
        .map_or(0, |i| i + 1);
    let body: Vec<&String> = lines.iter().skip(first_eq).collect();

    let mut out: Vec<String> = vec![subject];
    if !body.is_empty()
        && !body
            .iter()
            .map(|s| s.as_str())
            .collect::<String>()
            .trim()
            .is_empty()
    {
        out.push(String::new());
        out.extend(body.into_iter().cloned());
    }
    if dump_platform.is_some() || !skipped.is_empty() {
        out.push(String::new());
        if let Some(p) = dump_platform {
            out.push(format!(
                "вивантажено платформою {p} за рішенням людини; основна платформа — {}",
                main_platform.unwrap_or("")
            ));
        }
        for n in skipped {
            out.push(format!(
                "версію {n} пропущено: жодна платформа не вивантажує"
            ));
        }
    }
    out.push(String::new());
    out.push(format!("Storage-Source: {source_key}"));
    out.push(format!("Storage-Version: {}", v.version));
    if !v.config_version.is_empty() {
        let key = if source_type == "EXTENSION" {
            "Extension-Version"
        } else {
            "Config-Version"
        };
        out.push(format!("{key}: {}", v.config_version));
    }
    out.push(format!("Storage-User: {}", v.user));
    if let Some(p) = dump_platform {
        out.push(format!("Storage-Dump-Platform: {p}"));
    }
    for n in skipped {
        out.push(format!("Storage-Skipped: {n}"));
    }
    out.join("\n")
}

/// Worktree гілки дзеркала.
pub struct Worktree {
    pub path: PathBuf,
    /// Гілки ще не було: orphan.
    pub created: bool,
}

fn full(p: &Path) -> PathBuf {
    fs::canonicalize(p)
        .map(|c| {
            let s = c.display().to_string();
            PathBuf::from(s.strip_prefix("\\\\?\\").unwrap_or(&s))
        })
        .unwrap_or_else(|_| p.to_path_buf())
}

/// `New-KitStorageWorktree`: worktree гілки дзеркала під `build/sync`; orphan, якщо гілки ще немає. Залишок
/// перерваного прогону прибирається.
pub fn new_worktree(root: &Path, branch: &str, path: &Path) -> Result<Worktree, String> {
    let sync_root = root.join("build").join("sync");
    assert_build_path(path, &sync_root, root, "worktree гілки дзеркала")?;
    if path.exists() {
        let _ = g(
            root,
            &["worktree", "remove", "--force", &path.display().to_string()],
        );
        remove_directory(path)?;
    }
    let prune = g(root, &["worktree", "prune"])?;
    if prune.code != 0 {
        eprintln!(
            "WARNING: git worktree prune завершився кодом {} — застарілі реєстрації worktree могли не прибратись.",
            prune.code
        );
    }
    let exists = branch_exists(root, branch)?;
    let p = path.display().to_string();
    let add = if exists {
        if current_branch(root)? == branch {
            return Err(format!(
                "Гілка {branch} вибрана в основній робочій копії — kit пише в неї лише через worktree. Перейдіть на головну гілку чи гілку задачі й повторіть."
            ));
        }
        g(root, &["worktree", "add", "-q", &p, branch])?
    } else {
        g(
            root,
            &["worktree", "add", "-q", "--orphan", "-b", branch, &p],
        )?
    };
    if add.code != 0 {
        return Err(format!(
            "git worktree add для {branch} завершився з кодом {}: {}",
            add.code,
            out_text(&add)
        ));
    }
    Ok(Worktree {
        path: full(path),
        created: !exists,
    })
}

/// `Remove-KitStorageWorktree`: прибирання worktree у `finally` — навмисно без помилок, лише попередження: виняток у
/// cleanup витіснив би причину, яку мав показати вже кинутий збій платформи.
pub fn remove_worktree(root: &Path, path: &Path) {
    let p = path.display().to_string();
    match g(root, &["worktree", "remove", "--force", &p]) {
        Ok(o) if o.code == 0 => {}
        Ok(o) => eprintln!(
            "WARNING: git worktree remove '{p}' завершився кодом {} — перевіряю теку напряму.",
            o.code
        ),
        Err(e) => eprintln!(
            "WARNING: git worktree remove '{p}' не виконано: {e} — перевіряю теку напряму."
        ),
    }
    if path.exists() {
        let sync_root = root.join("build").join("sync");
        if assert_build_path(path, &sync_root, root, "worktree гілки дзеркала").is_ok()
        {
            let _ = remove_directory(path);
        }
        if path.exists() {
            eprintln!(
                "WARNING: Не вдалося прибрати worktree '{p}' — приберіть вручну (git worktree remove --force) перед наступним sync."
            );
        }
    }
    match g(root, &["worktree", "prune"]) {
        Ok(o) if o.code == 0 => {}
        Ok(o) => eprintln!(
            "WARNING: git worktree prune завершився кодом {} — застарілі реєстрації worktree могли не прибратись.",
            o.code
        ),
        Err(e) => eprintln!("WARNING: git worktree prune не виконано: {e}"),
    }
}

/// `Write-KitStorageVersion`: коміт уже вивантаженого дерева `<wt>/<repo_path>` як однієї версії сховища. Повертає
/// `true`, коли в джерелах немає змін (коміт лише фіксує запис версії).
pub fn write_version(
    wt: &Path,
    repo_path: &str,
    message: &str,
    author: &Author,
    stamp: &Stamp,
    root: &Path,
) -> Result<bool, String> {
    let target = wt.join(repo_path);
    for junk in ["ConfigDumpInfo.xml", "DumpFilesIndex.txt"] {
        let j = target.join(junk);
        if j.exists() {
            fs::remove_file(&j).map_err(|e| format!("'{}': {e}", j.display()))?;
        }
    }
    // Поставка вендора: `.cf` на сотні МБ у дзеркало не потрапляє (push на GitHub відмовить на 100 МБ).
    let build = root.join("build");
    remove_supply_dir(&target, wt, root, Some(&build))?;

    let msg_file = wt.parent().map_or_else(
        || PathBuf::from("commit-message.txt"),
        |p| p.join("commit-message.txt"),
    );
    fs::write(&msg_file, message.as_bytes())
        .map_err(|e| format!("'{}': {e}", msg_file.display()))?;
    let result = commit_tree(wt, repo_path, &msg_file, author, stamp);
    let _ = fs::remove_file(&msg_file);
    result
}

fn commit_tree(
    wt: &Path,
    repo_path: &str,
    msg_file: &Path,
    author: &Author,
    stamp: &Stamp,
) -> Result<bool, String> {
    // Індекс піддерева — наново з того, що вивантажила платформа (перейменування лише регістром).
    let rm = g(
        wt,
        &[
            "rm",
            "-r",
            "-q",
            "--cached",
            "--ignore-unmatch",
            "--",
            repo_path,
        ],
    )?;
    if rm.code != 0 {
        return Err(format!(
            "git rm --cached у worktree завершився з кодом {}: {}",
            rm.code,
            out_text(&rm)
        ));
    }
    let add = g(
        wt,
        &[
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.safecrlf=false",
            "add",
            "-A",
            "-f",
            "--",
            repo_path,
        ],
    )?;
    if add.code != 0 {
        return Err(format!(
            "git add у worktree завершився з кодом {}: {}",
            add.code,
            out_text(&add)
        ));
    }
    assert_index_matches_disk(wt, repo_path)?;

    let diff = g(wt, &["diff", "--cached", "--quiet", "--", repo_path])?;
    let empty = match diff.code {
        0 => true,
        1 => false,
        c => {
            return Err(format!(
                "git diff --cached --quiet у worktree завершився з кодом {c}: {}",
                out_text(&diff)
            ));
        }
    };

    let date = stamp.git_date();
    let who = format!("--author={} <{}>", author.name, author.email);
    let file = msg_file.display().to_string();
    let commit = git::run_env(
        wt,
        &[
            "-c",
            "core.autocrlf=false",
            "commit",
            &who,
            "-F",
            &file,
            "--quiet",
            "--allow-empty",
        ],
        None,
        true,
        &[
            ("GIT_AUTHOR_DATE", &date),
            ("GIT_COMMITTER_DATE", &date),
            ("V8KIT_SYNC", "1"),
        ],
    )
    .map_err(|e| e.to_string())?;
    if commit.code != 0 {
        return Err(format!(
            "git commit у worktree завершився з кодом {}: {}",
            commit.code,
            out_text(&commit)
        ));
    }
    Ok(empty)
}

/// Підсумок `Invoke-KitMirrorPush`: текст зупинки (`ЗУПИНКА` друкує викликач наприкінці).
pub struct PushResult {
    pub stop: Option<String>,
}

/// `Invoke-KitMirrorPush`: push дзеркала `storage/<ключ>` в origin — робота kit, а не людини (#149). Лише
/// fast-forward: розбіжність і відмова git — зупинка, force kit не робить ніколи. Без `-Apply` лише каже, що запушить.
pub fn mirror_push(
    root: &Path,
    branch: &str,
    apply: bool,
    say: &dyn Fn(&str),
) -> Result<PushResult, String> {
    let nothing = PushResult { stop: None };
    if g(root, &["remote", "get-url", "origin"])?.code != 0 {
        return Ok(nothing);
    }
    if !branch_exists(root, branch)? {
        return Ok(nothing);
    }
    let gap: OriginGap = origin_gap(root, branch).unwrap_or(OriginGap::NONE);
    if gap.has_remote && gap.ahead == 0 {
        return Ok(nothing);
    }
    if gap.has_remote && gap.behind > 0 {
        return Ok(PushResult {
            stop: Some(format!(
                "push {branch} в origin не виконано: дзеркало й origin розійшлися (лише локально — {}, лише на origin — {} комітів), fast-forward неможливий. Kit не робить force. Доповісти людині: дзеркало цього сховища оновлювали з двох місць.",
                gap.ahead, gap.behind
            )),
        });
    }
    let what = if gap.has_remote {
        format!("попереду origin на {}", gap.ahead)
    } else {
        "ще немає на origin".to_string()
    };
    if !apply {
        say(&format!(
            "  Дзеркало {what} — kit sync -Apply запушить його (лише fast-forward)."
        ));
        return Ok(nothing);
    }
    // Явний refspec без '+': git сам відмовить на не-fast-forward.
    let spec = format!("refs/heads/{branch}:refs/heads/{branch}");
    let mut args: Vec<&str> = NETWORK_GUARD.to_vec();
    args.extend(["push", "--quiet", "origin", &spec]);
    let push = g(root, &args)?;
    if push.code != 0 {
        let raw = [
            String::from_utf8_lossy(&push.stderr).into_owned(),
            String::from_utf8_lossy(&push.stdout).into_owned(),
        ]
        .join("\n");
        return Ok(PushResult {
            stop: Some(format!(
                "git push origin {branch} відхилено (код {}): {} — kit не робить force; доповісти людині з цим виводом.",
                push.code,
                raw.trim()
            )),
        });
    }
    let done = if gap.has_remote {
        format!("нових комітів: {}", gap.ahead)
    } else {
        "нова гілка на origin".to_string()
    };
    say(&format!("  Дзеркало запушено в origin: {branch} ({done})."));
    Ok(nothing)
}

/// Час у форматі `o` (`DateTime.ToString('o')` для UTC): завжди сім цифр частки секунди.
fn iso_o(ticks_value: i64) -> String {
    let fraction = ticks_value.rem_euclid(ticks::TICKS_PER_SECOND);
    format!(
        "{}.{fraction:07}Z",
        ticks::format_utc(ticks_value).replacen(' ', "T", 1)
    )
}

/// `Write-KitStorageImprint`: знімок стану сховища на момент, коли `sync` прочитав звіт, —
/// `build/session-check/<ключ>.json` (схема 1; читає `session_check/imprint.rs`). Кеш, не стан.
pub fn write_imprint(
    root: &Path,
    key: &str,
    storage_path: &str,
    version: i64,
) -> Result<(), String> {
    let dir = root.join("build").join("session-check");
    let path = dir.join(format!("{key}.json"));
    // Ключ із маніфесту без перевірки на шляхоподібність: `..` вивів би відбиток за межі build/session-check.
    assert_build_path(&path, &dir, root, &format!("відбиток сховища {key}"))?;

    let (latest, packs) = match read_storage(storage_path) {
        StorageReading::Read(a) => (
            a.latest_object_write,
            a.pack_files
                .iter()
                .map(|p| {
                    J::obj(vec![
                        ("name", J::str(&p.name)),
                        ("length", J::Num(p.length.to_string())),
                        ("lastWriteUtc", J::str(iso_o(p.last_write_ticks))),
                    ])
                })
                .collect::<Vec<_>>(),
        ),
        _ => (None, Vec::new()),
    };
    let now = ticks::from_system_time(std::time::SystemTime::now());
    let doc = J::obj(vec![
        ("schema", J::Num("1".to_string())),
        ("key", J::str(key)),
        ("storagePath", J::str(storage_path)),
        ("version", J::Num(version.to_string())),
        ("readAtUtc", J::str(iso_o(now))),
        (
            "latestObjectWriteUtc",
            latest.map_or(J::Null, |t| J::str(iso_o(t))),
        ),
        ("packFiles", J::Arr(packs)),
    ]);
    fs::create_dir_all(&dir).map_err(|e| format!("'{}': {e}", dir.display()))?;
    fs::write(&path, format!("{}\n", ojson::to_text(&doc)))
        .map_err(|e| format!("'{}': {e}", path.display()))
}
