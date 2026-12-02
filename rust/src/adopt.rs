// `kit adopt` (перенос `tools/commands/adopt.psm1`, ADR-0027 п. 3): гілка задачі приймає версію сховища ЗАМІНОЮ
// ВМІСТУ піддерева джерела, не content-мерджем, але ЗІ ЗЛИТТЯМ ПОРОЖНЬОГО РЕЗУЛЬТАТУ (`git merge -s ours`) заради
// ancestry, на якій `verify` визначає версію сховища.
//
// Сховище — істина в останній інстанції: людина бере артефакт агента, можливо лише ЧАСТИНУ механізмів, і кладе у
// сховище свою версію. Тому агент замінює своє тим, що у сховищі; звичайний merge лишив би в гілці те, що людина
// свідомо не взяла. Злиття `ours` нічого не бере з дерева дзеркала — лише другого предка.
//
// Джерела приймаються ПО ОДНОМУ: кожне — окремий узгоджений коміт; зупинка на другому лишає перше прийнятим, повтор
// для нього — no-op («вже збігається»). Прев'ю (без -Apply) — єдиний момент, коли видно ціну заміни: що прийде зі
// сховища і ЩО ЗНИКНЕ З ГІЛКИ.
//
// Інваріант порядку: усі перевірки git — до першої руйнівної дії (`git reset`, потім `merge -s ours`), поки дерево
// ціле: відкат потребував би `git checkout --`/`restore`, заборонених у спільній робочій копії. Межа кожного
// видалення — `path_safety`; невидима для `git status` робота — зупинка; незакомічене під набором — резервна копія.
//
// Відома відмінність від PowerShell (ADR-0014 п. 7, #196 п. 3): фільтр поставки для резервної копії й рішення
// «лише ancestry» порівнює шляхи в нормалізованій формі (`repo_path::key`: без `./`, з розгорнутими `..`, без
// регістру) — шлях джерела виду `./cf/src` більше не робить фільтр сліпим.

use crate::config::{Context, Truth, select_sources};
use crate::git;
use crate::path_safety::{assert_build_path, assert_safe_work_path, remove_directory};
use crate::storage_branch;
use crate::supply::{self, is_supply_relative_path};
use crate::tree_backup::{self, BackupBounds, DirtyRecord};
use crate::tree_compare;
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const COMMAND: &str = "adopt";

pub struct Options {
    pub workspace: Option<String>,
    pub source: Option<String>,
    pub reference: Option<String>,
    pub apply: bool,
}

/// Вивід команди: stdout — людське й попередження (`WARNING: …`, як `Write-Warning` у `pwsh -File`).
fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn git_out(root: &Path, args: &[&str]) -> Result<git::Output, String> {
    git::run(root, args, None, true).map_err(|e| e.to_string())
}

