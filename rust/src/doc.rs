// `kit doc` — читання великих спек і планів за розділами (порт tools/lib/KitDoc.psm1 + tools/commands/doc.psm1,
// ADR-0027 п. 3): зміст, один розділ, рядки A-B, пошук `find`. Вивід і коди — як у PowerShell-версії: 0 ок, 1 збій чи
// немає збігів, 2 помилка виклику, 3 не перевірено (немає поля профілю).
//
// Логіка не друкує й не завершує процес: `run` повертає `Outcome`; друкує обгортка в `main.rs`. Єдина відома
// відмінність від PowerShell: вираз `doc find` — діалект крейта `regex` (ADR-0025 п. 3), без lookaround і зворотних
// посилань; вираз, що не компілюється, — помилка виклику.

use crate::git;
use crate::markdown::{self, Heading};
use regex::{Regex, RegexBuilder};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const COMMAND: &str = "doc";

const USAGE: &str = "\
doc <файл>                       зміст: заголовки, діапазони рядків, КБ (великий файл: 2 рівні)
doc <файл> <§N | слова заголовка>  один розділ разом з підрозділами
doc <файл> <A-B>                 рядки A..B (замість sed -n)
doc find <regex> [-In specs|plans|docs] [-CaseSensitive] [-Max <n>=20]

Кожне читання завершується рядком \"next:\". Деталі: doc -Help <команда>; поля профілю: doc -Help profile.
Коди виходу: 0 ок, 1 збій/немає збігів, 2 помилка виклику, 3 не перевірено (немає поля профілю).";

const HELP_READ: &str = "\
doc <файл>                       зміст: заголовки з діапазонами рядків і КБ на розділ.
                                 До 3 рівнів заголовків; якщо виходить довше за ~1.5 КБ — 2 рівні
                                 і підказка \"-Level 3\" (doc <файл> -Level <n> — обрати рівень).
doc <файл> <§N | слова заголовка>  один розділ разом з підрозділами. Запит збігається із заголовком
                                 точно, потім як унікальна підстрока, потім за всіма його словами
                                 (будь-який порядок, без регістру); §6.4 або 6.4 збігається із
                                 заголовком з номером 6.4; кілька збігів — список точних команд.
doc <файл> <A-B>                 рядки A..B.
Кожне читання завершується \"next:\" — сусідні розділи як готові команди.";

const HELP_FIND: &str = "\
doc find <regex> [-In specs|plans|docs] [-CaseSensitive] [-Max <n>=20]
  Пошук у теках документації профілю (docs.specs, docs.plans, docs.docs). Без регістру, якщо немає
  -CaseSensitive. Вивід: групи за файлом, потім за найближчим заголовком; кожен збіг — \"рядок: текст\"
  із вікном навколо збігу. next: перший збіг як діапазон рядків.";

const HELP_PROFILE: &str = "\
Профіль (.agents/kit.profile.json), розділ \"docs\":
  specs, plans, docs        тека або список тек (find -In, пошук документа за ім'ям)";

/// Довідка за підкомандою або `None`, якщо такої теми немає.
pub fn help_topic(topic: &str) -> Option<&'static str> {
    match topic.to_lowercase().as_str() {
        "read" => Some(HELP_READ),
        "find" => Some(HELP_FIND),
        "profile" => Some(HELP_PROFILE),
        _ => None,
    }
}

pub fn usage() -> &'static str {
    USAGE
}

/// Поля профілю `docs.specs|plans|docs`: `None` — поля немає (чи `null`), `Some(vec)` — тека або список тек.
#[derive(Debug, Default, Clone)]
pub struct Fields {
    pub specs: Option<Vec<String>>,
    pub plans: Option<Vec<String>>,
    pub docs: Option<Vec<String>>,
}

#[derive(Debug, Default, Clone)]
pub struct Options {
    pub level: Option<String>,
    pub in_kind: Option<String>,
    pub case_sensitive: bool,
    pub max: Option<String>,
}

/// Результат: рядки stdout, рядки stderr (перший — `doc: ERROR …`), код виходу.
#[derive(Debug, Default)]
pub struct Outcome {
    pub out: Vec<String>,
    pub err: Vec<String>,
    pub code: i32,
}

enum Fail {
    Usage(String),
    NotChecked(String),
}

fn ok(out: Vec<String>) -> Outcome {
    Outcome {
        out,
        err: Vec::new(),
        code: 0,
    }
}

