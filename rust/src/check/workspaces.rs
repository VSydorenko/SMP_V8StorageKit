// Перевірки маніфесту й воркспейсів: `manifest` (зведення), `agent-base-required`, `main-branch`, `unique-keys`,
// `undeclared-source`, `source-disabled`, `disabled-source-has-set`, `source-set-path-missing`. Фільтр джерел за
// `truth` — лише через `config::Truth`.

use super::{Collector, Options, guards, hooks, local, selected_sources, sources};
use crate::config::agent_base::InfobaseKind;
use crate::config::manifest::{Manifest, ManifestSource};
use crate::config::{Context, Level, Truth, Workspace, yaml::eq_ci};
use crate::storage_branch::{BranchState, branch_state};
use std::path::Path;

pub(super) fn check(c: &mut Collector, ctx: &Context, manifest: &Manifest, opts: &Options) {
    summary(c, ctx, manifest, opts);
    agent_base_required(c, ctx, opts);
    main_branch(c, ctx, manifest);
    unique_keys(c, ctx, manifest);
    // Далі в PowerShell-порядку: накладка, джерела, воркспейси, хуки.
    let root = Path::new(&ctx.repo_root);
    guards::overlay_ignored(c, root);
    local::overlay_connection(c, ctx);
    for src in selected_sources(ctx, opts) {
        sources::check_source(c, ctx, src);
    }
    // Воркспейси, задекларовані в маніфесті: страж `local-ignored` не залежить від того, чи
    // воркспейс розв'язався; решта перевірок воркспейсу — лише для розв'язаних (помилка префлайту вже error).
    for declared in &manifest.workspaces {
        if opts
            .workspace
            .as_deref()
            .is_some_and(|w| !w.is_empty() && !eq_ci(&declared.path, w))
        {
            continue;
        }
        let resolved = ctx
            .workspaces
            .iter()
            .find(|w| eq_ci(&w.path, &declared.path));
        if let Some(ws) = resolved {
            undeclared_sources(c, manifest, ws);
            disabled_sources(c, ctx, ws, opts);
            source_set_paths(c, manifest, ws);
            local::build_artifacts(c, ctx, ws);
        }
        guards::local_ignored(c, root, &declared.path);
        if let Some(ws) = resolved {
            local::local_audit(c, ctx, ws);
        }
    }
    hooks::check(c, root);
}

/// `manifest`: зведення за МАНІФЕСТОМ, а не за розв'язаним контекстом: воркспейс із помилкою конфігу до
/// `ctx.workspaces` не потрапляє, і «воркспейсів 0, джерел 0» читалось би як «маніфест порожній».
fn summary(c: &mut Collector, ctx: &Context, manifest: &Manifest, opts: &Options) {
    let workspace = opts.workspace.as_deref().filter(|w| !w.is_empty());
    let source = opts.source.as_deref().filter(|s| !s.is_empty());
    let declared: Vec<_> = manifest
        .workspaces
        .iter()
        .filter(|w| workspace.is_none_or(|n| eq_ci(&w.path, n)))
        .collect();
    let sources: Vec<_> = declared
        .iter()
        .flat_map(|w| w.sources.iter())
        .filter(|s| source.is_none_or(|n| eq_ci(&s.key, n)))
        .collect();
    // Групи за truth без регістру, ім'я — перше входження; порядок — ординальний за нижнім регістром.
    let mut groups: Vec<(String, usize)> = Vec::new();
    for s in &sources {
        match groups.iter_mut().find(|(n, _)| eq_ci(n, &s.truth_text)) {
            Some((_, count)) => *count = count.saturating_add(1),
            None => groups.push((s.truth_text.clone(), 1)),
        }
    }
    groups.sort_by_key(|a| a.0.to_lowercase());
    let by_truth = groups
        .iter()
        .map(|(n, k)| format!("{n}: {k}"))
        .collect::<Vec<_>>()
        .join(", ");
    let unresolved = if declared.len() > ctx.workspaces.len() {
        format!(
            " (розв'язано {} — решту див. у помилках конфігу нижче)",
            ctx.workspaces.len()
        )
    } else {
        String::new()
    };
    c.add(
        Level::Info,
        "manifest",
        format!(
            "Маніфест: {} {}, головна гілка {}, воркспейсів {}, джерел у перевірці {} ({by_truth}){unresolved}.",
            manifest.kind.as_str(),
            manifest.label,
            manifest.main_branch,
            declared.len(),
            sources.len(),
        ),
    );
}

