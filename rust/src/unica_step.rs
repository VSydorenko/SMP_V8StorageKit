// Кроки Уніки, які друкують команди сховища (`tools/lib/UnicaStep.psm1`): рядок `unica.run`, наступний крок для
// рядка `next:` (ADR-0014) і крок вирівнювання пам'яті раннера для набору, базу якого зрушив `verify`. Kit Уніку не
// викликає — лише друкує крок, виконує його агент. Тут лише те, що кличе `verify`.

use crate::config::Source;
use crate::supply::{self, Purpose, RecipeState, State};

/// Адреса воркспейсу для поля `workspace` виклику Уніки: ім'я теки кореня репозиторію малими літерами, `/`, шлях
/// воркспейсу з маніфесту як є. Kit не знає теки сесії; адреса вірна, коли сесія відкрита в корені репозиторію або
/// корінь додано до сесії окремою текою — в обох випадках простір = ім'я теки кореня (#276).
pub fn workspace_address(repo_root: &str, workspace: &str) -> String {
    let normalized = repo_root.replace('\\', "/");
    let space = normalized
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_lowercase();
    format!("{space}/{}", workspace.replace('\\', "/"))
}

/// Префікс кроку `unica.run {"workspace":<адреса>,"op":…`: `workspace` — перше поле, на верхньому рівні поруч з `op`.
pub fn run_head(address: &str, op: &str) -> String {
    let ws = serde_json::to_string(address).unwrap_or_default();
    let op = serde_json::to_string(op).unwrap_or_default();
    format!("unica.run {{\"workspace\":{ws},\"op\":{op}")
}

/// `Format-KitUnicaRun` для `push` набору з `force:true` (єдиний виклик, який друкує kit після `verify`): рядок у формі
/// Уніки 0.16. `dryRun:true` першим — конвенція kit; ім'я набору — JSON-рядок (кирилиця лишається читабельною).
pub fn push_step(address: &str, source_set: &str) -> String {
    let key = serde_json::to_string(source_set).unwrap_or_default();
    format!(
        "{},\"args\":{{\"sourceSet\":{key},\"force\":true}},\"dryRun\":true}}",
        run_head(address, "push")
    )
}

/// Перший надрукований крок і ознака «надруковано ЗУПИНКА»: стан одного виклику (`$script:KitNextStep`).
#[derive(Debug, Default)]
pub struct NextStep {
    first: Option<String>,
    stopped: bool,
}

impl NextStep {
    /// Запам'ятати крок, який команда щойно надрукувала; лишається перший.
    pub fn register(&mut self, step: &str) {
        if self.first.is_none() {
            self.first = Some(step.to_string());
        }
    }

