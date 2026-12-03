// `kit dump` (перенос `tools/commands/dump.psm1`, ADR-0027 п. 3, #242): дамп поточного стану живої бази людини в дерево
// джерела (`truth: dump` або `vendor`). Kit лише читає базу; куди — каже `v8project.yaml`, з якої бази — `dump.from` +
// накладка kit. Без `-Apply` лише друкує базу, користувача й ціль. Поведінка, тексти, коди виходу — як у
// PowerShell-версії (дефектів не виправляємо): платформа шукається без `-PlatformRoot` у типовому корені, а перевірка
// невидимої роботи й незакоміченого іде ОДИН раз на старті для ВСІХ джерел — до першого видалення й до платформи.
//
// Платформу запускає лише модуль `platform`, git — `git`. Ціль видалення — підтека воркспейсу з перевіркою на
// посилання (`path_safety`): kit нічого не видаляє крізь junction. Пароль дев-бази kit не підтримує: рядок підключення
// без `Usr`/`Pwd`, а користувач — з накладки (`user`), тож у вивід і текст зупинки секрету потрапити нікуди.

use crate::config::connection::{self, Connection, CredentialsKind};
use crate::config::overlay::OverlayInfobase;
use crate::config::{Context, Source, Truth, select_sources};
use crate::path_safety::{assert_safe_work_path, remove_directory};
use crate::platform::{self, Designer, Target};
use crate::tree_backup::{self, InvisibleWork};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const COMMAND: &str = "dump";

pub struct Options {
    pub workspace: Option<String>,
    pub source: Option<String>,
    pub apply: bool,
    /// Корінь платформ 1С (теки `<версія>\bin\1cv8.exe` під ним); `None` — типовий. Явний параметр, не змінна
    /// оточення (ADR-0014): тести дають корінь фальшивої платформи.
    pub platform_root: Option<PathBuf>,
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// Джерело плану: сама база й готовий `/S`/`/F` для платформи.
struct Planned<'a> {
    src: &'a Source,
    infobase: &'a OverlayInfobase,
    ib_switch: String,
}

/// `Resolve-KitInfobase`: дев-база за ключем `dump.from` — з накладки, або зупинка з готовим блоком для вставки.
fn resolve_infobase<'a>(
    ctx: &'a Context,
    name: &str,
    overlay_path: &str,
) -> Result<&'a OverlayInfobase, String> {
    ctx.overlay
        .as_ref()
        .and_then(|o| o.infobase(name))
        .ok_or_else(|| {
            format!(
                "Дев-базу '{name}' не описано в {overlay_path} під infobases: — додайте блок\ninfobases:\n  {name}:\n    connection: 'Srvr=<сервер>;Ref=<база>;'   # або File=<шлях>\n    user: '<користувач>'"
            )
        })
}

/// `ConvertTo-V8IbSwitch`: `/S "<сервер>\<база>"` або `/F "<шлях>"`.
fn ib_switch(c: &Connection) -> String {
    match c {
        Connection::Server { server, reference } => format!("/S \"{server}\\{reference}\""),
        Connection::File { file } => format!("/F \"{file}\""),
    }
}

pub fn run(ctx: &Context, opts: &Options) -> Result<i32, String> {
    let root = PathBuf::from(&ctx.repo_root);
    let (workspace, source) = (opts.workspace.as_deref(), opts.source.as_deref());
    if source.is_some_and(|s| !s.is_empty()) {
        for s in select_sources(ctx, workspace, source, &[])? {
            if !matches!(s.truth, Truth::Dump | Truth::Vendor) {
                return Err(format!(
                    "Джерело '{}' має truth: {} — dump працює лише з truth: dump або vendor (для storage є sync, для git джерела немає).",
                    s.key, s.truth_text
                ));
            }
        }
    }
    let sources = select_sources(ctx, workspace, source, &[Truth::Dump, Truth::Vendor])?;
    if sources.is_empty() {
        say(
            "У маніфесті (з урахуванням -Workspace/-Source) немає джерел із truth: dump чи vendor — вивантажувати нічого.",
        );
        return Ok(0);
    }

    let overlay_path = ctx
        .overlay_path
        .clone()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| {
            root.join("v8storagekit.local.yaml")
                .to_string_lossy()
                .into_owned()
        });
    let mut plan: Vec<Planned> = Vec::new();
    for src in sources {
        let infobase = resolve_infobase(
            ctx,
            src.dump_from.as_deref().unwrap_or_default(),
            &overlay_path,
        )?;
        // Текст помилки розбору не містить рядка підключення (там міг би бути пароль) — де він лежить, кажемо тут.
        let parsed = connection::parse(&infobase.connection).map_err(|e| {
            let recipe = connection::credentials_recipe(&e, CredentialsKind::Overlay);
            let mut m = format!(
                "Дев-база '{}' у {overlay_path}: {}",
                infobase.name,
                e.message()
            );
            if !recipe.is_empty() {
                m.push(' ');
                m.push_str(&recipe);
            }
            m
        })?;
        plan.push(Planned {
            src,
            infobase,
            ib_switch: ib_switch(&parsed),
        });
    }

    if opts.apply {
        check_work_is_safe(&root, &plan)?;
    }

    for item in &plan {
        let src = item.src;
        say("");
        say(&format!(
            "Джерело:  {}/{} ({}, truth: {})",
            src.workspace, src.key, src.type_name, src.truth_text
        ));
        say(&format!(
            "База:     {}  (dump.from: {}, користувач {})",
            item.ib_switch, item.infobase.name, item.infobase.user
        ));
        say(&format!("Куди:     {}", src.repo_path));

        if !opts.apply {
            say("  Це попередній перегляд. Для виконання додайте -Apply.");
            say(
                "  Вивантаження конфігурації триває 20–40 хвилин і займає 1–2 ГБ; база має бути закрита в Конфігураторі.",
            );
            continue;
        }

        let ws_full = ctx
            .workspaces
            .iter()
            .find(|w| w.path.to_lowercase() == src.workspace.to_lowercase())
            .map(|w| w.full_path.clone())
            .ok_or_else(|| {
                format!(
                    "Воркспейсу '{}' немає в контексті маніфесту — джерело '{}' нікуди не прив'язане.",
                    src.workspace, src.key
                )
            })?;
        let target = Path::new(&src.full_path);
        erase_target(target, Path::new(&ws_full), &root, &src.key)?;

        let v8_path = platform::find_platform(opts.platform_root.as_deref())?;
        let designer = Designer {
            v8_path: &v8_path,
            ib_switch: &item.ib_switch,
            user: &item.infobase.user,
            password: "",
        };
        let t = Target {
            key: &src.key,
            workspace: &src.workspace,
            repo_root: &ctx.repo_root,
            is_extension: src.type_name == "EXTENSION",
        };
        let count = platform::dump_config(&designer, &t, target, &item.infobase.name)?;
        say(&format!("  Готово. Файлів: {count}"));
    }
    Ok(0)
}

