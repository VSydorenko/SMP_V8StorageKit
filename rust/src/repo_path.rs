// Нормалізація шляху всередині репозиторію — одна на всі перевірки `check` (#134): `build-artifacts` і страж
// vendor (через `check::gitq::under_ci`) порівнюють шляхи тією самою формою, а не кожен своїм `to_lowercase`.

use crate::case_guard::fold;

/// Шлях без сегментів `.` і порожніх, з розгорнутими `..`, роздільники `/`. `..` понад корінь — помилка (fail-closed:
/// шлях поза репозиторієм перевірити неможливо, а мовчання читалося б як «нічого не відстежується»). Порожній
/// результат — сам корінь.
pub fn normalize(path: &str) -> Result<String, String> {
    let mut parts: Vec<&str> = Vec::new();
    let unified = path.replace('\\', "/");
    for seg in unified.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!("шлях '{path}' виходить за корінь репозиторію"));
                }
            }
            s => parts.push(s),
        }
    }
    Ok(parts.join("/"))
}

/// Ключ порівняння: нормалізований шлях зі складеним регістром (юнікодний `OrdinalIgnoreCase`, як у NTFS).
pub fn key(path: &str) -> Result<String, String> {
    Ok(fold(&normalize(path)?))
}

/// Чи лежить `entry` (будь-яка форма запису) у `prefix_key` (результат `key`) чи збігається з ним. Порожній
/// префікс — корінь, збігається з усім.
pub fn is_under(prefix_key: &str, entry: &str) -> bool {
    let f = fold(entry);
    prefix_key.is_empty()
        || f == prefix_key
        || f.strip_prefix(prefix_key)
            .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_collapses_segments() {
        assert_eq!(normalize(r"a//./b\c/").unwrap(), "a/b/c");
        assert_eq!(normalize("a/b/../c").unwrap(), "a/c");
        assert_eq!(normalize("./build").unwrap(), "build");
        assert_eq!(normalize("ws/..").unwrap(), "");
        assert!(normalize("a/../..").is_err());
    }

    #[test]
    fn key_folds_case_cyrillic() {
        assert_eq!(key("Ws/Збірка").unwrap(), key("ws/збірка/.").unwrap());
    }

    #[test]
    fn empty_prefix_is_root_and_matches_all() {
        assert!(is_under("", "any/file.xml"));
        assert!(is_under(&key("A/b").unwrap(), "a/B/c"));
        assert!(!is_under(&key("A/b").unwrap(), "a/bc"));
    }
}