fn rx(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| {
        RegexBuilder::new(pattern)
            .case_insensitive(true)
            .build()
            .expect("шаблон doc")
    })
}

fn rx_ref_num() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    rx(&C, r"^§?\s*([0-9]+[a-z]?(?:\.[0-9]+[a-z]?)*)(?:[.)]|\s|$)")
}
fn rx_sec_num() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    rx(&C, r"^§?\s*([0-9]+[a-z]?(?:\.[0-9]+[a-z]?)*)\.?$")
}
fn rx_range() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    rx(&C, r"^L?([0-9]+)\s*-\s*L?([0-9]+)$")
}
fn rx_not_word() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    C.get_or_init(|| Regex::new(r"[^\p{L}\p{N}.]+").expect("шаблон doc"))
}
fn rx_safe_arg() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    C.get_or_init(|| Regex::new(r"^[\p{L}\p{N}_.§/+-]+$").expect("шаблон doc"))
}
fn rx_find_head() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    C.get_or_init(|| Regex::new(r"^ {0,3}(#{1,6})[ \t]+(.*?)[ \t#]*$").expect("шаблон doc"))
}

const SEP: &str = "   ·   ";
const TOC_BUDGET: usize = 1500;
const SNIPPET_WIDTH: usize = 56;

// --- дрібниці ---------------------------------------------------------------------------------

fn u16len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Підрядок за позиціями UTF-16 (як `Substring` у .NET).
fn u16_sub(s: &str, start: usize, len: usize) -> String {
    let v: Vec<u16> = s.encode_utf16().collect();
    let end = (start + len).min(v.len());
    String::from_utf16_lossy(&v[start.min(end)..end])
}

/// `0.0 КБ` — округлення половини вгору, як .NET на точних значеннях `байти/1024`.
fn format_kb(bytes: u64) -> String {
    let tenths = (bytes * 10 + 512) / 1024;
    format!("{}.{} КБ", tenths / 10, tenths % 10)
}

fn pad_left(s: &str, width: usize) -> String {
    let n = s.chars().count();
    format!("{}{s}", " ".repeat(width.saturating_sub(n)))
}

fn pad_right(s: &str, width: usize) -> String {
    let n = s.chars().count();
    format!("{s}{}", " ".repeat(width.saturating_sub(n)))
}

/// Як `ConvertTo-DocNumber`: нечисло — NaN.
pub fn to_number(v: &str) -> f64 {
    // .NET `TryParse` не знає `inf`/`nan` у скороченій формі, на відміну від `str::parse`.
    let t = v.trim();
    let bare = t.trim_start_matches(['+', '-']).to_ascii_lowercase();
    if bare == "inf" || bare == "nan" {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

fn quote(text: &str) -> String {
    if rx_safe_arg().is_match(text) {
        return text.to_string();
    }
    if text.contains('\'') && !text.contains(['"', '$', '`']) {
        return format!("\"{text}\"");
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn read_text(path: &Path) -> Result<String, Fail> {
    let bytes = std::fs::read(path)
        .map_err(|e| Fail::Usage(format!("не вдалося прочитати {}: {e}", path.display())))?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    Ok(text.replace("\r\n", "\n"))
}

fn resolve(path: &str, work_dir: &Path) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        work_dir.join(p)
    }
}

// --- розділи ----------------------------------------------------------------------------------

struct Found<'a> {
    head: Option<&'a Heading>,
    message: String,
    hits: Vec<&'a Heading>,
}

fn words(text: &str) -> String {
    rx_not_word()
        .replace_all(&text.to_lowercase(), " ")
        .trim()
        .to_string()
}

fn find_section<'a>(heads: &'a [Heading], query: &str) -> Found<'a> {
    let q = query.trim();
    let mut hits: Vec<&Heading> = Vec::new();
    if let Some(num) = rx_sec_num().captures(q) {
        for h in heads {
            if markdown::number_matches(&h.text, &num[1]) {
                hits.push(h);
            }
        }
    } else {
        let needle = q.to_lowercase();
        hits.extend(heads.iter().filter(|h| h.text.to_lowercase() == needle));
        if hits.is_empty() {
            hits.extend(
                heads
                    .iter()
                    .filter(|h| h.text.to_lowercase().contains(&needle)),
            );
        }
        if hits.is_empty() {
            let qw: Vec<String> = words(q)
                .split(' ')
                .filter(|w| !w.is_empty())
                .map(str::to_string)
                .collect();
            if !qw.is_empty() {
                for h in heads {
                    let hw = words(&h.text);
                    if qw.iter().all(|w| hw.contains(w.as_str())) {
                        hits.push(h);
                    }
                }
            }
        }
    }
    match hits.len() {
        1 => Found {
            head: Some(hits[0]),
            message: String::new(),
            hits: Vec::new(),
        },
        0 => Found {
            head: None,
            message: format!("немає розділу, що збігається з \"{q}\""),
            hits: Vec::new(),
        },
        n => Found {
            head: None,
            message: format!("\"{q}\" збігається з {n} розділами; уточніть запит"),
            hits,
        },
    }
}

