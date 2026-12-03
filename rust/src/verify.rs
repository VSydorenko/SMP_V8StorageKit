// `kit verify` (перенос `tools/commands/verify.psm1`, ADR-0027 п. 3, #240): інваріант «<ref> ≡ сховище» — дерево <ref>
// за шляхом джерела проти канонічного дампу зі сховища на версії з merge-base. Без `-Apply` нічого не змінює в git;
// з `-Apply` робить звірочний коміт (злиття дзеркала в <ref>). База агента ЗСУВАЄТЬСЯ на версію сховища — це контракт
// verify (UpdateCfg), тому для кожного зсунутого набору друкується крок вирівнювання (push force:true) навіть тоді,
// коли пізніша стадія кинула помилку. Поведінка, тексти, коди виходу — як у PowerShell-версії (дефектів не виправляємо).
//
// -Ref читається в sha ОДИН раз: усі читання дерева й версія дивляться на той самий коміт; людині показується ім'я.
// Усі перевірки git — до першого звернення до платформи. Платформу запускає лише модуль `platform`, git — `git`,
// раннер — `runner`.

use crate::case_guard::case_collisions;
use crate::config::agent_base::{AgentBase, InfobaseKind};
use crate::config::{Context, Source, Truth, Workspace, select_sources};
use crate::git;
use crate::git_merge::{current_branch, merge_branch_into, on_main_branch};
use crate::path_safety::{assert_build_path, remove_directory};
use crate::platform::{self, CheckoutError, Designer, Repository, Target};
use crate::runner;
use crate::storage_branch::{self, VerifyVersion};
use crate::tree_compare::{self, Diff, is_comparable_relative_path};
use crate::unica;
use crate::unica_step::{
    AlignOp, AlignStep, NextStep, align_step, write_align_step, write_align_stops,
};
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const COMMAND: &str = "verify";

