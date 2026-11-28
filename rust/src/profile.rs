// Профіль процесу (ADR-0003; tools/lib/KitProfile.psm1): шари від нижнього до верхнього — машинний
// (`$XDG_CONFIG_HOME/v8storagekit/profile.json`, типово `~/.config/…`), проєктний
// (`.agents/kit.profile.json`) і локальний (`.agents/kit.profile.local.json`). Об'єкти зливаються,
// масиви й скаляри замінюються цілком. Імена полів нечутливі до регістру, як у хештаблиці PowerShell.
// Поля, якого немає, команда не вгадує: умовчання вона дає сама.
//
// Тут же — дві дрібні функції JSON «як у PowerShell», спільні з хуком старту (session_start.rs).

use crate::git;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// Профіль не прочитано: код виходу й текст без префікса `<команда>: ERROR`.
#[derive(Debug, PartialEq, Eq)]
pub struct ProfileError {
    pub code: i32,
    pub message: String,
}

/// Шар профілю, від нижнього до верхнього.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Machine,
    Project,
    Local,
}

/// Злитий профіль checkout-а.
#[derive(Debug)]
pub struct Profile {
    data: Value,
    /// Корінь checkout-а (для тексту помилок про відсутнє поле).
    root: PathBuf,
    /// Прочитані шари від нижнього до верхнього (ключі знижено): для `source_of`.
    layers: Vec<(Layer, Value)>,
}

impl Profile {
    /// Значення за шляхом `a.b.c`; None, коли проміжне поле — не об'єкт або ключа немає.
    pub fn value(&self, path: &str) -> Option<&Value> {
        let mut cur = &self.data;
        for key in path.split('.') {
            cur = cur.as_object()?.get(&key.to_lowercase())?;
        }
        Some(cur)
    }

    /// Профіль checkout-а `cwd`: корінь — `git rev-parse --show-toplevel`; не git — «не перевірено» (код 3).
    pub fn load(cwd: &Path) -> Result<Profile, ProfileError> {
        Profile::load_with(cwd, machine_profile_path())
    }

    /// Те саме з явним шляхом машинного шару (тести не чіпають оточення процесу).
    pub fn load_with(cwd: &Path, machine: PathBuf) -> Result<Profile, ProfileError> {
        let root = checkout_root(cwd)?;
        let files = [
            (Layer::Machine, machine),
            (
                Layer::Project,
                root.join(".agents").join("kit.profile.json"),
            ),
            (
                Layer::Local,
                root.join(".agents").join("kit.profile.local.json"),
            ),
        ];
        let mut data = Value::Object(Map::new());
        let mut layers = Vec::new();
        for (layer, path) in &files {
            if path.exists() {
                let v = read_layer(path)?;
                data = merge(data, v.clone());
                layers.push((*layer, v));
            }
        }
        // Спершу шари, потім простір імен v8storagekit (ADR-0020).
        Ok(Profile {
            data: apply_namespace(data),
            root,
            layers,
        })
    }

    /// Обов'язкове поле (`Get-KitProfileValue` без `-Default`): немає — код 3 з ім'ям поля й файлу.
    pub fn require(&self, path: &str) -> Result<&Value, ProfileError> {
        self.value(path).ok_or_else(|| ProfileError {
            code: 3,
            message: format!(
                "поле профілю \"{path}\" відсутнє (додай його в .agents/kit.profile.json у {})",
                self.root.display()
            ),
        })
    }