/// Найкоротший аргумент, що однозначно веде до розділу: §N, текст, або рядки.
fn section_ref(heads: &[Heading], head: &Heading) -> String {
    if let Some(num) = rx_ref_num().captures(&head.text) {
        let r = find_section(heads, &format!("§{}", &num[1]));
        if r.head.is_some_and(|h| h.line == head.line) {
            return format!("§{}", &num[1]);
        }
    }
    let r = find_section(heads, &head.text);
    if r.head.is_some_and(|h| h.line == head.line) {
        return quote(&head.text);
    }
    format!("{}-{}", head.start, head.end)
}

fn next_after_section(file: &str, heads: &[Heading], head: &Heading) -> String {
    let prev = heads
        .iter()
        .rfind(|x| x.line < head.line && x.level <= head.level);
    let after = heads.iter().find(|x| x.line > head.end);
    let f = quote(file);
    let mut parts: Vec<String> = Vec::new();
    if let Some(a) = after {
        parts.push(format!(
            "doc {f} {}  (наступний розділ)",
            section_ref(heads, a)
        ));
    }
    if let Some(p) = prev {
        parts.push(format!("doc {f} {}  (попередній)", section_ref(heads, p)));
    }
    if parts.is_empty() {
        parts.push(format!("doc {f}  (зміст)"));
    }
    format!("next: {}", parts.join(SEP))
}

fn toc_lines(
    display: &str,
    text: &str,
    heads: &[Heading],
    lv: usize,
    width: usize,
    lines: usize,
) -> Vec<String> {
    let mut out = vec![format!(
        "{display}  {}, рядків: {lines}, заголовків: {}",
        format_kb(text.len() as u64),
        heads.len()
    )];
    let mut hidden = 0;
    for h in heads {
        if h.level > lv {
            hidden += 1;
            continue;
        }
        let range = format!(
            "L{}-{}",
            pad_left(&h.start.to_string(), width),
            pad_right(&h.end.to_string(), width)
        );
        out.push(format!(
            "{range} {}  {}{} {}",
            pad_left(&format_kb(h.bytes), 9),
            "  ".repeat(h.level - 1),
            "#".repeat(h.level),
            h.text
        ));
    }
    if hidden > 0 {
        out.push(format!(
            "(глибших заголовків приховано: {hidden}; -Level {}, щоб показати)",
            lv + 1
        ));
    }
    out
}

fn toc(work_dir: &Path, file: &str, level: Option<usize>) -> Result<Outcome, Fail> {
    let display = file.replace('\\', "/");
    let text = read_text(&resolve(file, work_dir))?;
    let heads = markdown::headings(&text);
    let mut lines = text.split('\n').count();
    if text.ends_with('\n') {
        lines -= 1;
    }
    let width = lines.to_string().len();
    let mut out = toc_lines(&display, &text, &heads, level.unwrap_or(3), width, lines);
    if level.is_none() && u16len(&out.join("\n")) > TOC_BUDGET {
        out = toc_lines(&display, &text, &heads, 2, width, lines);
    }
    let first = heads.iter().find(|h| h.level > 1).or_else(|| heads.first());
    let arg = first.map_or_else(|| "1-40".to_string(), |h| section_ref(&heads, h));
    out.push(format!(
        "next: doc {} {arg}  (розділ: §N, слова заголовка або діапазон рядків A-B)",
        quote(&display)
    ));
    Ok(ok(out))
}