/// `agent-base-required`: дамп версії сховища виконується в базі агента, тож для кожного воркспейсу з
/// `truth: storage` база — передумова. Одна знахідка на воркспейс, а не на джерело. warn, не
/// error: репозиторій несуперечливий — просто ще не готовий до sync на ЦІЙ машині. Помилка бази агента
/// (збіг з дев-базою людини, нерозбірне підключення) — error: звіряти `v8project.local.yaml` у `local-audit`
/// недостатньо, підключення законно буває й у закоміченому `v8project.yaml`.
fn agent_base_required(c: &mut Collector, ctx: &Context, opts: &Options) {
    let storage: Vec<_> = selected_sources(ctx, opts)
        .into_iter()
        .filter(|s| s.truth == Truth::Storage)
        .collect();
    let mut done: Vec<&str> = Vec::new();
    for src in &storage {
        let path = src.workspace.as_str();
        if done.contains(&path) {
            continue;
        }
        done.push(path);
        let Some(ws) = ctx.workspaces.iter().find(|w| w.path == path) else {
            continue;
        };
        let keys: Vec<&str> = storage
            .iter()
            .filter(|s| s.workspace == path)
            .map(|s| s.key.as_str())
            .collect();
        let what = if let [one] = keys.as_slice() {
            format!("Джерело '{one}' (truth: storage) вивантажується")
        } else {
            let list = keys
                .iter()
                .map(|k| format!("'{k}'"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("Джерела {list} (truth: storage) вивантажуються")
        };
        match crate::config::agent_base(ctx, ws) {
            Err(e) => c.add(Level::Error, "agent-base-required", format!("{path}: {e}")),
            Ok(None) => c.add(
                Level::Warn,
                "agent-base-required",
                format!(
                    "{what} в контексті базової конфігурації. {}",
                    crate::config::agent_base_missing_message(path)
                ),
            ),
            Ok(Some(ab)) if ab.kind == InfobaseKind::File && !ab.exists => c.add(
                Level::Warn,
                "agent-base-required",
                format!(
                    "{what} в контексті базової конфігурації, а бази агента воркспейсу '{path}' ще немає на диску: v8storagekit:infobase-agent."
                ),
            ),
            Ok(Some(_)) => {}
        }
    }
}

/// `main-branch`: `mainBranch` маніфесту мусить існувати — sync зливає `storage/*` саме в неї. Два рівні:
/// `HEAD` уже на цій гілці, лише ref ще немає (свіжий репозиторій) — законний стан, info; `HEAD` деінде —
/// найімовірніше описка, warn. Збій git — «не перевірено», а не «гілки немає».
fn main_branch(c: &mut Collector, ctx: &Context, manifest: &Manifest) {
    let name = manifest.main_branch.as_str();
    match branch_state(Path::new(&ctx.repo_root), name) {
        Ok(BranchState::Exists) => {}
        Ok(BranchState::Unborn) => c.add(
            Level::Info,
            "main-branch",
            format!(
                "Свіжий репозиторій: головної гілки '{name}' (mainBranch: у v8storagekit.yaml) ще немає — її створить перший коміт до першого kit sync."
            ),
        ),
        Ok(BranchState::Missing) => c.add(
            Level::Warn,
            "main-branch",
            format!(
                "Головної гілки '{name}' (mainBranch: у v8storagekit.yaml) немає в репозиторії, а HEAD указує на іншу гілку — перевірте mainBranch: (описка?), або виправте маніфест, якщо головну гілку перейменовано."
            ),
        ),
        Err(reason) => c.unchecked(
            "main-branch",
            &format!("наявність головної гілки '{name}'"),
            &reason,
        ),
    }
}

/// `unique-keys`: ключі `truth: storage` унікальні в межах репозиторію (гілка `storage/<ключ>` одна).
/// Порівняння без регістру (refs на NTFS); не залежить від `-Workspace`/`-Source`. Рахуються джерела контексту й
/// вимкнені джерела (план B1, рішення 2: гілка стане спільною, щойно позначку знімуть); `truth` і порядок — з
/// маніфесту, бо вимкнене джерело в контексті `truth` не несе.
fn unique_keys(c: &mut Collector, ctx: &Context, manifest: &Manifest) {
    let counted = |w: &str, k: &str| {
        ctx.workspaces
            .iter()
            .any(|x| x.path == w && x.sources.iter().any(|s| s.key == k))
            || ctx
                .disabled_sources
                .iter()
                .any(|d| d.workspace == w && d.key == k)
    };
    let mut groups: Vec<(String, Vec<&str>)> = Vec::new();
    for w in &manifest.workspaces {
        for src in w
            .sources
            .iter()
            .filter(|s| s.truth == Truth::Storage && counted(&w.path, &s.key))
        {
            match groups.iter_mut().find(|(k, _)| eq_ci(k, &src.key)) {
                Some((_, list)) => list.push(w.path.as_str()),
                None => groups.push((src.key.clone(), vec![w.path.as_str()])),
            }
        }
    }
    for (key, list) in groups.iter().filter(|(_, l)| l.len() > 1) {
        c.add(
            Level::Error,
            "unique-keys",
            format!(
                "Ключ '{key}' з truth: storage повторюється у воркспейсах {} — гілка storage/{key} була б спільною. Перейменуйте source-set в одному з них.",
                list.join(", ")
            ),
        );
    }
}

/// `undeclared-source`: зворотний напрямок «v8project.yaml → маніфест». Source-set без запису в маніфесті sync
/// ніколи не дзеркалить. warn, не error: чи це незаявлене джерело, вирішує людина. Звіряється з КЛЮЧАМИ
/// маніфесту, не з розв'язаними джерелами: «оголошене» те, що написала людина.
fn undeclared_sources(c: &mut Collector, manifest: &Manifest, ws: &Workspace) {
    let declared: Vec<&str> = manifest
        .workspaces
        .iter()
        .find(|w| eq_ci(&w.path, &ws.path))
        .map(|w| w.sources.iter().map(|s| s.key.as_str()).collect())
        .unwrap_or_default();
    for set in &ws.project.source_sets {
        if declared.iter().any(|k| eq_ci(k, &set.name)) {
            continue;
        }
        c.add(
            Level::Warn,
            "undeclared-source",
            format!(
                "{ws_path}: source-set '{name}' ({ty}) оголошено у {ws_path}/v8project.yaml, але його немає в маніфесті — kit про це джерело не знає, і sync його не дзеркалить. Заявіть його в v8storagekit.yaml з truth (зразок: templates/v8storagekit.yaml.example) або приберіть source-set. Для truth: git/storage знадобиться рядок '{set_path}/** -text' у .gitattributes, для truth: vendor — '{set_path}/**' у .gitignore.",
                ws_path = ws.path,
                name = set.name,
                ty = set.type_name,
                set_path = set.path,
            ),
        );
    }
}

/// `source-disabled` (`[i]`): рядок на кожне вимкнене джерело воркспейсу — ключ і причина (уже санітизована
/// префлайтом, у лапках). Проб сховища й стражів дерева для нього немає. `disabled-source-has-set` (`error`): вимкнене
/// джерело, чий source-set оголошено у `v8project.yaml` (ключ і `name:` — без регістру) — інакше дерево набору
/// лишилось би поза всіма стражами за `truth`, а `undeclared-source` мовчить, бо ключ заявлений.
fn disabled_sources(c: &mut Collector, ctx: &Context, ws: &Workspace, opts: &Options) {
    let source = opts.source.as_deref().filter(|s| !s.is_empty());
    for d in ctx
        .disabled_sources
        .iter()
        .filter(|d| d.workspace == ws.path)
    {
        if source.is_none_or(|s| eq_ci(&d.key, s)) {
            c.add(
                Level::Info,
                "source-disabled",
                format!(
                    "{}/{}: джерело вимкнене в маніфесті (enabled: false) — причина з маніфесту: {}. Сховище й дерево не перевіряються, sync його не дзеркалить.",
                    ws.path, d.key, d.reason
                ),
            );
        }
        if let Some(set) = ws
            .project
            .source_sets
            .iter()
            .find(|s| eq_ci(&s.name, &d.key))
        {
            c.add(
                Level::Error,
                "disabled-source-has-set",
                format!(
                    "{ws_path}/{key}: вимкнене джерело має source-set '{name}' у {ws_path}/v8project.yaml — дерево '{ws_path}/{set_path}' лишилось би поза стражами kit за truth (.gitattributes, .gitignore, регістр, поставка). Приберіть набір із {ws_path}/v8project.yaml або зніміть enabled: false з джерела у v8storagekit.yaml.",
                    ws_path = ws.path,
                    key = d.key,
                    name = set.name,
                    set_path = set.path,
                ),
            );
        }
    }
}

/// `source-set-path-missing` (`warn`): source-set `v8project.yaml`, чиєї теки немає (шлях не існує чи веде на файл;
/// шлях уже нормалізовано читанням `v8project.yaml`). Уніка 0.16 відмовляє такий воркспейс цілком; стан легальний між
/// кроками онбордингу, тому warn. Рецепт — за `truth` джерела з маніфесту; набір вимкненого джерела ловить
/// `disabled-source-has-set`, тож тут його немає.
fn source_set_paths(c: &mut Collector, manifest: &Manifest, ws: &Workspace) {
    let declared: Vec<&ManifestSource> = manifest
        .workspaces
        .iter()
        .find(|w| eq_ci(&w.path, &ws.path))
        .map(|w| w.sources.iter().collect())
        .unwrap_or_default();
    for set in &ws.project.source_sets {
        let owner = declared.iter().find(|s| eq_ci(&s.key, &set.name));
        if owner.is_some_and(|s| !s.enabled) {
            continue;
        }
        let what = format!(
            "{}: тека source-set '{}' ('{}/{}')",
            ws.path, set.name, ws.path, set.path
        );
        match std::fs::metadata(&set.full_path) {
            Ok(m) if m.is_dir() => continue,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                c.unchecked("source-set-path-missing", &what, &e.to_string());
                continue;
            }
        }
        let recipe = match owner.map(|s| s.truth) {
            None => "Набір не заявлено в маніфесті — заявіть його у v8storagekit.yaml з truth або приберіть із v8project.yaml.".to_string(),
            Some(Truth::Storage) => format!(
                "Дерево створить перший kit sync -Source {} -Apply; або приберіть набір із v8project.yaml і вимкніть джерело (enabled: false + reason).",
                set.name
            ),
            Some(Truth::Vendor | Truth::Dump) => format!(
                "Вивантажте дерево: kit dump -Source {} -Apply.",
                set.name
            ),
            Some(Truth::Derived) => {
                "Похідний набір будує скрипт збірки проєкту — запустіть його.".to_string()
            }
            Some(Truth::Git) => "Дерево truth: git має лежати в репозиторії — відновіть його з git чи створіть, або приберіть набір із v8project.yaml.".to_string(),
        };
        c.add(
            Level::Warn,
            "source-set-path-missing",
            format!(
                "{what} не існує або не є текою — Уніка 0.16 відмовляє такий воркспейс цілком (source_set.path_missing). {recipe}"
            ),
        );
    }
}