pub struct Options {
    pub workspace: Option<String>,
    pub source: Option<String>,
    pub apply: bool,
    pub reference: Option<String>,
    /// Явна версія сховища замість версії з трейлера — для розслідувань.
    pub version: Option<u64>,
    /// Шлях до раннера Уніки; порожній — із реєстру плагінів.
    pub runner_path: Option<PathBuf>,
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// `Write-KitDiffList`: до 20 рядків, далі «… ще N».
fn write_list(title: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    say(&format!("  {title} ({}):", items.len()));
    for i in items.iter().take(20) {
        say(&format!("    {i}"));
    }
    if items.len() > 20 {
        say(&format!("    … ще {}", items.len() - 20));
    }
}

/// `Get-KitPlatformVersionFromPath`: `<корінь>\<версія>\bin\1cv8.exe` → `<версія>`.
pub fn platform_version_from_path(path: &Path) -> String {
    path.parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `Get-KitRunnerFailureText`: `data.message` дослівно; запасний — `error.message`.
fn runner_failure_text(env: &runner::Envelope) -> String {
    if let Some(m) = env.data.get("message").and_then(|m| m.as_str())
        && !m.is_empty()
    {
        return m.to_string();
    }
    if let Some(m) = env.error.as_ref().and_then(|e| e.message.clone()) {
        return m;
    }
    "(раннер не пояснив причини)".to_string()
}

/// `Get-KitAgentPlatform`: платформа, яку раннер вибрав для воркспейсу (`data.selected.designer.path`).
pub(crate) fn agent_platform(runner_path: &Path, dir: &Path) -> Result<PathBuf, String> {
    let env = runner::run(runner_path, dir, &[OsStr::new("platforms")], None)
        .map_err(|e| e.to_string())?;
    if !env.ok {
        return Err(format!(
            "Раннер не визначив платформу для воркспейсу {}: {}",
            dir.display(),
            runner_failure_text(&env)
        ));
    }
    let path = env
        .data
        .get("selected")
        .and_then(|s| s.get("designer"))
        .and_then(|d| d.get("path"))
        .and_then(|p| p.as_str())
        .unwrap_or("");
    if path.trim().is_empty() {
        return Err(format!(
            "Раннер відповів ok, але без data.selected.designer.path: платформу для воркспейсу {} не вибрано.",
            dir.display()
        ));
    }
    Ok(PathBuf::from(path))
}

/// `Invoke-KitAgentRelease`: відпускає базу агента; `released:false` — норма.
pub(crate) fn agent_release(runner_path: &Path, dir: &Path) -> Result<(), String> {
    let env = runner::run(
        runner_path,
        dir,
        &[OsStr::new("agent"), OsStr::new("release")],
        None,
    )
    .map_err(|e| e.to_string())?;
    if !env.ok {
        return Err(format!(
            "Раннер не виконав agent release для воркспейсу {}: {}",
            dir.display(),
            runner_failure_text(&env)
        ));
    }
    if env.data.get("released").is_none() {
        return Err(format!(
            "Відповідь раннера на agent release ok, але без data.released: {}",
            env.raw
        ));
    }
    Ok(())
}

/// `Get-KitRunnerPath`: раннер із встановленої Уніки.
pub(crate) fn installed_runner(root: &Path) -> Result<PathBuf, String> {
    let registry = unica::default_registry()
        .ok_or_else(|| "Раннер не знайдено: домашню теку не визначено.".to_string())?;
    runner::installed_runner(&registry, Some(root))
}

/// `Get-KitSourceInfobase`: база, у якій виконуються платформні операції джерела, — база агента воркспейсу.
/// Запобіжник «це не дев-база людини» несе `config::agent_base`; фолбеку на порожню ІБ немає навмисно.
pub(crate) fn source_infobase<'a>(
    ctx: &'a Context,
    src: &Source,
) -> Result<(&'a Workspace, AgentBase), String> {
    let ws = ctx
        .workspaces
        .iter()
        .find(|w| w.path.to_lowercase() == src.workspace.to_lowercase())
        .ok_or_else(|| {
            format!(
                "Воркспейсу '{}' немає в контексті маніфесту — джерело '{}' нікуди не прив'язане.",
                src.workspace, src.key
            )
        })?;
    let Some(base) = crate::config::agent_base(ctx, ws)? else {
        return Err(crate::config::agent_base_missing_message(&ws.path));
    };
    if base.kind == InfobaseKind::File && !base.exists {
        return Err(format!(
            "Бази агента воркспейсу '{}' ще немає на диску ({}), а джерело '{}' (truth: storage) вивантажується в контексті базової конфігурації. Спершу v8storagekit:infobase-agent (kit provision -Workspace {} -Apply і надрукований ним крок), тоді повторіть команду.",
            ws.path,
            base.path.clone().unwrap_or_default(),
            src.key,
            ws.path
        ));
    }
    Ok((ws, base))
}

struct Planned<'a> {
    src: &'a Source,
    ws: &'a Workspace,
    info: VerifyVersion,
    agent: AgentBase,
    version: u64,
}

/// Версія сховища для гілки дзеркала за ЗАФІКСОВАНИМ sha (`-Ref` читається один раз): ім'я `reference` лише для
/// тексту зупинок — гілка могла зрушити після фіксації, а версія й merge-base мусять лишитись тими самими.
pub fn version_for(
    root: &Path,
    reference: &str,
    ref_sha: &str,
    branch: &str,
) -> Result<VerifyVersion, String> {
    storage_branch::verify_version(root, ref_sha, branch).map_err(|m| {
        // Бібліотека називає у текстах sha: префікс лише до тих, що його містять, тобто стосуються -Ref.
        if m.contains(ref_sha) {
            format!("-Ref '{reference}' (коміт {ref_sha}): {m}")
        } else {
            m
        }
    })
}

pub fn run(ctx: &Context, opts: &Options) -> Result<i32, String> {
    let mut next = NextStep::default();
    let mut align_steps: Vec<AlignStep> = Vec::new();
    let result = run_inner(ctx, opts, &mut next, &mut align_steps);
    // ЗУПИНКА — останніми, і незалежно від помилки: збій у пізнішому наборі не мусить губити крок, який агентові
    // вже потрібен від попередніх наборів. Код виходу не змінюється.
    write_align_stops(&align_steps, &mut next, &say);
    let action = result?;
    if let Some(line) = next.line() {
        say(&line);
    }
    Ok(if action { 4 } else { 0 })
}