fn lines_range(
    display: &str,
    text: &str,
    heads: &[Heading],
    a: i64,
    b: i64,
) -> Result<Outcome, Fail> {
    let all: Vec<&str> = text.split('\n').collect();
    let mut total = all.len() as i64;
    if text.ends_with('\n') {
        total -= 1;
    }
    if a < 1 || b < a {
        return Err(Fail::Usage(format!("некоректний діапазон рядків {a}-{b}")));
    }
    if a > total {
        return Err(Fail::Usage(format!("у {display} рядків: {total}")));
    }
    let end = b.min(total);
    let body = &all[(a - 1) as usize..end as usize];
    let inside = heads
        .iter()
        .rfind(|h| h.start as i64 <= a && a <= h.end as i64);
    let f = quote(display);
    let mut parts: Vec<String> = Vec::new();
    if end < total {
        parts.push(format!(
            "doc {f} {}-{}  (ще рядки)",
            end + 1,
            total.min(end + 1 + (end - a))
        ));
    }
    match inside {
        Some(h) => parts.push(format!(
            "doc {f} {}  (розділ повністю)",
            section_ref(heads, h)
        )),
        None => parts.push(format!("doc {f}  (зміст)")),
    }
    let bytes = body.join("\n").len() as u64 + 1;
    let mut out = vec![format!("{display}:{a}-{end} ({})", format_kb(bytes))];
    out.extend(body.iter().map(|s| s.to_string()));
    out.push(format!("next: {}", parts.join(SEP)));
    Ok(ok(out))
}

fn section(work_dir: &Path, file: &str, query: &str) -> Result<Outcome, Fail> {
    let display = file.replace('\\', "/");
    let text = read_text(&resolve(file, work_dir))?;
    let heads = markdown::headings(&text);
    if let Some(r) = rx_range().captures(query.trim()) {
        let (Ok(a), Ok(b)) = (r[1].parse::<i64>(), r[2].parse::<i64>()) else {
            return Err(Fail::Usage(format!(
                "некоректний діапазон рядків {}",
                query.trim()
            )));
        };
        return lines_range(&display, &text, &heads, a, b);
    }
    let r = find_section(&heads, query);
    let Some(h) = r.head else {
        let mut err = vec![format!("doc: ERROR {}", r.message)];
        if r.hits.is_empty() {
            err.push(format!("next: doc {}", quote(&display)));
        } else {
            for x in &r.hits {
                err.push(format!(
                    "  L{} {} {} -> doc {} {}",
                    x.line,
                    "#".repeat(x.level),
                    x.text,
                    quote(&display),
                    section_ref(&heads, x)
                ));
            }
        }
        return Ok(Outcome {
            out: Vec::new(),
            err,
            code: 1,
        });
    };
    let all: Vec<&str> = text.split('\n').collect();
    let mut out = vec![format!(
        "{display}:{}-{} ({})",
        h.start,
        h.end,
        format_kb(h.bytes)
    )];
    out.extend(all[h.start - 1..h.end].iter().map(|s| s.to_string()));
    out.push(next_after_section(&display, &heads, h));
    Ok(ok(out))
}

// --- find -------------------------------------------------------------------------------------

fn snippet(text: &str, re: &Regex, width: usize) -> String {
    let len = u16len(text);
    if len <= width {
        return text.to_string();
    }
    let at = re.find(text).map_or(0, |m| u16len(&text[..m.start()])) as i64;
    let w = width as i64;
    let start = 0.max((at - w / 3).min(len as i64 - w)) as usize;
    let lead = if start > 0 { "…" } else { "" };
    let tail = if start + width < len { "…" } else { "" };
    let piece = u16_sub(text, start, width.min(len - start));
    format!("{lead}{}{tail}", piece.trim())
}

fn git_files(root: &Path) -> Result<Vec<String>, Fail> {
    let r = git::run(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
        None,
        true,
    );
    let out = match r {
        Ok(o) if o.code == 0 => o,
        Ok(o) => {
            return Err(Fail::NotChecked(format!(
                "не вдалося перелічити файли репозиторію через git у {}: {}",
                root.display(),
                String::from_utf8_lossy(&o.stderr).trim()
            )));
        }
        Err(e) => {
            return Err(Fail::NotChecked(format!(
                "не вдалося перелічити файли репозиторію через git у {}: {e}",
                root.display()
            )));
        }
    };
    let mut seen = HashSet::new();
    let mut files: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|f| !f.is_empty())
        .filter(|f| seen.insert(f.to_string()))
        .map(str::to_string)
        .collect();
    files.sort_by_key(|s| s.encode_utf16().collect::<Vec<u16>>());
    Ok(files)
}

