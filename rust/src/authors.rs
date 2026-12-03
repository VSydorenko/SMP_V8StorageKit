// Мапінг авторів сховища на git-особу (`tools/lib/Authors.psm1`): файл `AUTHORS` у корені репозиторію. Рядок на
// логін — `<логін>=Ім'я <пошта>`, рядок на версію — `<ключ джерела>#<версія>=Ім'я <пошта>` (має перевагу). Ключі
// порівнюються без регістру, як хеш-таблиця PowerShell.

use crate::storage_report::VersionRecord;
use regex::Regex;
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    pub name: String,
    pub email: String,
}

pub type AuthorMap = HashMap<String, Author>;

fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// `Read-AuthorMap`.
pub fn read_author_map(path: &Path) -> Result<AuthorMap, String> {
    if !path.exists() {
        return Err(format!(
            "Файл мапінгу авторів не знайдено: {}",
            path.display()
        ));
    }
    let raw = std::fs::read(path).map_err(|e| format!("'{}': {e}", path.display()))?;
    let text = String::from_utf8_lossy(&raw);
    let text = text.trim_start_matches('\u{feff}');
    let line_re = Regex::new(r"^(?<key>.+?)=(?<name>.+?)\s*<(?<mail>[^>]+)>\s*$")
        .map_err(|e| e.to_string())?;
    let version_key = Regex::new(r"^.+#[1-9]\d*$").map_err(|e| e.to_string())?;
    let shown = path.display();

    let mut map: AuthorMap = HashMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some(m) = line_re.captures(trimmed) else {
            continue;
        };
        let key = m["key"].trim().to_string();
        let name = m["name"].trim().to_string();
        let mail = m["mail"].trim().to_string();

        if key.contains('#') && !version_key.is_match(&key) {
            return Err(format!(
                "Рядок '{key}' у {shown} містить '#', але не має форми <ключ джерела>#<версія> (наприклад base#69). Законні форми рядка: <логін сховища>=Ім'я <пошта> і <ключ джерела>#<версія>=Ім'я <пошта>, де ключ джерела — з маніфесту, а версія — число, номер версії сховища."
            ));
        }
        if name.contains(['<', '>', '=']) {
            return Err(format!(
                "Рядок користувача сховища '{key}' у {shown} розпізнався з підозрілим іменем «{name}» — воно містить <, > або =, чого в справжньому git-імені не буває. Найімовірніша причина: два файли AUTHORS зʼєднали докупи, а перший не мав завершального порожнього рядка, тож його останній рядок склеївся з першим рядком другого файлу. Перевірте кінець файлу перед рядком '{key}' і розділіть їх порожнім рядком."
            ));
        }
        let entry = Author { name, email: mail };
        if let Some(existing) = map.get(&lower(&key))
            && (lower(&existing.name) != lower(&entry.name)
                || lower(&existing.email) != lower(&entry.email))
        {
            return Err(format!(
                "Ключ '{key}' зустрічається в {shown} більше одного разу з різними git-особами: «{} <{}>» і «{} <{}>». Залиште в файлі один правильний рядок для цього ключа.",
                existing.name, existing.email, entry.name, entry.email
            ));
        }
        map.insert(lower(&key), entry);
    }
    Ok(map)
}

/// `Resolve-Author`: рядок на версію важливіший за рядок на логін і рятує версію з порожнім `User`.
pub fn resolve_author(
    map: &AuthorMap,
    storage_user: &str,
    source_key: &str,
    version: i64,
) -> Result<Author, String> {
    if let Some(a) = map.get(&lower(&format!("{source_key}#{version}"))) {
        return Ok(a.clone());
    }
    if storage_user.trim().is_empty() {
        return Err("Версія сховища не має зафіксованого автора (поле User порожнє). Звіт сховища, ймовірно, обрізаний або пошкоджений — перевірте цю версію в Конфігураторі вручну.".to_string());
    }
    if let Some(a) = map.get(&lower(storage_user)) {
        return Ok(a.clone());
    }
    Err(format!(
        "Користувача сховища '{storage_user}' немає у файлі AUTHORS. Додайте рядок «{storage_user}=Ім'я <пошта>» і повторіть запуск."
    ))
}

/// `Get-KitUnattributedVersions`: версії без автора — ні рядка `<ключ>#<версія>`, ні рядка на логін.
pub fn unattributed<'a>(
    map: &AuthorMap,
    source_key: &str,
    versions: &'a [VersionRecord],
) -> Vec<&'a VersionRecord> {
    versions
        .iter()
        .filter(|v| {
            !map.contains_key(&lower(&format!("{source_key}#{}", v.version)))
                && (v.user.trim().is_empty() || !map.contains_key(&lower(&v.user)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(tag: &str, text: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("kit-authors-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("AUTHORS");
        std::fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn per_version_line_beats_login_line_and_keys_ignore_case() {
        let p = write("a", "ivan=Іван <i@x.ua>\nBase#7=Петро <p@x.ua>\n");
        let map = read_author_map(&p).unwrap();
        assert_eq!(
            resolve_author(&map, "IVAN", "base", 3).unwrap().name,
            "Іван"
        );
        assert_eq!(
            resolve_author(&map, "ivan", "base", 7).unwrap().name,
            "Петро"
        );
        assert!(resolve_author(&map, "", "base", 3).is_err());
        assert!(resolve_author(&map, "ghost", "base", 3).is_err());
    }

    #[test]
    fn glued_lines_and_bad_version_keys_stop() {
        let p = write("b", "a=Імʼя <a@x.ua>b=Інше <b@x.ua>\n");
        assert!(
            read_author_map(&p)
                .unwrap_err()
                .contains("підозрілим іменем")
        );
        let p = write("c", "base#v69=Імʼя <a@x.ua>\n");
        assert!(read_author_map(&p).unwrap_err().contains("не має форми"));
        let p = write("d", "u=Один <a@x.ua>\nu=Інший <b@x.ua>\n");
        assert!(
            read_author_map(&p)
                .unwrap_err()
                .contains("більше одного разу")
        );
    }
}