fn run_inner(
    ctx: &Context,
    opts: &Options,
    next: &mut NextStep,
    align_steps: &mut Vec<AlignStep>,
) -> Result<bool, String> {
    let root = PathBuf::from(&ctx.repo_root);
    let reference = opts
        .reference
        .clone()
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| ctx.main_branch.clone());
    // Ім'я -Ref читається один раз у sha: усі читання дерева й версія мають дивитись на ТОЙ САМИЙ коміт.
    let probe = format!("{reference}^{{commit}}");
    let rev = git::run(
        &root,
        &["rev-parse", "--verify", "--quiet", &probe],
        None,
        true,
    )
    .map_err(|e| e.to_string())?;
    if rev.code != 0 {
        return Err(format!(
            "-Ref '{reference}' не вказує на коміт цього репозиторію."
        ));
    }
    let ref_sha = String::from_utf8_lossy(&rev.stdout).trim().to_string();

    let sources = select_sources(
        ctx,
        opts.workspace.as_deref(),
        opts.source.as_deref(),
        &[Truth::Storage],
    )?;
    if sources.is_empty() {
        say(
            "У маніфесті (з урахуванням -Workspace/-Source) немає джерел із truth: storage — звіряти нічого.",
        );
        return Ok(false);
    }

    // Fetch нічого не змінює, а без нього дзеркало, що відстало від origin, читається як «сховище попереду».
    // Таймаути обов'язкові: ключ під passphrase без агента підвісив би git НАЗАВЖДИ; BatchMode=yes — швидка помилка.
    let fetch = git::run(
        &root,
        &[
            "-c",
            "core.sshCommand=ssh -o BatchMode=yes -o ConnectTimeout=5",
            "-c",
            "http.lowSpeedLimit=1000",
            "-c",
            "http.lowSpeedTime=10",
            "fetch",
            "--quiet",
            "--no-tags",
            "origin",
        ],
        None,
        true,
    )
    .map_err(|e| e.to_string())?;
    if fetch.code != 0 {
        say(&format!(
            "  УВАГА: git fetch origin не вдався (код {}) — стан origin може бути застарілим.",
            fetch.code
        ));
    }

    // Усі перевірки git — до першого звернення до платформи: зупинки дешеві, платформа — ні.
    let mut plan: Vec<Planned> = Vec::new();
    for src in sources {
        let branch = src.branch.clone().unwrap_or_default();
        let info = version_for(&root, &reference, &ref_sha, &branch)?;
        let storage = src.storage_path.clone().unwrap_or_default();
        if storage.is_empty() || !Path::new(&storage).exists() {
            return Err(format!(
                "Каталог сховища не знайдено: {storage}. Перевизначте його в v8storagekit.local.yaml під storages: {}.",
                src.key
            ));
        }
        // Дамп — у базі агента, не в тимчасовій ІБ зі стабом: обидва боки порівняння мають один контекст серіалізації.
        let (ws, agent) = source_infobase(ctx, src)?;
        let version = opts.version.unwrap_or(info.version);
        plan.push(Planned {
            src,
            ws,
            info,
            agent,
            version,
        });
    }

    // Шлях раннера резолвиться ліниво — після плану; платформа визначається раз на воркспейс.
    let mut runner_path: Option<PathBuf> = opts.runner_path.clone();
    let mut platform_by_ws: HashMap<String, PathBuf> = HashMap::new();
    let mut any_action = false;
    for item in &plan {
        let mut shifted = false;
        let r = verify_one(
            opts,
            &root,
            &reference,
            &ref_sha,
            item,
            &mut runner_path,
            &mut platform_by_ws,
            &mut shifted,
            next,
        );
        // Крок для зсунутого набору — і тоді, коли пізніша стадія кинула помилку: база агента вже тримає версію
        // сховища, а git — іншу. OnMainBranch — за ПОТОЧНОЮ гілкою, не за -Ref.
        if shifted {
            let on_main = on_main_branch(&root, &ctx.main_branch);
            let step = align_step(&ctx.repo_root, item.src, on_main, &ctx.main_branch, &say);
            write_align_step(&step, next, &say);
            let current = current_branch(&root).unwrap_or_default();
            if step.op != AlignOp::Blocked && current != reference {
                say(&format!(
                    "  Увага: '{reference}' не є поточною гілкою робочої копії ('{current}'). Крок вище вантажить у базу агента робоче дерево, а не '{reference}' — виконайте його зараз (база вже зрушена), а коли '{reference}' стане робочим деревом (злиття PR і pull / switch), звичайний push довантажить його."
                ));
            }
            align_steps.push(step);
        }
        any_action |= r?;
    }
    Ok(any_action)
}

