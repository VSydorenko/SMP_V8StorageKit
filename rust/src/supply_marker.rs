// `kit supply-marker` (перенос `tools/commands/supply-marker.psm1`, ADR-0027 п. 3): записує позначку поставки вендора
// `.kit-bin-sha1` для набору CONFIGURATION, `.cf` якого вже поклав повний pull Уніки (pull з force:true). Нічого не
// вивантажує, бази агента не потребує й платформи не кличе. Теки набору не стирає, тож перевірки невидимої роботи тут
// не потрібно.
//
// Позначку пише її власник — kit — після того, як повний pull поклав `.cf`: pull стирає каталог набору разом з
// позначкою, тож свіжий pull лишає стан `Missing`. Передумови: набір CONFIGURATION; `.bin` описує поставку; `.cf` на
// місці; дерево набору чисте. `Current` — писати нічого; `Stale` — відмова: стара позначка доводить, що `.cf` цим
// pull не перевивантажувався, і запис освятив би пару «новий .bin + старий .cf». Брудне дерево після pull — запасна
// гілка: повний pull дав інші байти, ніж очікував kit, і позначка засвідчила б стан, якого kit не перевіряв.

use crate::config::{Context, Truth, select_sources};
use crate::supply::{self, MARKER_NAME, RELATIVE_PATH, State};
use crate::tree_backup;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const COMMAND: &str = "supply-marker";

pub struct Options {
    pub workspace: Option<String>,
    pub source: Option<String>,
    pub apply: bool,
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// Чи є в теці хоч один файл `*.cf` (без регістру, як `Get-ChildItem -Filter`). Теки немає — `false`.
fn has_cf(dir: &Path) -> Result<bool, String> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("теку {} не прочитано: {e}", dir.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("теку {} не прочитано: {e}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.ends_with(".cf") && entry.file_type().is_ok_and(|t| t.is_file()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `Write-KitSupplyMarker`: SHA-1 `.bin` у позначку — без BOM і без переводу рядка (читається порівнянням рядків).
fn write_marker(tree_root: &Path) -> Result<String, String> {
    let sha = supply::bin_sha1(tree_root).map_err(|e| format!("SHA-1 .bin не обчислено: {e}"))?;
    let marker = tree_root.join(RELATIVE_PATH).join(MARKER_NAME);
    fs::write(&marker, sha.as_bytes())
        .map_err(|e| format!("позначку {} не записано: {e}", marker.display()))?;
    Ok(sha)
}

pub fn run(ctx: &Context, opts: &Options) -> Result<i32, String> {
    let Some(source) = opts.source.as_deref().filter(|s| !s.is_empty()) else {
        return Err("supply-marker потребує -Source <ключ основної конфігурації>: позначка поставки пишеться рівно одному набору.".to_string());
    };
    let sources = select_sources(ctx, opts.workspace.as_deref(), Some(source), &[])?;
    let Some(src) = sources.first() else {
        return Err(format!("supply-marker: джерела '{source}' не вибрано."));
    };
    if src.truth == Truth::Derived {
        return Err(format!(
            "supply-marker: '{}' — похідний набір: позначки поставки не буває (дерево збирає проєкт, а не повний pull Уніки).",
            src.key
        ));
    }
    if !src.type_name.eq_ignore_ascii_case("CONFIGURATION") {
        return Err(format!(
            "supply-marker: '{}' — {}, а позначка поставки буває лише в наборі CONFIGURATION.",
            src.key, src.type_name
        ));
    }
    let tree = PathBuf::from(&src.full_path);
    let described = supply::is_described(&tree).map_err(|e| {
        format!(
            "supply-marker: Ext/ParentConfigurations.bin набору '{}' не прочитано: {e}",
            src.key
        )
    })?;
    if !described {
        return Err(format!(
            "supply-marker: Ext/ParentConfigurations.bin набору '{}' не описує поставку вендора — позначка не потрібна.",
            src.key
        ));
    }
    let dir = tree.join(RELATIVE_PATH);
    if !has_cf(&dir)? {
        return Err(format!(
            "supply-marker: у {} немає .cf — позначку нема чим підтвердити. Спершу повний pull цього набору (pull з force:true): його рецепт друкує kit sync чи kit verify на зупинці поставки.",
            dir.display()
        ));
    }
    match supply::state(&tree) {
        State::Current => {
            say(&format!(
                "  {}: позначка .kit-bin-sha1 вже відповідає .bin — писати нічого.",
                src.key
            ));
            return Ok(0);
        }
        State::Stale => {
            return Err("supply-marker: стара позначка .kit-bin-sha1 на місці (не відповідає .bin) — .cf цим pull не перевивантажувався. Позначку не записано. Спершу повний pull цього набору (pull з force:true) за рецептом зупинки поставки з kit sync чи kit verify, тоді повторіть.".to_string());
        }
        State::Unknown(reason) => {
            return Err(format!(
                "supply-marker: стан поставки набору '{}' не прочитано: {reason}",
                src.key
            ));
        }
        State::None | State::Missing => {}
    }
    let dirty = tree_backup::dirty_records(Path::new(&ctx.repo_root), &src.repo_path)?;
    if !dirty.is_empty() {
        return Err(format!(
            "supply-marker: дерево '{}' брудне ({} змін після pull) — вивантаження раннера дало інші байти, ніж kit, або в дереві чужа робота. Позначку не записано. Зупинка й доповідь людині: git status -- {}",
            src.repo_path,
            dirty.len(),
            src.repo_path
        ));
    }
    if !opts.apply {
        say(&format!(
            "  {}: буде записано позначку .kit-bin-sha1 без вивантаження. Для виконання додайте -Apply.",
            src.key
        ));
        return Ok(0);
    }
    let sha = write_marker(&tree)?;
    say(&format!(
        "  {}: позначку .kit-bin-sha1 записано ({sha}); дерево не переписувалось.",
        src.key
    ));
    Ok(0)
}