fn stderr_text(o: &git::Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// `Select-KitAdoptNonSupply` (#59, #196 п. 3): відкидає запис, лише коли ВСІ його шляхи (новий і старий для R/C)
/// лежать у дереві джерела й є поставкою. Фільтр лише ЗВУЖУЄ.
pub fn select_non_supply(records: Vec<DirtyRecord>, repo_path: &str) -> Vec<DirtyRecord> {
    let prefix = crate::repo_path::key(repo_path).ok();
    let is_supply = |p: &str| -> bool {
        let (Some(prefix), Ok(norm)) = (prefix.as_ref(), crate::repo_path::normalize(p)) else {
            return false;
        };
        let folded = crate::case_guard::fold(&norm);
        let rest = if prefix.is_empty() {
            Some(norm.as_str())
        } else if folded.starts_with(&format!("{prefix}/")) {
            // Довжина в байтах після складання регістру може відрізнятися: відрізаємо за кількістю символів.
            let n = prefix.chars().count() + 1;
            norm.char_indices().nth(n).map(|(i, _)| &norm[i..])
        } else {
            None
        };
        rest.is_some_and(is_supply_relative_path)
    };
    records
        .into_iter()
        .filter(|r| {
            std::iter::once(&r.path)
                .chain(r.old_path.iter())
                .any(|p| !is_supply(p))
        })
        .collect()
}

/// `Remove-KitSupplyFromIndex`: знімає з індексу ДОДАНЕ/ЗМІНЕНЕ в теці поставки (диск не чіпає); працює і в стані
/// злиття. Повертає зняті шляхи; якщо після зняття поставка лишилась в індексі — `Err`.
pub fn remove_supply_from_index(root: &Path, supply_path: &str) -> Result<Vec<String>, String> {
    let names = || -> Result<Vec<String>, String> {
        let r = git_out(
            root,
            &[
                "diff",
                "--cached",
                "--name-only",
                "--diff-filter=AM",
                "--",
                supply_path,
            ],
        )?;
        if r.code != 0 {
            return Err(format!(
                "git diff --cached для '{supply_path}' завершився з кодом {}: {}",
                r.code,
                stderr_text(&r)
            ));
        }
        Ok(String::from_utf8_lossy(&r.stdout)
            .split('\n')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect())
    };
    let staged = names()?;
    if staged.is_empty() {
        return Ok(staged);
    }
    let reset = git_out(root, &["reset", "-q", "--", supply_path])?;
    if reset.code != 0 {
        return Err(format!(
            "git reset для '{supply_path}' завершився з кодом {}: {}",
            reset.code,
            stderr_text(&reset)
        ));
    }
    let left = names()?;
    if !left.is_empty() {
        return Err(format!(
            "Поставка вендора лишилась в індексі після git reset: {}.",
            left.join(", ")
        ));
    }
    Ok(staged)
}

fn write_list(title: &str, items: &[String]) {
    const LIMIT: usize = 20;
    if items.is_empty() {
        return;
    }
    say(&format!("  {title} ({}):", items.len()));
    for i in items.iter().take(LIMIT) {
        say(&format!("    {i}"));
    }
    if items.len() > LIMIT {
        say(&format!("    … ще {}", items.len() - LIMIT));
    }
}

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

unsafe extern "system" {
    fn GetLocalTime(time: *mut SystemTime);
}

/// Місцевий час `yyyyMMdd-HHmmss` (`Get-Date -Format`).
fn stamp() -> String {
    let mut t = SystemTime::default();
    // SAFETY: структура належить нам і має розкладку SYSTEMTIME.
    unsafe { GetLocalTime(&mut t) };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// Усі файли під текою (з прихованими, як `Get-ChildItem -Recurse -File -Force`), відносно неї.
fn all_files(dir: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for e in fs::read_dir(dir.join(rel)).map_err(|e| format!("'{}': {e}", dir.display()))? {
        let e = e.map_err(|e| format!("'{}': {e}", dir.display()))?;
        let child = rel.join(e.file_name());
        if e.file_type().map_err(|e| e.to_string())?.is_dir() {
            all_files(dir, &child, out)?;
        } else {
            out.push(child);
        }
    }
    Ok(())
}

/// Чи діє `-text` на шлях джерела (`Test-GitTextPolicy`): питаємо git про файл усередині.
fn text_policy_ok(root: &Path, repo_path: &str) -> Result<bool, String> {
    let probe = format!(
        "{}/Configuration.xml",
        repo_path.replace('\\', "/").trim_end_matches('/')
    );
    let out = git_out(root, &["check-attr", "text", "--", &probe])?;
    let text = String::from_utf8_lossy(&out.stdout);
    if out.code != 0 {
        return Err(format!(
            "git check-attr завершився з кодом {}: {}{}",
            out.code,
            text,
            stderr_text(&out)
        ));
    }
    Ok(text
        .trim_end()
        .rsplit_once("text:")
        .is_some_and(|(_, v)| v.trim() == "unset"))
}

/// Команда: коди 0 (виконано чи нічого приймати) і `Err` — зупинка (код 1).
pub fn run(ctx: &Context, opts: &Options) -> Result<i32, String> {
    let root = PathBuf::from(&ctx.repo_root);
    let sources = select_sources(
        ctx,
        opts.workspace.as_deref(),
        opts.source.as_deref(),
        &[Truth::Storage],
    )?;
    if sources.is_empty() {
        say(
            "У маніфесті (з урахуванням -Workspace/-Source) немає джерел із truth: storage — приймати нічого.",
        );
        return Ok(0);
    }
    for src in sources {
        adopt_source(ctx, &root, src, opts)?;
    }
    Ok(0)
}

fn adopt_source(
    ctx: &Context,
    root: &Path,
    src: &crate::config::preflight::Source,
    opts: &Options,
) -> Result<(), String> {
    let mirror = opts
        .reference
        .clone()
        .filter(|r| !r.is_empty())
        .or_else(|| src.branch.clone())
        .unwrap_or_default();
    if !storage_branch::branch_exists(root, &mirror)? {
        if storage_branch::remote_only(root, &mirror)? {
            return Err(format!(
                "Локальної гілки '{mirror}' немає, але є origin/{mirror}. Відновіть дзеркало: {}, і повторіть adopt.",
                storage_branch::restore_mirror_step(&mirror)
            ));
        }
        return Err(format!(
            "Гілки '{mirror}' немає — дзеркало ще не створено. Спершу: kit sync -Source {} -Apply.",
            src.key
        ));
    }

    say("");
    say(&format!(
        "Джерело: {}/{}  ·  приймаємо з: {mirror}",
        src.workspace, src.key
    ));

    let adopt_root = root.join("build").join("adopt");
    let work_dir = adopt_root.join(&src.key);
    assert_build_path(
        &work_dir,
        &adopt_root,
        root,
        &format!("робоча тека adopt {}", src.key),
    )?;
    remove_directory(&work_dir)?;
    fs::create_dir_all(&work_dir).map_err(|e| format!("'{}': {e}", work_dir.display()))?;

    let mirror_dir = work_dir.join("mirror");
    assert_build_path(
        &mirror_dir,
        &root.join("build"),
        root,
        "тека вивантаження дерева git",
    )?;
    remove_directory(&mirror_dir)?;
    git::export_tree(root, &mirror, &src.repo_path, &mirror_dir).map_err(|e| e.to_string())?;

    // TreeDir — РОБОЧА КОПІЯ, не експорт гілки: замінюється саме вона, і незакомічене зникне так само.
    let tree_dir = PathBuf::from(&src.full_path);
    let rel_set: BTreeSet<String> = tree_compare::relative_files(&mirror_dir)?
        .into_iter()
        .chain(tree_compare::relative_files(&tree_dir)?)
        .collect();
    let rel_list: Vec<String> = rel_set.into_iter().collect();
    let binary = tree_compare::binary_paths(root, &src.repo_path, &rel_list)?;
    let diff = tree_compare::compare_trees(&mirror_dir, &tree_dir, &binary)?;

    let incoming: Vec<String> = diff
        .content
        .iter()
        .chain(diff.only_in_dump.iter())
        .cloned()
        .collect();
    say(&format!(
        "  Побайтово рівних: {} із {}",
        diff.equal, diff.total
    ));
    // CrOnly — окремим рядком: зламана політика тексту (docs/text-policy.md), заголовок як у verify.
    write_list(
        "лише CR (зіпсована політика тексту — docs/text-policy.md)",
        &diff.cr_only,
    );
    write_list(&format!("прийде зі сховища ({mirror})"), &incoming);
    write_list(
        "ЗНИКНЕ з гілки — робота, яку людина у сховище не взяла",
        &diff.only_in_tree,
    );

    let equal_to_mirror =
        incoming.is_empty() && diff.only_in_tree.is_empty() && diff.cr_only.is_empty();

    // Вміст уже дорівнює дзеркалу (закомічене + незакомічене, #41): лишається ancestry і, якщо незакомічене рівне
    // дзеркалу, його коміт. Резервна копія зайва.
    let mut ancestry_only = false;
    if equal_to_mirror {
        let is_anc = git_out(root, &["merge-base", "--is-ancestor", &mirror, "HEAD"])?;
        let dirty_eq = select_non_supply(
            tree_backup::dirty_records(root, &src.repo_path)?,
            &src.repo_path,
        );
        if is_anc.code == 0 && dirty_eq.is_empty() {
            if opts.apply {
                say("  Дерево вже збігається з дзеркалом — заміняти нічого.");
            } else {
                say("  Дерево вже збігається з дзеркалом.");
            }
            return Ok(());
        }
        ancestry_only = true;
        say(
            "  Вміст уже дорівнює дзеркалу — буде лише злиття ancestry (файли не чіпаються, резервної копії немає).",
        );
    }

    if !opts.apply {
        if ancestry_only {
            say("  Це попередній перегляд. Запис ancestry — з -Apply.");
        } else {
            say(
                "  Це попередній перегляд. Заміна — з -Apply (дерево джерела буде переписане вмістом дзеркала).",
            );
        }
        return Ok(());
    }

    let ws = ctx
        .workspaces
        .iter()
        .find(|w| w.path == src.workspace)
        .ok_or_else(|| format!("воркспейсу '{}' немає в контексті", src.workspace))?;
    let ws_full = PathBuf::from(&ws.full_path);

    // Перша перевірка git — трейлер Storage-Version на вершині дзеркала.
    let version = storage_branch::last_storage_version(root, &mirror)
        .map_err(|e| {
            // Текст «гілку писав не sync» — лише для трейлера; збій git — дослівно (`Get-KitStorageBranchLastVersion`).
            if e.starts_with("Вершина ") {
                format!("Вершина гілки {mirror} не має числового трейлера Storage-Version: — гілку писав не sync. Розбір: kit check.")
            } else {
                e
            }
        })?
        .ok_or_else(|| format!("Гілки '{mirror}' немає."))?;

    // -text на шляху джерела: інакше git застосує core.autocrlf/safecrlf машини вже ПІСЛЯ стирання дерева.
    if !text_policy_ok(root, &src.repo_path)? {
        return Err(format!(
            "Дерево '{0}' не виведено з-під конверсії кінців рядків — adopt зупиняється до стирання дерева. Додайте в .gitattributes рядок '{0}/** -text' окремим комітом (docs/text-policy.md) і повторіть adopt.",
            src.repo_path
        ));
    }

    // Поставка вендора в індексі АБО в HEAD — зупинка: її зняття з відстеження — окремий коміт людини.
    let supply_rel = format!(
        "{}/{}",
        src.repo_path.replace('\\', "/").trim_end_matches('/'),
        supply::RELATIVE_PATH
    );
    let tracked = git_out(root, &["ls-files", "--", &supply_rel])?;
    if tracked.code != 0 {
        return Err(format!(
            "git ls-files для '{supply_rel}' завершився з кодом {}: {}",
            tracked.code,
            stderr_text(&tracked)
        ));
    }
    let mut in_head_out = String::new();
    if git_out(root, &["rev-parse", "-q", "--verify", "HEAD"])?.code == 0 {
        let in_head = git_out(
            root,
            &["ls-tree", "-r", "--name-only", "HEAD", "--", &supply_rel],
        )?;
        if in_head.code != 0 {
            return Err(format!(
                "git ls-tree HEAD для '{supply_rel}' завершився з кодом {}: {}",
                in_head.code,
                stderr_text(&in_head)
            ));
        }
        in_head_out = String::from_utf8_lossy(&in_head.stdout).into_owned();
    }
    if !String::from_utf8_lossy(&tracked.stdout).trim().is_empty() || !in_head_out.trim().is_empty()
    {
        return Err(format!(
            "Поставка вендора відстежується git ('{supply_rel}') — adopt зупиняється до стирання дерева: її .cf не має потрапляти в коміт, а видалення поставки adopt не комітить. Зніміть її з відстеження ОКРЕМИМ комітом до adopt (файли на диску лишаться): git rm -r --cached -- '{supply_rel}' , потім git commit -m <повідомлення> (без шляхів; якщо в індексі застейджено ще щось — спершу розберіться з цим), і повторіть adopt."
        ));
    }

    // Невидима для git status робота під набором — зупинка ДО першого руйнівного кроку.
    let invisible: Vec<(String, tree_backup::InvisibleWork)> =
        tree_backup::invisible_work(root, &src.repo_path)?
            .into_iter()
            .map(|r| (src.key.clone(), r))
            .collect();
    if !invisible.is_empty() {
        return Err(tree_backup::format_invisible_work_stop(
            COMMAND,
            &invisible,
            "adopt-backup",
            "Теку набору не чіпано, злиття не почато.",
        ));
    }

    // Незакомічене ПОЗА шляхом джерела — зупинка: коміт нижче фіксує ВЕСЬ індекс (партійний коміт під час merge git
    // забороняє), тож чужа зміна поза шляхом поїхала б у наш коміт непомітно.
    let src_prefix = format!(
        "{}/",
        src.repo_path.replace('\\', "/").trim_end_matches('/')
    );
    let outside: Vec<DirtyRecord> = tree_backup::dirty_records(root, ".")?
        .into_iter()
        .filter(|r| {
            !r.path.starts_with(&src_prefix)
                || r.old_path
                    .as_ref()
                    .is_some_and(|o| !o.starts_with(&src_prefix))
        })
        .collect();
    if !outside.is_empty() {
        let mut paths: Vec<&str> = Vec::new();
        for r in &outside {
            if !paths.contains(&r.path.as_str()) {
                paths.push(&r.path);
            }
        }
        return Err(format!(
            "У робочій копії є незакомічені зміни ПОЗА шляхом джерела '{}' — adopt зупиняється, не діставшись Remove-Item. Коміт заміни нижче йде через git merge (ancestry), а партійний коміт під час злиття git забороняє — плаский коміт забрав би ці шляхи непомітно. Закомітьте їх або приберіть (НЕ git checkout --/restore/stash/clean — спільна робоча копія, CLAUDE.md) і повторіть adopt. Шляхи:\n{}",
            src.repo_path,
            paths.join("\n")
        ));
    }

    // Страховка перед знищенням: копія лягає у гітігноровану build/-теку воркспейсу.
    let dirty = select_non_supply(
        tree_backup::dirty_records(root, &src.repo_path)?,
        &src.repo_path,
    );
    let mut backup_dir: Option<PathBuf> = None;
    if !dirty.is_empty() && !ancestry_only {
        let owned = ws_full.join(&ws.project.work_path);
        let dir = owned
            .join("adopt-backup")
            .join(format!("{}-{}", src.key, stamp()));
        let bounds = BackupBounds {
            repo_root: root,
            must_be_under: &ws_full,
            owned_root: Some(&owned),
        };
        for w in tree_backup::backup_dirty_files(&bounds, &src.repo_path, &dirty, &dir)? {
            say(&format!("WARNING: {w}"));
        }
        say(&format!(
            "  {} незакомічених змін — копія перед заміною у {}",
            dirty.len(),
            dir.display()
        ));
        backup_dir = Some(dir);
    }

    // git reset -- <шлях джерела> ПЕРЕД merge: `merge -s ours` відмовляє на будь-якій застейдженій зміні. reset
    // повертає лише індекс; поза шляхом застейдженого вже немає (guard вище).
    let reset = git_out(root, &["reset", "-q", "--", &src.repo_path])?;
    if reset.code != 0 {
        return Err(format!(
            "git reset для '{}' завершився з кодом {}: {}",
            src.repo_path,
            reset.code,
            stderr_text(&reset)
        ));
    }
    // --no-ff: інакше fast-forward без другого предка; --allow-unrelated-histories: storage/* — orphan.
    let merge = git_out(
        root,
        &[
            "merge",
            "--no-commit",
            "--no-ff",
            "-s",
            "ours",
            "--allow-unrelated-histories",
            &mirror,
        ],
    )?;
    if merge.code != 0 {
        return Err(format!(
            "git merge -s ours '{mirror}' у '{}' не вдався (код {}): {}{}",
            src.repo_path,
            merge.code,
            String::from_utf8_lossy(&merge.stdout),
            stderr_text(&merge)
        ));
    }
    // "Already up to date": MERGE_HEAD немає — ancestry вже правильна, звичайний коміт без злиття.
    let via_merge = git_out(root, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])?.code == 0;

    let message = format!("adopt: {} ← {mirror} (версія {version})", src.key);
    let replaced = replace_tree(
        root,
        src,
        &ws_full,
        &mirror_dir,
        &supply_rel,
        ancestry_only,
        &message,
    );
    if let Err(original) = replaced {
        if !via_merge {
            return Err(original);
        }
        // Зрив ПІСЛЯ `git merge --no-commit`: MERGE_HEAD прибрати; код abort перевіряється.
        let abort = git_out(root, &["merge", "--abort"])?;
        if abort.code != 0 {
            return Err(format!(
                "Заміна дерева '{}' впала ПІСЛЯ успішного git merge -s ours, і відкіт (git merge --abort) ТЕЖ не вдався (код {}: {}) — репозиторій лишається в незавершеному стані злиття, розберіться вручну: git status. Початкова помилка: {original}",
                src.repo_path,
                abort.code,
                stderr_text(&abort)
            ));
        }
        let backup = backup_dir.map_or_else(
            || "її не було — дерево було чисте".to_string(),
            |d| d.display().to_string(),
        );
        return Err(format!(
            "Заміна дерева '{}' впала ПІСЛЯ успішного git merge -s ours — злиття відкочено (git merge --abort), АЛЕ саме дерево джерела могло лишитись частково стертим: git merge --abort не відновлює файли, видалені напряму. Резервна копія незакомiченого: {backup}. Повний зміст дзеркала цілий у: {}. Відновіть дерево звідти вручну, тоді повторіть adopt. Початкова помилка: {original}",
            src.repo_path,
            mirror_dir.display()
        ));
    }

    say(&format!(
        "  Замінено: прийшло {}, зникло {}. Коміт: {message}",
        incoming.len(),
        diff.only_in_tree.len()
    ));
    Ok(())
}

/// Руйнівна частина після злиття: стирання дерева (крім поставки), копія дзеркала, індекс піддерева наново, коміт.
fn replace_tree(
    root: &Path,
    src: &crate::config::preflight::Source,
    ws_full: &Path,
    mirror_dir: &Path,
    supply_rel: &str,
    ancestry_only: bool,
    message: &str,
) -> Result<(), String> {
    let tree = PathBuf::from(&src.full_path);
    // Межа перед стиранням дерева людини — воркспейс, не весь репозиторій.
    assert_safe_work_path(
        &tree,
        ws_full,
        root,
        None,
        &format!("дерево джерела {}", src.key),
    )?;
    if !ancestry_only {
        supply::clear_tree_except_supply(&tree, ws_full, root, None)?;
        // Пофайлово: тека Ext може вже існувати (у ній поставка), а рекурсивна копія теки в наявну кладе її всередину.
        let mut files = Vec::new();
        all_files(mirror_dir, Path::new(""), &mut files)?;
        for rel in files {
            let rel_text = rel.to_string_lossy().replace('\\', "/");
            // Дзеркало версії ≤1.2.0 може нести .cf поставки: локальну поставку воно не перезаписує.
            if is_supply_relative_path(&rel_text) {
                continue;
            }
            let dest = tree.join(&rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("'{}': {e}", parent.display()))?;
            }
            fs::copy(mirror_dir.join(&rel), &dest)
                .map_err(|e| format!("'{}': {e}", dest.display()))?;
        }
    }

    // Індекс піддерева — наново з диска: rm --cached, тоді add -A -f (поставка — :(exclude) завжди).
    let rm = git_out(
        root,
        &[
            "rm",
            "-r",
            "-q",
            "--cached",
            "--ignore-unmatch",
            "--",
            &src.repo_path,
        ],
    )?;
    if rm.code != 0 {
        return Err(format!(
            "git rm --cached для '{}' завершився з кодом {}: {}",
            src.repo_path,
            rm.code,
            stderr_text(&rm)
        ));
    }
    let exclude = format!(":(exclude){supply_rel}");
    let add = git_out(
        root,
        &[
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.safecrlf=false",
            "add",
            "-A",
            "-f",
            "--",
            &src.repo_path,
            &exclude,
        ],
    )?;
    if add.code != 0 {
        return Err(format!(
            "git add для '{}' завершився з кодом {}: {}",
            src.repo_path,
            add.code,
            stderr_text(&add)
        ));
    }
    // Після add поставки в індексі бути не може: НЕ зупинка (abort стер би застейджений .cf з диска) — знімаємо.
    let staged = remove_supply_from_index(root, supply_rel)?;
    if !staged.is_empty() {
        say(&format!(
            "WARNING: Поставка вендора потрапила в індекс (правило .gitignore з негацією?) — знято з індексу, файли на диску цілі: {}",
            staged.join(", ")
        ));
    }
    crate::case_guard::assert_index_matches_disk(root, &src.repo_path)?;

    // Коміт індексу як є: партійний коміт під час злиття git забороняє, а `--only` воскрешає фантом регістру.
    let commit = git_out(root, &["commit", "-m", message])?;
    if commit.code != 0 {
        return Err(format!(
            "Коміт заміни не вдався (код {}): {}",
            commit.code,
            stderr_text(&commit)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(status: &str, path: &str, old: Option<&str>) -> DirtyRecord {
        DirtyRecord {
            status: status.to_string(),
            path: path.to_string(),
            old_path: old.map(str::to_string),
        }
    }

    #[test]
    fn supply_filter_drops_only_all_supply_records() {
        let records = vec![
            rec("??", "ws/cf/Ext/ParentConfigurations/V.cf", None),
            rec("??", "ws/cf/Other.xml", None),
            // R/C: поставка лише один зі шляхів — запис лишається.
            rec(
                "R ",
                "ws/cf/Ext/ParentConfigurations/V.cf",
                Some("ws/cf/Old.xml"),
            ),
            // R/C: обидва шляхи — поставка: запис відкидається.
            rec(
                "R ",
                "ws/cf/Ext/ParentConfigurations/B.cf",
                Some("ws/cf/Ext/ParentConfigurations/A.cf"),
            ),
        ];
        let kept = select_non_supply(records, "ws/cf");
        let paths: Vec<&str> = kept.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["ws/cf/Other.xml", "ws/cf/Ext/ParentConfigurations/V.cf"]
        );
    }

    #[test]
    fn supply_filter_normalizes_source_path() {
        // #196 п. 3: шлях джерела з `./` і `..` — фільтр не сліпий.
        for repo_path in ["ws/./cf", "./ws/cf/", "ws/x/../cf", "WS/CF"] {
            let kept = select_non_supply(
                vec![rec("??", "ws/cf/Ext/ParentConfigurations/V.cf", None)],
                repo_path,
            );
            assert!(kept.is_empty(), "{repo_path}");
        }
        // Контроль: поставка іншого дерева не відкидається.
        let kept = select_non_supply(
            vec![rec("??", "ws/other/Ext/ParentConfigurations/V.cf", None)],
            "ws/cf",
        );
        assert_eq!(kept.len(), 1);
    }
}
