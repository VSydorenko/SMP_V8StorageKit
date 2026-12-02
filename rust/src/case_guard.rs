// Групи шляхів, що різняться лише регістром (`Get-KitCaseCollisions`, tools/lib/CaseGuard.psm1): складання за
// юнікодним `OrdinalIgnoreCase`, як у NTFS. `core.ignorecase` у git складає лише a–z, тому кириличну пару git
// вважає двома файлами, а NTFS — одним; ASCII-складання дало б на кирилиці хибне «колізій немає».

use std::collections::{BTreeSet, HashMap};

/// Простий верхній регістр символу (без розширення довжини) — як `OrdinalIgnoreCase`.
pub(crate) fn fold_char(c: char) -> char {
    let mut up = c.to_uppercase();
    match (up.next(), up.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

/// Те саме для рядка.
pub(crate) fn fold(path: &str) -> String {
    path.chars().map(fold_char).collect()
}

/// Групи (по два шляхи й більше), що збігаються без регістру: усередині групи й між групами — ординальний порядок.
pub fn case_collisions(paths: &[String]) -> Vec<Vec<String>> {
    let mut map: HashMap<String, BTreeSet<&str>> = HashMap::new();
    for p in paths {
        map.entry(fold(p)).or_default().insert(p.as_str());
    }
    let mut groups: Vec<Vec<String>> = map
        .into_values()
        .filter(|set| set.len() > 1)
        .map(|set| set.into_iter().map(str::to_string).collect())
        .collect();
    groups.sort();
    groups
}

/// `Assert-KitIndexMatchesDisk`: індекс піддерева ≡ файли на диску побайтово за іменем (Ordinal), без службових
/// файлів і поставки. Ігнорованих з диска не віднімає: викликач додає з `-f`. Розбіжність — `Err` до коміту.
pub fn assert_index_matches_disk(
    repo_root: &std::path::Path,
    repo_path: &str,
) -> Result<(), String> {
    use crate::tree_compare::{is_comparable_relative_path, relative_files};
    let prefix = repo_path
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    let out = crate::git::run(repo_root, &["ls-files", "-z", "--", &prefix], None, true)
        .map_err(|e| e.to_string())?;
    if out.code != 0 {
        return Err(format!(
            "git ls-files -- {prefix} завершився з кодом {}: {}",
            out.code,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let index: BTreeSet<String> = text
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(|p| {
            p.get(prefix.len()..)
                .unwrap_or(p)
                .trim_start_matches('/')
                .to_string()
        })
        .filter(|r| is_comparable_relative_path(r))
        .collect();
    let disk: BTreeSet<String> = relative_files(&repo_root.join(&prefix))?
        .into_iter()
        .collect();
    let only_index: Vec<&String> = index.difference(&disk).collect();
    let only_disk: Vec<&String> = disk.difference(&index).collect();
    if only_index.is_empty() && only_disk.is_empty() {
        return Ok(());
    }
    let fmt = |list: &[&String]| {
        let shown: Vec<&str> = list.iter().take(5).map(|s| s.as_str()).collect();
        let more = if list.len() > 5 {
            format!(", …і ще {}", list.len() - 5)
        } else {
            String::new()
        };
        format!("{}{more}", shown.join(", "))
    };
    Err(format!(
        "Індекс '{prefix}' не збігається з деревом на диску після git add — коміт не створено (ймовірна причина — перейменування лише регістром, яке git на Windows не розпізнав). Лише в індексі ({}): {}. Лише на диску ({}): {}.",
        only_index.len(),
        fmt(&only_index),
        only_disk.len(),
        fmt(&only_disk)
    ))
}

#[cfg(test)]
mod tests {
    use super::case_collisions;

    #[test]
    fn groups_cyrillic_pairs_and_sorts_ordinally() {
        let paths: Vec<String> = ["b/Файл.xml", "b/файл.xml", "a/X", "a/x", "c/y"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let groups = case_collisions(&paths);
        assert_eq!(
            groups,
            vec![
                vec!["a/X".to_string(), "a/x".to_string()],
                vec!["b/Файл.xml".to_string(), "b/файл.xml".to_string()],
            ]
        );
        assert!(case_collisions(&["a".to_string(), "a".to_string()]).is_empty());
    }
}