    /// Шар, з якого прийшло значення злитого профілю: найвищий шар, що має це поле. Простір імен ADR-0020
    /// враховано: коли хоч один шар має `v8storagekit.<секція>`, значення секції беруть звідти.
    pub fn source_of(&self, path: &str) -> Option<Layer> {
        let segs: Vec<String> = path.split('.').map(str::to_lowercase).collect();
        let first = segs.first()?;
        let ns_has = first != "version"
            && self.layers.iter().any(|(_, v)| {
                v.get("v8storagekit")
                    .and_then(|n| n.as_object())
                    .is_some_and(|n| n.contains_key(first))
            });
        let mut full: Vec<&str> = Vec::new();
        if ns_has {
            full.push("v8storagekit");
        }
        full.extend(segs.iter().map(String::as_str));
        self.layers
            .iter()
            .rev()
            .find(|(_, v)| {
                let mut cur = v;
                for k in &full {
                    match cur.as_object().and_then(|o| o.get(*k)) {
                        Some(n) => cur = n,
                        None => return false,
                    }
                }
                true
            })
            .map(|(l, _)| *l)
    }
}

/// Корінь ГОЛОВНОГО checkout — батько `git rev-parse --path-format=absolute --git-common-dir`
/// (`Get-KitMainRoot`); не git — код 3.
pub fn main_root(cwd: &Path) -> Result<PathBuf, ProfileError> {
    let not_git = || ProfileError {
        code: 3,
        message: format!("не git-репозиторій: {}", cwd.display()),
    };
    if !cwd.exists() {
        return Err(not_git());
    }
    let out = git::run(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        None,
        true,
    )
    .map_err(|_| not_git())?;
    if out.code != 0 {
        return Err(not_git());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next().unwrap_or("").trim();
    let common = PathBuf::from(first.replace('/', "\\"));
    match common.parent() {
        Some(p) if !first.is_empty() => Ok(p.to_path_buf()),
        _ => Err(not_git()),
    }
}

/// Шлях усередині головного checkout (`Resolve-KitInsidePath`): без `..`, `.`, порожніх сегментів, не
/// абсолютний — інакше `.gitignore` його не покриє. Повертає нормалізований шлях з `/`.
pub fn inside_path(value: &str, field: &str) -> Result<String, ProfileError> {
    let unified = value.trim().replace('\\', "/");
    let trimmed = unified.trim_end_matches('/');
    let clean = trimmed.strip_prefix("./").unwrap_or(trimmed);
    let b = clean.as_bytes();
    let rooted =
        clean.starts_with('/') || (b.len() > 1 && b[1] == b':' && b[0].is_ascii_alphabetic());
    if clean.is_empty() || rooted || clean.split('/').any(|s| matches!(s, "" | "." | "..")) {
        return Err(ProfileError {
            code: 3,
            message: format!(
                "поле профілю \"{field}\" має бути шляхом відносно головного checkout, без '..': отримано \"{value}\""
            ),
        });
    }
    Ok(clean.to_string())
}

/// Тека процесу в ГОЛОВНОМУ checkout (`Get-KitAgentsDir`): `out`, `sdd`, `briefs` чи `private`
/// (`private.dir` профілю, типово `.agents/private`). `create` створює теку й кладе `.gitignore` з `*`.
pub fn agents_dir(cwd: &Path, name: &str, create: bool) -> Result<PathBuf, ProfileError> {
    agents_dir_with(cwd, name, create, machine_profile_path())
}

pub fn agents_dir_with(
    cwd: &Path,
    name: &str,
    create: bool,
    machine: PathBuf,
) -> Result<PathBuf, ProfileError> {
    if !matches!(name, "out" | "sdd" | "private" | "briefs") {
        return Err(ProfileError {
            code: 2,
            message: format!("невідома тека процесу: {name}"),
        });
    }
    let main = main_root(cwd)?;
    let rel = if name == "private" {
        let profile = Profile::load_with(cwd, machine)?;
        match profile.value("private.dir") {
            Some(v) => inside_path(&ps_string(v), "private.dir")?,
            None => ".agents/private".to_string(),
        }
    } else {
        format!(".agents/{name}")
    };
    let dir = main.join(rel.replace('/', "\\"));
    if create {
        std::fs::create_dir_all(&dir).map_err(|e| ProfileError {
            code: 1,
            message: format!("не створено {}: {e}", dir.display()),
        })?;
        let ignore = dir.join(".gitignore");
        if !ignore.exists() {
            std::fs::write(&ignore, "*\n").map_err(|e| ProfileError {
                code: 1,
                message: format!("не записано {}: {e}", ignore.display()),
            })?;
        }
    }
    Ok(dir)
}

/// Значення JSON із порядком ключів, як у файлі (serde_json без `preserve_order` його губить).
#[derive(Debug, Clone, PartialEq)]
pub enum Ordered {
    Object(Vec<(String, Ordered)>),
    Array(Vec<Ordered>),
    Scalar(Value),
}

impl Ordered {
    /// Поле об'єкта з точним ім'ям (регістр як у файлі).
    pub fn get(&self, key: &str) -> Option<&Ordered> {
        match self {
            Ordered::Object(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn keys(&self) -> Vec<&str> {
        match self {
            Ordered::Object(items) => items.iter().map(|(k, _)| k.as_str()).collect(),
            _ => Vec::new(),
        }
    }
}

impl<'de> serde::Deserialize<'de> for Ordered {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Ordered;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<Ordered, A::Error> {
                let mut items = Vec::new();
                while let Some((k, v)) = a.next_entry::<String, Ordered>()? {
                    items.push((k, v));
                }
                Ok(Ordered::Object(items))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<Ordered, A::Error> {
                let mut items = Vec::new();
                while let Some(v) = a.next_element::<Ordered>()? {
                    items.push(v);
                }
                Ok(Ordered::Array(items))
            }
            fn visit_bool<E>(self, v: bool) -> Result<Ordered, E> {
                Ok(Ordered::Scalar(Value::Bool(v)))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Ordered, E> {
                Ok(Ordered::Scalar(Value::from(v)))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Ordered, E> {
                Ok(Ordered::Scalar(Value::from(v)))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Ordered, E> {
                Ok(Ordered::Scalar(Value::from(v)))
            }
            fn visit_str<E>(self, v: &str) -> Result<Ordered, E> {
                Ok(Ordered::Scalar(Value::String(v.to_string())))
            }
            fn visit_unit<E>(self) -> Result<Ordered, E> {
                Ok(Ordered::Scalar(Value::Null))
            }
        }
        d.deserialize_any(V)
    }
}

/// Сирий файл ПРОЄКТНОГО шару `.agents/kit.profile.json` checkout-а `cwd` з порядком ключів і регістром як у
/// файлі (для `kit-setup -SetVersion`: `Profile::load` знижує регістр). Файлу немає — порожній об'єкт; не
/// читається чи не об'єкт — як у `load`.
pub fn raw_project_layer(cwd: &Path) -> Result<Ordered, ProfileError> {
    let path = checkout_root(cwd)?.join(".agents").join("kit.profile.json");
    if !path.exists() {
        return Ok(Ordered::Object(Vec::new()));
    }
    let shown = path.display();
    let bytes = std::fs::read(&path).map_err(|e| ProfileError {
        code: 3,
        message: format!("не читається {shown}: {e}"),
    })?;
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let text = strip_json_comments(&String::from_utf8_lossy(body));
    if text.trim().is_empty() {
        return Ok(Ordered::Object(Vec::new()));
    }
    match serde_json::from_str::<Ordered>(&text) {
        Ok(o @ Ordered::Object(_)) => Ok(o),
        Ok(_) => Err(ProfileError {
            code: 1,
            message: format!("не читається {shown}: очікувався JSON-об'єкт"),
        }),
        Err(e) => Err(ProfileError {
            code: 3,
            message: format!("не читається {shown}: {e}"),
        }),
    }
}

/// Простір імен `v8storagekit` (ADR-0020): у репозиторії, де профіль ділять v8storagekit і agent-kit, наявна
/// секція першого рівня `v8storagekit.<секція>` заміняє верхню `<секцію>` ЦІЛКОМ, без злиття (інакше
/// `v8storagekit.tests` без `levels` пропустив би рівні тестів іншої зони). `v8storagekit.version` — не
/// секція, а версія проєкту (`project_version`). Ключі вже в нижньому регістрі (`lower_keys`).
pub fn apply_namespace(data: Value) -> Value {
    let Value::Object(mut top) = data else {
        return data;
    };
    if let Some(Value::Object(ns)) = top.get("v8storagekit").cloned() {
        for (k, v) in ns {
            if k != "version" {
                top.insert(k, v);
            }
        }
    }
    Value::Object(top)
}

/// Версія проєкту для v8storagekit (ADR-0020).
#[derive(Debug, PartialEq, Eq)]
pub enum ProjectVersion {
    /// Версію не задано: поля немає (або лише чужий `kit.version` < 1.0.0 — agent-kit). Хук рахує від 0.1.0.
    Unset,
    Set(String),
    /// `v8storagekit.version` є, але не x.y.z.
    Bad,
}

/// Версія проєкту з ОДНОГО JSON-об'єкта профілю (ключі будь-якого регістру): `v8storagekit.version`; немає — тимчасово
/// `kit.version`, лише коли він ≥ 1.0.0 (agent-kit на лінії 0.x, v8storagekit — 1.x). Невалідний `kit.version` — чужий,
/// мовчки ігнорується.
fn get_ci<'a>(obj: &'a Value, name: &str) -> Option<&'a Value> {
    obj.as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

pub fn project_version(json: &Value) -> ProjectVersion {
    let field = |sec: &str| get_ci(json, sec).and_then(|s| get_ci(s, "version"));
    match field("v8storagekit") {
        Some(Value::Null) | None => {}
        Some(v) => {
            let s = ps_string(v);
            return if is_version(&s) {
                ProjectVersion::Set(s)
            } else {
                ProjectVersion::Bad
            };
        }
    }
    if let Some(v) = field("kit") {
        let s = ps_string(v);
        if let Some((major, _, _)) = parse_version(&s).filter(|_| is_version(&s))
            && major >= 1
        {
            return ProjectVersion::Set(s);
        }
    }
    ProjectVersion::Unset
}

pub fn is_version(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Версія x.y.z як кортеж; переповнення — None (у PowerShell [version] кидав виняток).
pub fn parse_version(s: &str) -> Option<(i32, i32, i32)> {
    let mut it = s.split('.').map(|p| p.parse::<i32>().ok());
    match (it.next()??, it.next()??, it.next()??, it.next()) {
        (a, b, c, None) => Some((a, b, c)),
        _ => None,
    }
}

fn checkout_root(cwd: &Path) -> Result<PathBuf, ProfileError> {
    let not_git = || ProfileError {
        code: 3,
        message: format!("не git-репозиторій: {}", cwd.display()),
    };
    if !cwd.exists() {
        return Err(not_git());
    }
    let out =
        git::run(cwd, &["rev-parse", "--show-toplevel"], None, true).map_err(|_| not_git())?;
    if out.code != 0 {
        return Err(not_git());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next().unwrap_or("").trim();
    if first.is_empty() {
        return Err(not_git());
    }
    Ok(PathBuf::from(first.replace('/', "\\")))
}

fn machine_profile_path() -> PathBuf {
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(x) => PathBuf::from(x),
        None => {
            let home = std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .or_else(|| std::env::var_os("HOME"))
                .unwrap_or_default();
            PathBuf::from(home).join(".config")
        }
    };
    base.join("v8storagekit").join("profile.json")
}

/// Шар профілю: UTF-8 (BOM знімається), коментарі `//` і `/* */` дозволені, порожній файл — порожній шар.
fn read_layer(path: &Path) -> Result<Value, ProfileError> {
    let shown = path.display();
    let bytes = std::fs::read(path).map_err(|e| ProfileError {
        code: 3,
        message: format!("не читається {shown}: {e}"),
    })?;
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let text = strip_json_comments(&String::from_utf8_lossy(body));
    if text.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let value: Value = serde_json::from_str(&text).map_err(|e| ProfileError {
        code: 3,
        message: format!("не читається {shown}: {e}"),
    })?;
    match value {
        Value::Object(_) => Ok(lower_keys(value)),
        // PowerShell тут падав на прив'язці параметра [hashtable]: це збій, а не «не перевірено».
        _ => Err(ProfileError {
            code: 1,
            message: format!("не читається {shown}: очікувався JSON-об'єкт"),
        }),
    }
}

fn lower_keys(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .map(|(k, v)| (k.to_lowercase(), lower_keys(v)))
                .collect(),
        ),
        other => other,
    }
}

/// Верхній шар доповнює нижній: об'єкти зливаються, масиви й скаляри замінюються цілком.
fn merge(base: Value, over: Value) -> Value {
    match (base, over) {
        (Value::Object(mut b), Value::Object(o)) => {
            for (k, v) in o {
                let merged = match b.remove(&k) {
                    Some(old @ Value::Object(_)) if v.is_object() => merge(old, v),
                    _ => v,
                };
                b.insert(k, merged);
            }
            Value::Object(b)
        }
        (_, over) => over,
    }
}

/// Значення JSON так, як його дає `[string]` PowerShell після ConvertFrom-Json. Об'єкт — текст `@{…}`,
/// що ніколи не є версією.
pub fn ps_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(items) => {
            items.iter().map(ps_string).collect::<Vec<_>>().join(" ")
        }
        serde_json::Value::Object(_) => "@{}".to_string(),
    }
}

/// JSON без коментарів `//` (до кінця рядка) і `/* */` поза рядковими літералами; коментар стає пробілом.
pub fn strip_json_comments(text: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut in_string = false;
    while i < c.len() {
        let ch = c[i];
        if in_string {
            out.push(ch);
            if ch == '\\' && i + 1 < c.len() {
                out.push(c[i + 1]);
                i += 2;
                continue;
            }
            if ch == '"' {
                in_string = false;
            }
            i += 1;
        } else if ch == '"' {
            in_string = true;
            out.push(ch);
            i += 1;
        } else if ch == '/' && c.get(i + 1) == Some(&'/') {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
            out.push(' ');
        } else if ch == '/' && c.get(i + 1) == Some(&'*') {
            i += 2;
            while i < c.len() && !(c[i] == '*' && c.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
            out.push(' ');
        } else {
            out.push(ch);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bare(data: Value) -> Profile {
        Profile {
            data,
            root: PathBuf::new(),
            layers: Vec::new(),
        }
    }

    #[test]
    fn layers_merge_objects_and_replace_the_rest() {
        let low =
            lower_keys(serde_json::json!({ "PR": { "Base": "main", "x": 1 }, "list": [1, 2] }));
        let high = lower_keys(serde_json::json!({ "pr": { "base": "develop" }, "list": [3] }));
        let merged = merge(low, high);
        let profile = bare(merged);
        assert_eq!(
            profile.value("pr.base"),
            Some(&Value::String("develop".into()))
        );
        assert_eq!(profile.value("pr.x"), Some(&Value::from(1)));
        assert_eq!(profile.value("list"), Some(&serde_json::json!([3])));
        assert_eq!(profile.value("pr.base.deeper"), None);
    }

    #[test]
    fn namespace_section_replaces_whole_top_section() {
        // v8storagekit.tests без levels: рівні Linux верхнього tests НЕ просочуються (заміна, не злиття).
        let data = lower_keys(serde_json::json!({
            "tests": { "default": "gateway", "levels": { "gateway": { "command": ["npx", "vitest"] } } },
            "pr": { "base": "main", "afterMerge": [{ "paths": ["**"], "run": ["linux-cmd"] }] },
            "V8StorageKit": { "tests": { "default": "yaxunit" }, "version": "1.6.14" }
        }));
        let p = bare(apply_namespace(data));
        assert_eq!(
            p.value("tests.default"),
            Some(&Value::String("yaxunit".into()))
        );
        assert_eq!(p.value("tests.levels"), None);
        assert_eq!(
            p.value("pr.base"),
            Some(&Value::String("main".into())),
            "секція без перекриття лишається"
        );
        assert_eq!(
            p.value("version"),
            None,
            "version простору імен — не секція"
        );
        // Контроль: без простору імен — верхні секції як були.
        let plain = bare(apply_namespace(lower_keys(
            serde_json::json!({ "tests": { "levels": { "a": {} } } }),
        )));
        assert!(plain.value("tests.levels").is_some());
    }

    #[test]
    fn project_version_namespace_then_foreign_kit_version_only_from_1_0() {
        let v = |j: serde_json::Value| project_version(&j);
        assert_eq!(
            v(
                serde_json::json!({ "v8storagekit": { "version": "1.6.14" }, "kit": { "version": "0.11.5" } })
            ),
            ProjectVersion::Set("1.6.14".into())
        );
        assert_eq!(
            v(serde_json::json!({ "kit": { "version": "1.6.12" } })),
            ProjectVersion::Set("1.6.12".into())
        );
        assert_eq!(
            v(serde_json::json!({ "kit": { "version": "0.4.2" } })),
            ProjectVersion::Unset,
            "версія agent-kit — не наша"
        );
        assert_eq!(
            v(serde_json::json!({ "kit": { "version": "x" } })),
            ProjectVersion::Unset,
            "невалідний чужий — мовчки"
        );
        assert_eq!(
            v(serde_json::json!({ "V8StorageKit": { "Version": "nope" } })),
            ProjectVersion::Bad
        );
        assert_eq!(v(serde_json::json!({})), ProjectVersion::Unset);
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kit-profile-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // Без префікса `\\?\`: git його не розуміє.
        let full = d.canonicalize().unwrap();
        PathBuf::from(full.to_string_lossy().trim_start_matches(r"\\?\"))
    }

    fn g(dir: &Path, args: &[&str]) {
        let out = git::run(dir, args, None, true).unwrap();
        assert_eq!(
            out.code,
            0,
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// Головний checkout з одним комітом.
    fn repo(tag: &str) -> PathBuf {
        let d = tmp(tag);
        g(&d, &["init", "-q"]);
        g(
            &d,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
        d
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn inside_path_accepts_relative_and_rejects_outward_paths() {
        assert_eq!(inside_path(r".\a\b/", "f").unwrap(), "a/b");
        // Контроль: кожна форма «назовні» — код 3 з ім'ям поля.
        for bad in [
            "../x", "a/../b", "/abs", "C:/x", r"C:\x", ".", "", "  ", "a//b",
        ] {
            let e = inside_path(bad, "private.dir").unwrap_err();
            assert_eq!(e.code, 3, "{bad:?}");
            assert!(e.message.contains("\"private.dir\""), "{}", e.message);
        }
    }

    #[test]
    fn require_names_field_and_file_when_missing() {
        let r = repo("require");
        write(
            &r.join(".agents/kit.profile.json"),
            r#"{ "pr": { "Base": "main" } }"#,
        );
        let p = Profile::load_with(&r, r.join("no-machine.json")).unwrap();
        assert_eq!(p.require("pr.base").unwrap(), "main");
        let e = p.require("pr.missing").unwrap_err();
        assert_eq!(e.code, 3);
        assert!(e.message.contains("\"pr.missing\""), "{}", e.message);
        assert!(e.message.contains("kit.profile.json"), "{}", e.message);
    }

    #[test]
    fn source_of_names_the_layer_that_gave_the_value() {
        let r = repo("source");
        let machine = r.join("machine.json");
        write(
            &machine,
            r#"{ "a": 1, "b": 1, "ns_only": 1, "tests": { "x": "m" } }"#,
        );
        write(
            &r.join(".agents/kit.profile.json"),
            r#"{ "b": 2, "c": 2, "v8storagekit": { "tests": { "x": "p" } } }"#,
        );
        write(&r.join(".agents/kit.profile.local.json"), r#"{ "c": 3 }"#);
        let p = Profile::load_with(&r, machine).unwrap();
        assert_eq!(p.source_of("a"), Some(Layer::Machine));
        assert_eq!(
            p.source_of("b"),
            Some(Layer::Project),
            "проєкт перекриває машину"
        );
        assert_eq!(
            p.source_of("c"),
            Some(Layer::Local),
            "локальний перекриває проєкт"
        );
        assert_eq!(p.source_of("zzz"), None);
        // Простір імен: tests.x — з v8storagekit.tests проєктного шару, а не з машинного tests.
        assert_eq!(p.value("tests.x").unwrap(), "p");
        assert_eq!(p.source_of("tests.x"), Some(Layer::Project));
    }

    #[test]
    fn main_root_from_worktree_is_the_main_checkout_and_non_git_is_code_3() {
        let r = repo("mainroot");
        let wt = r.join(".worktrees").join("w1");
        g(
            &r,
            &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "w1"],
        );
        assert_eq!(main_root(&wt).unwrap(), r);
        assert_eq!(main_root(&r).unwrap(), r);
        // Контроль: toplevel worktree — сама worktree, а не головний.
        assert_eq!(checkout_root(&wt).unwrap(), wt);
        let plain = tmp("mainroot-plain");
        assert_eq!(main_root(&plain).unwrap_err().code, 3);
        assert_eq!(main_root(&plain.join("no-such")).unwrap_err().code, 3);
    }

    #[test]
    fn agents_dir_lives_in_main_checkout_with_ignore_file() {
        let r = repo("agents");
        let wt = r.join(".worktrees").join("w1");
        g(
            &r,
            &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "w1"],
        );
        let none = r.join("no-machine.json");
        let sdd = agents_dir_with(&wt, "sdd", true, none.clone()).unwrap();
        assert_eq!(sdd, r.join(".agents").join("sdd"));
        assert_eq!(
            std::fs::read_to_string(sdd.join(".gitignore")).unwrap(),
            "*\n"
        );
        // Без create — лише шлях.
        let out = agents_dir_with(&wt, "out", false, none.clone()).unwrap();
        assert!(!out.exists());
        assert_eq!(
            agents_dir_with(&wt, "nope", false, none.clone())
                .unwrap_err()
                .code,
            2
        );
        // private: типово .agents/private; з профілю — шлях усередині; назовні — код 3.
        assert_eq!(
            agents_dir_with(&r, "private", false, none.clone()).unwrap(),
            r.join(".agents").join("private")
        );
        write(
            &r.join(".agents/kit.profile.json"),
            r#"{ "private": { "dir": "../out" } }"#,
        );
        assert_eq!(
            agents_dir_with(&r, "private", false, none.clone())
                .unwrap_err()
                .code,
            3
        );
        write(
            &r.join(".agents/kit.profile.json"),
            r#"{ "private": { "dir": "priv/x" } }"#,
        );
        assert_eq!(
            agents_dir_with(&r, "private", true, none).unwrap(),
            r.join("priv").join("x")
        );
    }

    #[test]
    fn raw_project_layer_keeps_key_order_and_case() {
        let r = repo("raw");
        assert_eq!(raw_project_layer(&r).unwrap(), Ordered::Object(Vec::new()));
        write(
            &r.join(".agents/kit.profile.json"),
            "// c\n{ \"Zeta\": 1, \"alpha\": { \"B\": [1, {\"y\": 2}], \"a\": null }, \"Mid\": \"s\" }",
        );
        let raw = raw_project_layer(&r).unwrap();
        assert_eq!(raw.keys(), vec!["Zeta", "alpha", "Mid"]);
        assert_eq!(raw.get("alpha").unwrap().keys(), vec!["B", "a"]);
        assert_eq!(
            raw.get("Mid"),
            Some(&Ordered::Scalar(Value::String("s".into())))
        );
        write(&r.join(".agents/kit.profile.json"), "[1]");
        assert_eq!(raw_project_layer(&r).unwrap_err().code, 1);
        write(&r.join(".agents/kit.profile.json"), "{ nope");
        assert_eq!(raw_project_layer(&r).unwrap_err().code, 3);
    }
}