#[allow(clippy::too_many_arguments)]
fn verify_one(
    opts: &Options,
    root: &Path,
    reference: &str,
    ref_sha: &str,
    item: &Planned,
    runner_path: &mut Option<PathBuf>,
    platform_by_ws: &mut HashMap<String, PathBuf>,
    shifted: &mut bool,
    next: &mut NextStep,
) -> Result<bool, String> {
    let (src, vv, ver, agent) = (item.src, &item.info, item.version, &item.agent);
    let branch = src.branch.clone().unwrap_or_default();
    say("");
    say(&format!(
        "Джерело:  {}/{}  ·  ref: {reference}  ·  версія сховища: {ver} (merge-base {})",
        src.workspace,
        src.key,
        short(&vv.commit)
    ));
    if !vv.newer.is_empty() {
        let list: Vec<String> = vv.newer.iter().map(u64::to_string).collect();
        say(&format!(
            "  На {branch} після злитої версії є: {} — сховище попереду '{reference}'.",
            list.join(", ")
        ));
    }

    let verify_root = root.join("build").join("verify");
    let work_dir = verify_root.join(&src.key);
    assert_build_path(
        &work_dir,
        &verify_root,
        root,
        &format!("робоча тека verify {}", src.key),
    )?;
    remove_directory(&work_dir)?;
    fs::create_dir_all(&work_dir).map_err(|e| format!("'{}': {e}", work_dir.display()))?;

    let ib = agent.ib_switch.clone();
    if runner_path.is_none() {
        *runner_path = Some(installed_runner(root)?);
    }
    let runner_exe = runner_path.clone().unwrap_or_default();
    if !platform_by_ws.contains_key(&agent.workspace) {
        let p = agent_platform(&runner_exe, &item.ws.project.directory)?;
        platform_by_ws.insert(agent.workspace.clone(), p);
    }
    let v8_path = platform_by_ws
        .get(&agent.workspace)
        .cloned()
        .unwrap_or_default();
    say(&format!(
        "  Платформа:  {} (обрав раннер)",
        platform_version_from_path(&v8_path)
    ));
    // agent release — перед кожною пакетною операцією в базі агента; released:false — норма.
    agent_release(&runner_exe, &item.ws.project.directory)?;
    say(&format!("  База агента ({ib}), версія зі сховища, дамп..."));

    // Від цього місця база агента може тримати версію зі сховища (UpdateCfg усередині виклику): набір зсунутий.
    *shifted = true;
    let designer = Designer {
        v8_path: &v8_path,
        ib_switch: &ib,
        user: &agent.user,
        password: agent.password.expose(),
    };
    let storage_path = src.storage_path.clone().unwrap_or_default();
    let storage_user = src.storage_user.clone().unwrap_or_default();
    let repo = Repository {
        path: &storage_path,
        user: &storage_user,
        password: src.storage_password.expose(),
    };
    let root_text = root.to_string_lossy().into_owned();
    let target = Target {
        key: &src.key,
        workspace: &src.workspace,
        repo_root: &root_text,
        is_extension: src.type_name == "EXTENSION",
    };
    let dump_dir = work_dir.join("dump");
    let dump_count = platform::checkout_version(
        &designer, &repo, &target, ver, &dump_dir, &work_dir, root,
    )
    .map_err(|e| match e {
        // Власний текст verify на розпізнаваному збої вивантаження, БЕЗ порад sync (-SkipVersion):
        // verify нічого не переносить, а звірка на версії, яку основна платформа не вивантажує, неможлива.
        CheckoutError::DumpFailed {
            platform_path,
            output,
            ..
        } => format!(
            "Версію {ver} основна платформа {} не вивантажує — verify на ній неможливий. Звірте наступну версію (-Version) або вершину, вивантажену основною платформою. Платформа відповіла: {output}",
            platform_version_from_path(Path::new(&platform_path))
        ),
        CheckoutError::Other(m) => m,
    })?;

    let tree_dir = work_dir.join("tree");
    assert_build_path(
        &tree_dir,
        &root.join("build"),
        root,
        "тека вивантаження дерева git",
    )?;
    remove_directory(&tree_dir)?;
    let tree_count =
        git::export_tree(root, ref_sha, &src.repo_path, &tree_dir).map_err(|e| e.to_string())?;
    say(&format!(
        "  Файлів: у дампі {dump_count}, у дереві '{reference}' {tree_count}"
    ));

    // Групи регістру — з ПЕРЕЛІКУ git, не з диска: на NTFS члени групи вже злились в один файл при експорті.
    // Запобіжник лічильника: інша розбіжність між переліком і текою дерева — файлова система з'їла шляхи з невідомої
    // причини, і вердикт був би неправдою.
    let prefix = src
        .repo_path
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    let tree_rel: Vec<String> = tree_compare::tree_paths(root, ref_sha, Some(&prefix))?
        .iter()
        .map(|p| {
            p.get(prefix.len()..)
                .unwrap_or("")
                .trim_start_matches('/')
                .to_string()
        })
        .filter(|r| is_comparable_relative_path(r))
        .collect();
    let collisions = case_collisions(&tree_rel);
    let collapsed: usize = collisions.iter().map(|g| g.len() - 1).sum();
    let on_disk = tree_compare::relative_files(&tree_dir)?.len();
    if on_disk != tree_rel.len() - collapsed {
        return Err(format!(
            "Дерево '{reference}' після експорту має {on_disk} файл(ів), а з переліку git очікувалось {} (з поправкою на {} груп(и) регістр-дублікатів) — файлова система втратила шляхи з невідомої причини; verify не ручається за звірку.",
            tree_rel.len() - collapsed,
            collisions.len()
        ));
    }
    say(&format!(
        "  База агента воркспейсу '{}' тепер містить версію {ver} зі сховища — це контракт verify, не збій.",
        agent.workspace
    ));

    let rel_set: BTreeSet<String> = tree_compare::relative_files(&dump_dir)?
        .into_iter()
        .chain(tree_compare::relative_files(&tree_dir)?)
        .collect();
    let rel_list: Vec<String> = rel_set.into_iter().collect();
    let binary = tree_compare::binary_paths(root, &src.repo_path, &rel_list)?;
    let diff =
        tree_compare::compare_trees_classified(&dump_dir, &tree_dir, &binary, &collisions, true)?;

    let (action, merge) = report(&diff, reference, &branch, ver, vv, opts.apply, next);
    if merge {
        let last = vv.newer.last().copied().unwrap_or_default();
        let message = format!("verify: звірочний коміт {branch} → {reference} (версія {last})");
        // Конфлікт звірочного коміту одного джерела не скасовує verify решти.
        match merge_branch_into(root, &branch, reference, &message, false) {
            Ok(m) => say(&format!(
                "  Звірочний коміт: {} ({}) {}",
                m.outcome.as_str(),
                m.via,
                short(&m.sha)
            )),
            Err(e) => say(&format!("  Звірочний коміт не вдався: {e}")),
        }
    } else if opts.apply {
        say("  -Apply: нових версій на дзеркалі немає — зливати нічого.");
    }
    Ok(action)
}