fn profile_missing(key: &str, root: &Path) -> Fail {
    Fail::NotChecked(format!(
        "поле профілю \"{key}\" відсутнє (додайте його в .agents/kit.profile.json у {})",
        root.display()
    ))
}

fn find(root: &Path, fields: &Fields, pattern: &str, opts: &Options) -> Result<Outcome, Fail> {
    // `-In` без урахування регістру (PowerShell: `-notin`, ключі хеш-таблиці).
    let in_lc = opts.in_kind.as_ref().map(|s| s.to_lowercase());
    let kinds: Vec<&str> = match in_lc.as_deref() {
        Some(k) if !k.is_empty() => vec![k],
        _ => vec!["specs", "plans", "docs"],
    };
    for k in &kinds {
        if !matches!(*k, "specs" | "plans" | "docs") {
            return Err(Fail::Usage(format!(
                "-In має бути specs, plans або docs, отримано \"{}\"",
                opts.in_kind.as_deref().unwrap_or(k)
            )));
        }
    }
    let field = |k: &str| match k {
        "specs" => (&fields.specs, "docs.specs"),
        "plans" => (&fields.plans, "docs.plans"),
        _ => (&fields.docs, "docs.docs"),
    };
    let explicit = in_lc.as_deref().is_some_and(|k| !k.is_empty());
    let mut dirs: Vec<String> = Vec::new();
    if explicit {
        let (v, name) = field(kinds[0]);
        match v {
            None => return Err(profile_missing(name, root)),
            Some(list) => dirs.extend(list.iter().cloned()),
        }
    } else {
        for k in &kinds {
            if let (Some(list), _) = field(k) {
                dirs.extend(list.iter().cloned());
            }
        }
    }
    if dirs.is_empty() && fields.docs.is_none() {
        return Err(profile_missing("docs.docs", root));
    }
    let re = RegexBuilder::new(pattern)
        .case_insensitive(!opts.case_sensitive)
        .build()
        .map_err(|e| Fail::Usage(format!("некоректний regex: {e}")))?;
    let prefixes: Vec<String> = dirs
        .iter()
        .map(|d| format!("{}/", d.trim_end_matches('/')))
        .collect();
    let files: Vec<String> = git_files(root)?
        .into_iter()
        .filter(|f| f.ends_with(".md") && prefixes.iter().any(|p| f.starts_with(p.as_str())))
        .collect();
    let max = opts.max.as_deref().map_or(20.0, to_number);

    struct Group {
        rel: String,
        order: Vec<String>,
        map: Vec<Vec<String>>,
        count: usize,
    }
    let mut groups: Vec<Group> = Vec::new();
    let (mut shown, mut total) = (0usize, 0usize);
    let mut first: Option<(String, usize)> = None;
    let root_s = root
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .to_string();
    for rel in &files {
        let path = PathBuf::from(format!("{root_s}/{}", rel.trim_start_matches(['/', '\\'])));
        if !path.exists() {
            continue;
        }
        let scanned = markdown::scan_lines(&read_text(&path)?);
        let mut heading: Option<String> = None;
        for (i, s) in scanned.iter().enumerate() {
            if !s.code
                && let Some(hm) = rx_find_head().captures(&s.line)
            {
                heading = Some(hm[2].to_string());
            }
            if !re.is_match(&s.line) {
                continue;
            }
            total += 1;
            if shown as f64 >= max {
                continue;
            }
            shown += 1;
            if first.is_none() {
                first = Some((rel.clone(), i + 1));
            }
            let gi = match groups.iter().position(|g| &g.rel == rel) {
                Some(p) => p,
                None => {
                    groups.push(Group {
                        rel: rel.clone(),
                        order: Vec::new(),
                        map: Vec::new(),
                        count: 0,
                    });
                    groups.len() - 1
                }
            };
            let g = &mut groups[gi];
            let key = heading.clone().unwrap_or_default();
            let ki = match g.order.iter().position(|k| *k == key) {
                Some(p) => p,
                None => {
                    g.order.push(key);
                    g.map.push(Vec::new());
                    g.order.len() - 1
                }
            };
            g.map[ki].push(format!(
                "    {}: {}",
                i + 1,
                snippet(s.line.trim(), &re, SNIPPET_WIDTH)
            ));
            g.count += 1;
        }
    }
    if files.is_empty() {
        return Ok(Outcome {
            out: Vec::new(),
            err: vec![format!(
                "doc: ERROR немає markdown-файлів у {}",
                dirs.join(", ")
            )],
            code: 3,
        });
    }
    if total == 0 {
        let flag = if opts.case_sensitive { "" } else { "i" };
        let other = if in_lc.as_deref() == Some("docs") {
            "specs"
        } else {
            "docs"
        };
        return Ok(Outcome {
            out: vec![
                format!(
                    "немає збігів для /{pattern}/{flag} у файлів: {}",
                    files.len()
                ),
                format!("next: doc find {} -In {other}", quote(pattern)),
            ],
            err: Vec::new(),
            code: 1,
        });
    }
    let mut out: Vec<String> = Vec::new();
    for g in &groups {
        out.push(format!("{} ({})", g.rel, g.count));
        for (h, lines) in g.order.iter().zip(&g.map) {
            if !h.is_empty() {
                let shown_h = if u16len(h) > 48 {
                    format!("{}…", u16_sub(h, 0, 47))
                } else {
                    h.clone()
                };
                out.push(format!("  § {shown_h}"));
            }
            out.extend(lines.iter().cloned());
        }
    }
    if total > shown {
        out.push(format!(
            "(ще збігів: {}; -Max {total}, щоб показати всі)",
            total - shown
        ));
    }
    let more = if total > shown {
        format!("{SEP}doc find {} -Max {total}", quote(pattern))
    } else {
        String::new()
    };
    let (frel, fline) = first.unwrap_or_default();
    out.push(format!(
        "next: doc {} {fline}-{}{more}",
        quote(&frel),
        fline + 20
    ));
    Ok(ok(out))
}