    /// Останній рядок `next: <перший крок>` — лише коли крок був і рядків ЗУПИНКА не було.
    pub fn line(&self) -> Option<String> {
        match (&self.first, self.stopped) {
            (Some(s), false) => Some(format!("next: {s}")),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignOp {
    Push,
    Blocked,
}

/// Один точний крок вирівнювання пам'яті раннера для набору (`Get-KitAlignStep`).
#[derive(Debug, Clone)]
pub struct AlignStep {
    pub source_set: String,
    pub workspace: String,
    pub op: AlignOp,
    pub steps: Vec<String>,
    pub recipe: Option<String>,
}

/// `Write-KitSupplyStateNotComputed`: єдиний рядок «стан поставки не обчислено: <причина>».
fn state_not_computed_line(source_set: &str, reason: &str) -> String {
    let one = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("  стан поставки не обчислено: {one} (набір '{source_set}')")
}

/// `Get-KitAlignStep`: критерію немає — після verify крок завжди push force:true; виняток — CONFIGURATION з поставкою
/// вендора missing/stale/unknown: push без .cf упав би на повному завантаженні, це зупинка `Blocked` з рецептом.
/// `on_main_branch` обчислює викликач (поточна гілка = головна); він лише обирає варіант рецепту.
pub fn align_step(
    repo_root: &str,
    src: &Source,
    on_main_branch: bool,
    main_branch: &str,
    say: &dyn Fn(&str),
) -> AlignStep {
    let set = src.key.clone();
    let ws = src.workspace.clone();
    let state = if src.type_name == "CONFIGURATION" {
        supply::state(std::path::Path::new(&src.full_path))
    } else {
        State::None
    };
    let recipe_state = match &state {
        State::None | State::Current => {
            return AlignStep {
                steps: vec![push_step(&workspace_address(repo_root, &ws), &set)],
                source_set: set,
                workspace: ws,
                op: AlignOp::Push,
                recipe: None,
            };
        }
        State::Stale => RecipeState::Stale,
        State::Missing => RecipeState::Missing,
        State::Unknown(reason) => {
            say(&state_not_computed_line(&set, reason));
            RecipeState::Unknown
        }
    };
    let recipe = format!(
        "Вирівняти пам'ять раннера для '{set}' (воркспейс {ws}) зараз неможливо: push force без .cf упав би на повному завантаженні. {}",
        supply::recipe(
            &set,
            &ws,
            &workspace_address(repo_root, &ws),
            main_branch,
            recipe_state,
            Purpose::Stop,
            on_main_branch
        )
    );
    AlignStep {
        source_set: set,
        workspace: ws,
        op: AlignOp::Blocked,
        steps: Vec::new(),
        recipe: Some(recipe),
    }
}

/// `Write-KitAlignStep`: друк кроку push одразу після набору; для Blocked — нічого (зупинки друкує `write_align_stops`
/// останніми, після підсумку команди).
pub fn write_align_step(step: &AlignStep, next: &mut NextStep, say: &dyn Fn(&str)) {
    if step.op == AlignOp::Blocked {
        return;
    }
    say(&format!(
        "  Далі — вирівняти пам'ять раннера для '{}' (воркспейс {}; push: повне завантаження набору з git):",
        step.source_set, step.workspace
    ));
    for (i, s) in step.steps.iter().enumerate() {
        let tail = if s.starts_with("unica.run ") {
            "   — спершу так, потім той самий виклик з \"dryRun\":false"
        } else {
            ""
        };
        say(&format!("    {}. {s}{tail}", i + 1));
        next.register(s);
    }
    say(
        "    Уніка спитає людину про перезапис бази origin — це очікувано: не обходити й не повторювати без відповіді. Крок — лише в інтерактивній сесії (основній чи в субагенті), не в claude -p. Відповідь cancelled — зупинка й доповідь «база агента не вирівняна; наступний push відмовить», без повтору.",
    );
}

/// `Write-KitStopLines`: рядки «ЗУПИНКА: …» з готових текстів (відмова push дзеркала) — останніми, після них `next:` немає.
pub fn write_stop_lines(messages: &[String], next: &mut NextStep, say: &dyn Fn(&str)) {
    for m in messages {
        say(&format!("ЗУПИНКА: {m}"));
        next.stopped = true;
    }
}

/// `Write-KitAlignStops`: рядки «ЗУПИНКА: …» для кроків Blocked — останніми, після підсумку.
pub fn write_align_stops(steps: &[AlignStep], next: &mut NextStep, say: &dyn Fn(&str)) {
    for s in steps.iter().filter(|s| s.op == AlignOp::Blocked) {
        say(&format!("ЗУПИНКА: {}", s.recipe.as_deref().unwrap_or("")));
        next.stopped = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_step_keeps_cyrillic_and_order() {
        assert_eq!(
            push_step("repo/Доработки_ws", "Доработки"),
            r#"unica.run {"workspace":"repo/Доработки_ws","op":"push","args":{"sourceSet":"Доработки","force":true},"dryRun":true}"#
        );
    }

    #[test]
    fn workspace_address_lowercases_space_and_keeps_workspace_case() {
        assert_eq!(
            workspace_address("C:\\Git\\Smp_OnlineExchange", "СМП_ОнлайнОбменДанными"),
            "smp_onlineexchange/СМП_ОнлайнОбменДанными"
        );
        assert_eq!(workspace_address("R:/x/Repo/", "a/b"), "repo/a/b");
        assert_eq!(workspace_address("R:\\x\\Repo", "a\\b"), "repo/a/b");
    }

    #[test]
    fn next_line_is_the_first_step_and_vanishes_after_a_stop() {
        let mut n = NextStep::default();
        assert_eq!(n.line(), None);
        n.register("перший");
        n.register("другий");
        assert_eq!(n.line().as_deref(), Some("next: перший"));
        let step = AlignStep {
            source_set: "base".into(),
            workspace: "w".into(),
            op: AlignOp::Blocked,
            steps: vec![],
            recipe: Some("рецепт".into()),
        };
        write_align_stops(&[step], &mut n, &|_| {});
        assert_eq!(n.line(), None);
    }

    #[test]
    fn unreadable_supply_state_prints_the_reason_on_one_line() {
        assert_eq!(
            state_not_computed_line("base", "збій\nчитання  поставки"),
            "  стан поставки не обчислено: збій читання поставки (набір 'base')"
        );
    }
}