/// Друк підсумку звірки й вердикту. Повертає (чи є наступна дія, чи треба звірочний коміт).
fn report(
    diff: &Diff,
    reference: &str,
    branch: &str,
    ver: u64,
    vv: &VerifyVersion,
    apply: bool,
    next: &mut NextStep,
) -> (bool, bool) {
    let differs = diff.cr_only.len()
        + diff.content.len()
        + diff.only_in_dump.len()
        + diff.only_in_tree.len()
        + diff.case_collisions.len()
        + diff.case_only.len()
        > 0;
    let newer_none = vv.newer.is_empty();
    let verdict = match (differs, newer_none) {
        (false, true) => "equal",
        (false, false) => "storage-ahead",
        (true, true) => "ref-ahead",
        (true, false) => "mixed",
    };

    let mut line = format!("  Побайтово рівних: {} із {}", diff.equal, diff.total);
    if diff.case_collided_paths > 0 {
        line.push_str(&format!(
            " (ще {} шлях(ів) — у групах регістру, окремий клас нижче)",
            diff.case_collided_paths
        ));
    }
    say(&line);
    // Поки дзеркало має неслиті версії, дамп — на версії ver (merge-base), а файли вже є в новішій версії сховища:
    // списки «незастосоване» вводили б в оману. Спершу звірочний коміт, потім розбір.
    let list_unapplied = newer_none;
    if let Some(last) = vv.newer.last() {
        say(&format!(
            "  Порівняно з версією {ver} (merge-base), дзеркало {branch} вже на {last} — спершу kit verify -Apply (звірочний коміт); списки розбіжностей до того не друкуються (вони вводили б в оману)."
        ));
    }
    if list_unapplied {
        write_list(
            "лише CR (зіпсована політика тексту — docs/text-policy.md)",
            &diff.cr_only,
        );
        write_list("змістовні розбіжності", &diff.content);
        write_list("тільки в дампі зі сховища", &diff.only_in_dump);
        write_list(
            &format!("тільки в дереві '{reference}'"),
            &diff.only_in_tree,
        );
    }
    let phantoms: Vec<String> = diff
        .case_collisions
        .iter()
        .map(|g| {
            g.paths
                .iter()
                .map(|p| {
                    if g.in_dump.as_deref() == Some(p.as_str()) {
                        format!("{p} (як у дампі)")
                    } else {
                        format!("{p} (фантом)")
                    }
                })
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .collect();
    write_list(
        &format!("регістр-дублікати в дереві '{reference}' (на Windows — один файл)"),
        &phantoms,
    );
    let case_only: Vec<String> = diff
        .case_only
        .iter()
        .map(|c| {
            format!(
                "{} ↔ {}{}",
                c.dump,
                c.tree,
                if c.content_equal {
                    ""
                } else {
                    " (вміст теж різниться)"
                }
            )
        })
        .collect();
    write_list("лише регістр шляху (дамп ↔ дерево)", &case_only);
    if !diff.case_collisions.is_empty() {
        say(
            "  Увага: регістр-дублікати — дефект дерева git, а не робота для сховища. Злиття такого дерева на Windows впаде з «would be overwritten». Джерело — запис дзеркала kit ≤ 1.3.1 або ручний git add -A після dump чи pull Уніки (docs/storage-and-git.md, «Перейменування регістром»).",
        );
    }
    if !diff.case_only.is_empty() {
        say(
            "  Увага: у дереві git шлях має старий регістр імені порівняно зі сховищем — це розбіжність імені, а не вмісту; робота для сховища тут не потрібна (docs/storage-and-git.md, «Перейменування регістром»).",
        );
    }
    if list_unapplied && !diff.only_in_dump.is_empty() {
        say(&format!(
            "  Увага: {} файл(ів) є лише в дампі зі сховища — '{reference}' їх ВТРАТИВ. Це не «робота, яку треба застосувати у сховищі», а прогалина в '{reference}': перевірте злиття {branch} у '{reference}' і канонізацію.",
            diff.only_in_dump.len()
        ));
    }

    // Крок звірочного коміту — у next: лише без -Apply: з -Apply злиття виконується нижче, і наступний крок —
    // вирівнювання (push), а не повтор verify (ADR-0014).
    let action = match verdict {
        "equal" => {
            say(&format!(
                "  Вердикт: equal — '{reference}' ≡ сховище (версія {ver})."
            ));
            false
        }
        "storage-ahead" => {
            say(&format!(
                "  Вердикт: storage-ahead — у сховищі є версії повз '{reference}'. Звірочний коміт: kit verify -Ref {reference} -Apply"
            ));
            if !apply {
                next.register(&format!("kit verify -Ref {reference} -Apply"));
            }
            true
        }
        "ref-ahead" => {
            say(&format!(
                "  Вердикт: ref-ahead — '{reference}' розійшовся зі сховищем (версія {ver}): змістовні/CR-розбіжності й «тільки в дереві» — робота, ще не застосована у сховищі (зберіть артефакт: unica.run op=make); «тільки в дампі» — див. «Увага» вище."
            ));
            true
        }
        _ => {
            say(&format!(
                "  Вердикт: mixed — і '{reference}' має незастосоване, і сховище пішло вперед. Спершу звірочний коміт (kit verify -Apply), потім розбір залишку."
            ));
            if !apply {
                next.register("kit verify -Apply");
            }
            true
        }
    };
    (action, apply && !newer_none)
}