/// Ціль дампу: підтека воркспейсу без посилань дорогою (`assert_safe_work_path`) — стирається й створюється заново.
/// Платформа `/DumpConfigToFiles` зниклих об'єктів не видаляє, тож тека завжди порожня перед дампом.
fn erase_target(target: &Path, ws_full: &Path, root: &Path, key: &str) -> Result<(), String> {
    assert_safe_work_path(
        target,
        ws_full,
        root,
        None,
        &format!("ціль дампу джерела {key}"),
    )?;
    remove_directory(target)?;
    fs::create_dir_all(target).map_err(|e| format!("'{}': {e}", target.display()))
}

/// `dump -Apply` стирає теку набору цілком, а копії незакоміченого не робить узагалі. Тому до першого видалення і до
/// платформи — для ВСІХ джерел одразу: зупинка на невидимій для `git status` роботі й на будь-якому записі status.
/// Збій git — помилка (не «чисто»); теки лишаються цілими.
fn check_work_is_safe(root: &Path, plan: &[Planned]) -> Result<(), String> {
    let mut invisible: Vec<(String, InvisibleWork)> = Vec::new();
    for item in plan {
        // truth: vendor — дерево гітігноровано ЦІЛКОМ за задумом (onboarding дописує <ws>/<шлях>/** у .gitignore)
        // і є кешем дампу бази людини, який dump саме й переписує: «ігнорований» там — норма, а не робота агента.
        // Решта видів (прапорець, gitlink, вкладений репозиторій, посилання) зупиняє й для vendor.
        for w in tree_backup::invisible_work_with(
            root,
            &item.src.repo_path,
            item.src.truth == Truth::Vendor,
        )? {
            invisible.push((item.src.key.clone(), w));
        }
    }
    if !invisible.is_empty() {
        return Err(tree_backup::format_invisible_work_stop(
            COMMAND,
            &invisible,
            "",
            "Теки наборів не чіпано, платформу не запущено; копії незакоміченого dump не робить.",
        ));
    }
    let mut dirty: Vec<String> = Vec::new();
    for item in plan {
        for d in tree_backup::dirty_records(root, &item.src.repo_path)? {
            dirty.push(format!(
                "  [{}] {}  (набір {})",
                d.status, d.path, item.src.key
            ));
        }
    }
    if !dirty.is_empty() {
        return Err(format!(
            "dump -Apply зупинено: у наборі є незакомічені зміни — dump стер би теку набору разом з ними, а копії незакоміченого не робить:\n{}\nТеки наборів не чіпано, платформу не запущено. Для кожного шляху: закомітити, або перенести за межі набору. Потім повторіть dump.",
            dirty.join("\n")
        ));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // Мутаційний контроль цілі видалення: невидима робота (`link`) зупиняє dump раніше, тож CLI до цієї перевірки не
    // дістається, а посилання ВИЩЕ кореня набору — шлях, де `remove_directory` без перевірки стер би чужу ціль.
    #[test]
    fn erase_target_refuses_a_link_above_the_set_and_keeps_the_foreign_target() {
        let base = std::env::temp_dir().join(format!("kit-dump-erase-{}", std::process::id()));
        let _ = remove_directory(&base);
        let (repo, outside) = (base.join("repo"), base.join("outside"));
        let ws = repo.join("Alpha");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(outside.join("src")).unwrap();
        fs::write(outside.join("src").join("keep.txt"), "чужа ціль").unwrap();
        let link = ws.join("cfe");
        let st = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .unwrap();
        assert!(st.status.success(), "{st:?}");

        let err = erase_target(&link.join("src"), &ws, &repo, "Alpha").unwrap_err();
        let kept = outside.join("src").join("keep.txt").exists();
        fs::remove_dir(&link).unwrap();
        let _ = remove_directory(&base);
        assert!(err.contains("є посиланням"), "{err}");
        assert!(kept, "вміст цілі посилання зник");
    }
}
