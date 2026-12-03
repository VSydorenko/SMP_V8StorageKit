// Злиття гілки дзеркала в головну гілку чи гілку задачі без робочої копії (`Merge-KitBranchInto`,
// tools/lib/GitMerge.psm1): `verify -Apply` робить так звірочний коміт. git — лише через ядро `git`.
//
// Злиття рахує `git merge-tree --write-tree` (той самий ort, що `git merge`), коміт — `commit-tree` з двома батьками,
// гілку пересуває `update-ref` з перевіркою старого значення. Робочу копію оновлює лише `read-tree --reset -u HEAD`,
// і лише коли `into` вибрана тут. Причина: git на Windows не переводить робочу копію через перейменування лише регістром
// не-ASCII імені — `merge`/`checkout`/`reset --keep` відмовляють з «would be overwritten», навіть на чистому коміті.
// Конфлікт — зупинка, НІЧОГО не змінено. Хуки не викликаються.

use crate::case_guard::{case_collisions, fold};
use crate::git;
use crate::storage_branch::branch_exists;
use crate::tree_compare::tree_paths;
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Гілка вже злита: нічого не змінено.
    Already,
    Merged,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Already => "already",
            Outcome::Merged => "merged",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Merge {
    pub outcome: Outcome,
    pub sha: String,
    /// `none` | `in-place` | `ref`.
    pub via: &'static str,
}