// --- диспетчер --------------------------------------------------------------------------------

/// `positional` — слова після `doc`; `root` — корінь checkout-а; `work_dir` — тека виклику.
pub fn run(
    positional: &[String],
    opts: &Options,
    root: &Path,
    fields: &Fields,
    work_dir: &Path,
) -> Outcome {
    let result = dispatch(positional, opts, root, fields, work_dir);
    match result {
        Ok(o) => o,
        Err(Fail::Usage(m)) => Outcome {
            out: Vec::new(),
            err: vec![format!("doc: ERROR {m}"), "usage: doc -Help".to_string()],
            code: 2,
        },
        Err(Fail::NotChecked(m)) => Outcome {
            out: Vec::new(),
            err: vec![format!("doc: ERROR {m}")],
            code: 3,
        },
    }
}

fn dispatch(
    positional: &[String],
    opts: &Options,
    root: &Path,
    fields: &Fields,
    work_dir: &Path,
) -> Result<Outcome, Fail> {
    let cmd = positional.first().map(String::as_str);
    let rest = if positional.len() > 1 {
        &positional[1..]
    } else {
        &[]
    };
    if cmd.is_some_and(|c| c.eq_ignore_ascii_case("find")) {
        if rest.len() != 1 {
            return Err(Fail::Usage("doc find <regex>".to_string()));
        }
        if let Some(m) = &opts.max
            && (to_number(m).is_nan() || to_number(m) <= 0.0)
        {
            return Err(Fail::Usage("-Max має бути додатним числом".to_string()));
        }
        return find(root, fields, &rest[0], opts);
    }
    if let Some(c) = cmd
        && resolve(c, work_dir).is_file()
    {
        if rest.is_empty() {
            let level = match &opts.level {
                None => None,
                Some(v) => {
                    let n = to_number(v);
                    if n.is_nan() || n.floor() != n || !(1.0..=6.0).contains(&n) {
                        return Err(Fail::Usage("-Level має бути 1..6".to_string()));
                    }
                    Some(n as usize)
                }
            };
            return toc(work_dir, c, level);
        }
        return section(work_dir, c, &rest.join(" "));
    }
    Err(Fail::Usage(match cmd {
        Some(c) => format!("невідома команда або немає файла \"{c}\""),
        None => "потрібна команда або файл".to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kb_rounds_half_up_like_dotnet() {
        assert_eq!(format_kb(256), "0.3 КБ");
        assert_eq!(format_kb(1024), "1.0 КБ");
        assert_eq!(format_kb(1536), "1.5 КБ");
        assert_eq!(format_kb(0), "0.0 КБ");
    }

    #[test]
    fn quote_follows_shell_rules() {
        assert_eq!(quote("spec.md"), "spec.md");
        assert_eq!(quote("§6.4"), "§6.4");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), "\"it's\"");
        assert_eq!(quote("it's $x"), "'it'\\''s $x'");
    }
}
