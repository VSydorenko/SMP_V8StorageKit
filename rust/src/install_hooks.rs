// `kit install-hooks` (перенос `tools/commands/install-hooks.psm1`, ADR-0027 п. 3): кладе в репозиторій-споживач хуки
// захисту `storage/*` (`.githooks` + `core.hooksPath`) і застейджує їх з режимом 100755. `.claude/settings.json` не
// кладе й не чіпає (права не автоматизуються, рішення власника 2026-11-23): відхилення від шаблону показує звіт
// підключення. Хука старту сесії тут немає: його поставляє плагін. Ідемпотентно.
//
// Шаблони — байт-у-байт із `templates/githooks` плагіна (`hooks::plugin_templates_dir`): аудит звіряє встановлене саме
// з ними. PowerShell-копія `Install-KitGitHooks` лишається, поки її кличуть інші команди.
//
// Коди: 0 — покладено (warn — те, що команда за побудовою не могла полагодити сама, а не зупинка); 1 — зупинка чи
// error аудиту після встановлення; 3 — аудит після встановлення не вдався (не перевірено). PowerShell-версія коду 3
// не мала, бо її аудит збою не відрізняв від «немає».

use crate::config::{Context, Level};
use crate::git;
use crate::hooks::{self, HOOK_NAMES, HOOKS_DIR, Outcome};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const COMMAND: &str = "install-hooks";

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn git_step(root: &Path, args: &[&str], what: &str) -> Result<(), String> {
    let out = git::run(root, args, None, true).map_err(|e| e.to_string())?;
    if out.code != 0 {
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        return Err(format!(
            "{what} завершився з кодом {}: {}",
            out.code,
            text.trim_end()
        ));
    }
    Ok(())
}

/// `Install-KitGitHooks`: копіює шаблони в `<корінь>/.githooks` і вмикає `core.hooksPath`. Повертає покладені шляхи.
fn install(root: &Path, templates: Option<&Path>) -> Result<Vec<PathBuf>, String> {
    let Some(templates) = templates else {
        return Err(
            "Шаблон хука не знайдено: теки templates/githooks немає в плагіні над kit.exe"
                .to_string(),
        );
    };
    let target = root.join(HOOKS_DIR);
    fs::create_dir_all(&target)
        .map_err(|e| format!("теку {} не створено: {e}", target.display()))?;
    let mut installed = Vec::new();
    for name in HOOK_NAMES {
        let src = templates.join(name);
        if !src.is_file() {
            return Err(format!("Шаблон хука не знайдено: {}", src.display()));
        }
        let dst = target.join(name);
        fs::copy(&src, &dst).map_err(|e| {
            format!(
                "шаблон {} не скопійовано в {}: {e}",
                src.display(),
                dst.display()
            )
        })?;
        installed.push(dst);
    }
    git_step(
        root,
        &["config", "core.hooksPath", HOOKS_DIR],
        "git config core.hooksPath",
    )?;
    Ok(installed)
}

pub fn run(ctx: &Context, apply: bool) -> Result<i32, String> {
    let root = PathBuf::from(&ctx.repo_root);
    say("Буде покладено:");
    say(
        "  .githooks/pre-commit, .githooks/pre-merge-commit  + git config core.hooksPath .githooks",
    );
    if !apply {
        say("Це попередній перегляд. Для виконання додайте -Apply.");
        return Ok(0);
    }
    let templates = hooks::plugin_templates_dir();
    for p in install(&root, templates.as_deref())? {
        say(&format!("  + {}", p.display()));
    }
    // Біт виконання живе в індексі git, не в ФС Windows (core.filemode=false): саме він дістанеться кожному клону.
    let hook_paths: Vec<String> = HOOK_NAMES
        .iter()
        .map(|n| format!("{HOOKS_DIR}/{n}"))
        .collect();
    let mut add: Vec<&str> = vec!["add", "--"];
    add.extend(hook_paths.iter().map(String::as_str));
    git_step(&root, &add, "git add .githooks")?;
    let mut chmod: Vec<&str> = vec!["update-index", "--chmod=+x", "--"];
    chmod.extend(hook_paths.iter().map(String::as_str));
    git_step(&root, &chmod, "git update-index --chmod=+x")?;
    say("  + .githooks/* застейджено з режимом 100755 (біт виконання для клонів на POSIX)");

    let mut outcomes = hooks::audit(&root, templates.as_deref());
    outcomes.extend(hooks::legacy_session_hook(&root));
    let (mut errors, mut unchecked) = (0, 0);
    for outcome in outcomes {
        match outcome {
            Outcome::Finding { level, message } => {
                if level == Level::Info {
                    continue;
                }
                if level == Level::Error {
                    errors += 1;
                }
                say(&format!("  [{}] {message}", level.as_str()));
            }
            Outcome::Unchecked { what, reason } => {
                unchecked += 1;
                say(&format!("  [warn] не перевірено: {what} — {reason}"));
            }
        }
    }
    say("Готово. .githooks уже в індексі.");
    Ok(if errors > 0 {
        1
    } else if unchecked > 0 {
        3
    } else {
        0
    })
}