fn run(root: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<git::Output, String> {
    git::run(root, args, stdin, true).map_err(|e| e.to_string())
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// `Get-KitCommitSha`: `rev-parse --verify <ref>^{commit}` з перевіркою коду виходу.
pub fn commit_sha(root: &Path, rev: &str) -> Result<String, String> {
    let probe = format!("{rev}^{{commit}}");
    let o = run(root, &["rev-parse", "--verify", &probe], None)?;
    if o.code != 0 {
        return Err(format!(
            "git rev-parse {rev} у {} завершився з кодом {}: {}",
            root.display(),
            o.code,
            text(&o.stderr).trim()
        ));
    }
    Ok(text(&o.stdout).trim().to_string())
}

/// `Get-KitCurrentBranch`: ім'я поточної гілки; на від'єднаному HEAD — порожній рядок.
pub fn current_branch(root: &Path) -> Result<String, String> {
    let o = run(root, &["branch", "--show-current"], None)?;
    if o.code != 0 {
        return Err(format!(
            "git branch --show-current у {} завершився з кодом {}.",
            root.display(),
            o.code
        ));
    }
    Ok(text(&o.stdout).trim().to_string())
}

/// `Test-KitOnMainBranch`: поточна гілка — головна (з урахуванням регістру); від'єднаний HEAD і збій git — `false`.
pub fn on_main_branch(root: &Path, main_branch: &str) -> bool {
    match current_branch(root) {
        Ok(c) => !c.is_empty() && c == main_branch,
        Err(_) => false,
    }
}

pub fn merged_into(root: &Path, branch: &str, into: &str) -> Result<bool, String> {
    let o = run(root, &["merge-base", "--is-ancestor", branch, into], None)?;
    match o.code {
        0 => Ok(true),
        1 => Ok(false),
        c => Err(format!(
            "git merge-base --is-ancestor {branch} {into} завершився з кодом {c}."
        )),
    }
}

/// Перші п'ять рядків і «…і ще N».
fn shown(items: &[String]) -> String {
    let head: Vec<&str> = items.iter().take(5).map(String::as_str).collect();
    let mut s = head.join("\n");
    if items.len() > 5 {
        s.push_str(&format!("\n…і ще {}", items.len() - 5));
    }
    s
}

fn group_key(g: &[String]) -> String {
    g.join("\0")
}

fn shown_groups(groups: &[&Vec<String>]) -> String {
    let lines: Vec<String> = groups.iter().take(5).map(|g| g.join(" | ")).collect();
    let mut s = lines.join("\n");
    if groups.len() > 5 {
        s.push_str(&format!("\n…і ще {}", groups.len() - 5));
    }
    s
}

/// `Merge-KitBranchInto`: див. шапку модуля.
pub fn merge_branch_into(
    root: &Path,
    branch: &str,
    into: &str,
    message: &str,
    allow_unrelated: bool,
) -> Result<Merge, String> {
    if into.to_lowercase().starts_with("storage/") {
        return Err(format!(
            "У гілку '{into}' нічого не зливають — це дзеркало сховища (гілки storage/* пише лише kit sync). Зливають storage/* у головну гілку чи гілку задачі."
        ));
    }
    if !branch_exists(root, into)? {
        return Err(format!(
            "Гілки '{into}' немає — нема куди зливати {branch}. Створіть перший коміт у головній гілці (скіл onboarding робить це першим)."
        ));
    }
    if merged_into(root, branch, into)? {
        return Ok(Merge {
            outcome: Outcome::Already,
            sha: commit_sha(root, into)?,
            via: "none",
        });
    }

    let here = current_branch(root)? == into;
    if here {
        let st = run(root, &["status", "--porcelain"], None)?;
        if st.code != 0 {
            return Err(format!("git status завершився з кодом {}.", st.code));
        }
        let dirty: Vec<String> = text(&st.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_string)
            .collect();
        if !dirty.is_empty() {
            let detail = shown(&dirty);
            return Err(format!(
                "Гілка '{into}' вибрана, але робоча копія не чиста — у брудний '{into}' не зливаємо. Незакомічені шляхи:\n{detail}\nЗакомітьте або сховайте зміни (git stash) і повторіть, або перейдіть на гілку задачі — тоді злиття лише пересуне '{into}'."
            ));
        }
    } else {
        let wl = run(root, &["worktree", "list", "--porcelain"], None)?;
        if wl.code != 0 {
            return Err(format!(
                "git worktree list завершився з кодом {}: {}",
                wl.code,
                text(&wl.stderr)
            ));
        }
        let wanted = format!("branch refs/heads/{into}");
        if text(&wl.stdout).split('\n').any(|l| l.trim() == wanted) {
            return Err(format!(
                "Гілка '{into}' вибрана в іншому worktree — kit не пересуває гілку під чужою робочою копією. Повторіть злиття там, де '{into}' вибрана, або приберіть той worktree."
            ));
        }
    }

    let old = commit_sha(root, into)?;
    // Гілку дзеркала фіксуємо в SHA один раз: merge-tree і commit-tree -p мусять бачити той самий коміт.
    let branch_sha = commit_sha(root, branch)?;
    let mut mt_args = vec!["merge-tree", "--write-tree", "--name-only", "-z"];
    if allow_unrelated {
        mt_args.push("--allow-unrelated-histories");
    }
    mt_args.extend([old.as_str(), branch_sha.as_str()]);
    let mt = run(root, &mt_args, None)?;
    let out = text(&mt.stdout);
    let fields: Vec<&str> = out.split('\0').collect();
    match mt.code {
        0 => {}
        1 => {
            // -z --name-only: <дерево>\0<шлях>\0…\0\0<повідомлення> — конфліктні шляхи до першого порожнього поля.
            let conflicts: Vec<String> = fields
                .iter()
                .skip(1)
                .take_while(|f| !f.is_empty())
                .map(|f| f.to_string())
                .collect();
            let detail = shown(&conflicts);
            return Err(format!(
                "Злиття {branch} → {into} не вдалося: конфлікт. Нічого не змінено — гілка '{into}' і робоча копія ті самі. Конфліктні шляхи:\n{detail}\nРозв'яжіть вручну: git merge {branch}. Увага: якщо серед змін є перейменування лише регістром не-ASCII імен, ручний git merge на Windows сам відмовить з «would be overwritten» (docs/storage-and-git.md, «Перейменування регістром»)."
            ));
        }
        129 => {
            return Err(format!(
                "git merge-tree не розпізнав --write-tree — потрібен git ≥ 2.38. Оновіть git і повторіть. git: {}",
                text(&mt.stderr)
            ));
        }
        c => {
            return Err(format!(
                "git merge-tree {branch} → {into} завершився з кодом {c}: {}",
                text(&mt.stderr)
            ));
        }
    }
    let tree = fields.first().map(|f| f.trim()).unwrap_or("").to_string();

    // Групи регістру в дереві злиття: merge-tree віддає код 0 і дерево з ОБОМА шляхами, коли перше злиття приносить
    // об'єкт з іншим регістром, ніж у `into`. Блокують лише групи, яких не було в `into` (за набором шляхів).
    let old_groups: HashSet<String> = case_collisions(&tree_paths(root, &old, None)?)
        .iter()
        .map(|g| group_key(g))
        .collect();
    let new_groups: Vec<Vec<String>> = case_collisions(&tree_paths(root, &tree, None)?)
        .into_iter()
        .filter(|g| !old_groups.contains(&group_key(g)))
        .collect();
    if !new_groups.is_empty() {
        let mirror_groups: HashSet<String> = case_collisions(&tree_paths(root, &branch_sha, None)?)
            .iter()
            .map(|g| group_key(g))
            .collect();
        let from_mirror: Vec<&Vec<String>> = new_groups
            .iter()
            .filter(|g| mirror_groups.contains(&group_key(g)))
            .collect();
        let split: Vec<&Vec<String>> = new_groups
            .iter()
            .filter(|g| !mirror_groups.contains(&group_key(g)))
            .collect();
        let mut parts = vec![format!(
            "Злиття {branch} → {into} дало б у гілці '{into}' шляхи, що різняться лише регістром (на NTFS це один файл — виходить фантом). Нічого не змінено — гілка '{into}' і робоча копія ті самі."
        )];
        if !from_mirror.is_empty() {
            parts.push(format!(
                "Групи, які несе сама вершина {branch}:\n{}\nФантом записав у дзеркало kit ≤ 1.3.1. Наступний kit sync нової версії сховища його прибере — тоді повторіть злиття; ремонту історії дзеркала kit не робить.",
                shown_groups(&from_mirror)
            ));
        }
        if !split.is_empty() {
            parts.push(format!(
                "Групи, члени яких розділені між '{into}' і {branch}:\n{}\nРецепт: у гілці '{into}' зніміть старий регістр з індексу — git rm --cached -- <старий шлях> (диск не чіпається, на NTFS це той самий файл), закомітьте БЕЗ --only і повторіть команду.",
                shown_groups(&split)
            ));
        }
        parts.push("(docs/storage-and-git.md, «Перейменування регістром»)".to_string());
        return Err(parts.join("\n"));
    }

    if here {
        check_ignored_overwrites(root, branch, into, &old, &tree)?;
    }

    let ct = run(
        root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &old,
            "-p",
            &branch_sha,
            "-F",
            "-",
        ],
        Some(message.as_bytes()),
    )?;
    if ct.code != 0 {
        return Err(format!(
            "git commit-tree завершився з кодом {}: {}",
            ct.code,
            text(&ct.stderr)
        ));
    }
    let new = text(&ct.stdout).trim().to_string();

    let target = format!("refs/heads/{into}");
    let log_message = format!("kit: {message}");
    let ur = run(
        root,
        &["update-ref", "-m", &log_message, &target, &new, &old],
        None,
    )?;
    if ur.code != 0 {
        return Err(format!(
            "Гілку '{into}' пересунули, поки kit рахував злиття (update-ref з перевіркою старого значення відмовив) — нічого не змінено. Повторіть команду. git: {}",
            text(&ur.stderr)
        ));
    }

    if here {
        let rt = run(root, &["read-tree", "--reset", "-u", "HEAD"], None)?;
        if rt.code != 0 {
            return Err(format!(
                "Коміт злиття {} уже створено і гілку '{into}' пересунуто, але робоча копія не оновилась (git read-tree --reset -u HEAD, код {}: {}). Відновлення — та сама команда: git read-tree --reset -u HEAD (робоча копія була чистою до злиття, тож нічого не втрачається).",
                new.get(..7).unwrap_or(&new),
                rt.code,
                text(&rt.stderr)
            ));
        }
        return Ok(Merge {
            outcome: Outcome::Merged,
            sha: new,
            via: "in-place",
        });
    }
    Ok(Merge {
        outcome: Outcome::Merged,
        sha: new,
        via: "ref",
    })
}

/// `read-tree --reset -u` мовчки перезаписує невідстежуваний ІГНОРОВАНИЙ файл, якщо злиття додає закомічений файл за
/// тим самим шляхом, а `status --porcelain` такого файлу не показує. Перевіряємо до `update-ref`.
fn check_ignored_overwrites(
    root: &Path,
    branch: &str,
    into: &str,
    old: &str,
    tree: &str,
) -> Result<(), String> {
    let da = run(
        root,
        &[
            "diff-tree",
            "-r",
            "-z",
            "--name-only",
            "--no-renames",
            "--diff-filter=A",
            old,
            tree,
        ],
        None,
    )?;
    if da.code != 0 {
        return Err(format!(
            "git diff-tree завершився з кодом {}: {}",
            da.code,
            text(&da.stderr)
        ));
    }
    let added: Vec<String> = text(&da.stdout)
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if added.is_empty() {
        return Ok(());
    }
    // Перетин — без регістру: на NTFS ігнорований x.BIN і доданий x.bin — один файл. Верхні теки для pathspec —
    // фактичні імена в корені (магія icase у pathspec складає лише ASCII).
    let tops_added: HashSet<String> = added
        .iter()
        .map(|a| fold(a.split('/').next().unwrap_or(a)))
        .collect();
    let mut tops: Vec<String> = Vec::new();
    for e in std::fs::read_dir(root).map_err(|e| format!("'{}': {e}", root.display()))? {
        let name = e
            .map_err(|e| format!("'{}': {e}", root.display()))?
            .file_name()
            .to_string_lossy()
            .into_owned();
        if tops_added.contains(&fold(&name)) {
            tops.push(name);
        }
    }
    let mut ignored: HashMap<String, String> = HashMap::new();
    if !tops.is_empty() {
        let mut args: Vec<String> = [
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        args.extend(tops.iter().map(|t| format!(":(literal){t}")));
        let ig = git::run(root, &args, None, true).map_err(|e| e.to_string())?;
        if ig.code != 0 {
            return Err(format!(
                "git ls-files --others --ignored завершився з кодом {}: {}",
                ig.code,
                text(&ig.stderr)
            ));
        }
        for p in text(&ig.stdout).split('\0').filter(|p| !p.is_empty()) {
            ignored.insert(fold(p), p.to_string());
        }
    }
    let mut clash: Vec<String> = Vec::new();
    for path in &added {
        let Some(actual) = ignored.get(&fold(path)) else {
            continue;
        };
        let spec = format!("{tree}:{path}");
        let theirs = run(root, &["rev-parse", &spec], None)?;
        let mine = run(root, &["hash-object", "--no-filters", "--", actual], None)?;
        if theirs.code == 0
            && mine.code == 0
            && text(&theirs.stdout).trim() == text(&mine.stdout).trim()
        {
            continue;
        }
        clash.push(if actual == path {
            path.clone()
        } else {
            format!("{actual} (дзеркало приносить {path})")
        });
    }
    if !clash.is_empty() {
        let detail = shown(&clash);
        return Err(format!(
            "Гілка '{into}' вибрана, але робоча копія не чиста: злиття {branch} → {into} перезаписало б ігноровані невідстежувані файли, які дзеркало приносить закоміченими. Нічого не змінено. Шляхи:\n{detail}\nПеренесіть ці файли (або перейдіть на гілку задачі — тоді злиття лише пересуне '{into}') і повторіть."
        ));
    }
    Ok(())
}
