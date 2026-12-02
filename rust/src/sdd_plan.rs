// План виконання для `sdd`: номери задач, заголовки, секції й бриф задачі (порт частини tools/lib/KitSdd.psm1).
//
// Усі збіги чутливі до регістру й ASCII-орієнтовані: в оригіналі межі слова — явні ASCII-lookaround (`(?<![A-Za-z0-9_])`),
// а не юнікодний `\b`. Крейт `regex` lookaround не має (ADR-0025), тож типовий вираз заголовка задачі розібрано вручну
// (`default_match`), а вираз із профілю (`plans.taskHeading`) компілюється `regex` — без lookaround.

use std::cmp::Ordering;

/// Типовий вираз заголовка задачі: «## Задача 3», «### Task 1c: …», «### Tasks 7–13: …». Збігається з тим, що
/// PowerShell-версія брала за умовчанням; профіль із цим самим рядком теж іде в ручний розбір.
pub const DEFAULT_TASK_HEADING: &str = "^(#{2,4})\\s+(?:Задачі|Задача|Tasks|Task)\\s+([0-9]+(?:\\.[0-9]+)*[a-z]?)(?:\\s*[–—-]\\s*([0-9]+))?(?:(?<=[A-Za-z0-9_])(?![A-Za-z0-9_])|(?<![A-Za-z0-9_])(?=[A-Za-z0-9_]))";

pub const DEFAULT_BRIEF_SECTIONS: [&str; 6] = [
    "Global Constraints",
    "Глобальні обмеження",
    "Рішення",
    "Decisions",
    "Інтерфейси",
    "Interfaces",
];

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// ASCII-межа слова в позиції `p` (між `c[p-1]` і `c[p]`).
fn boundary(c: &[char], p: usize) -> bool {
    let prev = p > 0 && is_word(c[p - 1]);
    let next = p < c.len() && is_word(c[p]);
    prev != next
}

/// Довжина (у байтах) найдовшого номера задачі `[0-9]+(?:\.[0-9]+)*[a-z]?` на початку `b`.
pub fn id_len(b: &[u8]) -> Option<usize> {
    let digits = |p: usize| {
        b[p.min(b.len())..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count()
    };
    let d = digits(0);
    if d == 0 {
        return None;
    }
    let mut p = d;
    while b.get(p) == Some(&b'.') && digits(p + 1) > 0 {
        p += 1 + digits(p + 1);
    }
    if b.get(p).is_some_and(|c| c.is_ascii_lowercase()) {
        p += 1;
    }
    Some(p)
}

/// `^[0-9]+(?:\.[0-9]+)*[a-z]?\z`.
pub fn is_task_id(s: &str) -> bool {
    id_len(s.as_bytes()) == Some(s.len())
}

pub fn is_int(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}

/// Усі можливі кінці номера (за порядком повернення назад у .NET): спершу довші.
fn id_ends(c: &[char], start: usize) -> Vec<usize> {
    let digits = |p: usize| {
        c[p.min(c.len())..]
            .iter()
            .take_while(|x| x.is_ascii_digit())
            .count()
    };
    fn after_digits(c: &[char], p: usize, out: &mut Vec<usize>) {
        let digits = |p: usize| {
            c[p.min(c.len())..]
                .iter()
                .take_while(|x| x.is_ascii_digit())
                .count()
        };
        if c.get(p) == Some(&'.') {
            let d = digits(p + 1);
            for k in (1..=d).rev() {
                after_digits(c, p + 1 + k, out);
            }
        }
        if c.get(p).is_some_and(|x| x.is_ascii_lowercase()) {
            out.push(p + 1);
        }
        out.push(p);
    }
    let mut out = Vec::new();
    let d = digits(start);
    for k in (1..=d).rev() {
        after_digits(c, start + k, &mut out);
    }
    out
}

/// Типовий вираз: номери з групи 2 і (за наявності) групи 3; None, коли рядок не заголовок задачі.
fn default_match(s: &str) -> Option<Vec<String>> {
    let c: Vec<char> = s.chars().collect();
    let h = c.iter().take_while(|x| **x == '#').count();
    if !(2..=4).contains(&h) || !c.get(h).is_some_and(|x| x.is_whitespace()) {
        return None;
    }
    let mut p = h;
    while c.get(p).is_some_and(|x| x.is_whitespace()) {
        p += 1;
    }
    let starts = |p: usize, w: &str| {
        let w: Vec<char> = w.chars().collect();
        c.get(p..p + w.len()).is_some_and(|s| s == w.as_slice())
    };
    let kw = ["Задачі", "Задача", "Tasks", "Task"]
        .iter()
        .find(|w| starts(p, w))?;
    p += kw.chars().count();
    if !c.get(p).is_some_and(|x| x.is_whitespace()) {
        return None;
    }
    while c.get(p).is_some_and(|x| x.is_whitespace()) {
        p += 1;
    }
    for e in id_ends(&c, p) {
        let id: String = c[p..e].iter().collect();
        let mut q = e;
        while c.get(q).is_some_and(|x| x.is_whitespace()) {
            q += 1;
        }
        if matches!(c.get(q), Some('–' | '—' | '-')) {
            q += 1;
            while c.get(q).is_some_and(|x| x.is_whitespace()) {
                q += 1;
            }
            let d = c[q.min(c.len())..]
                .iter()
                .take_while(|x| x.is_ascii_digit())
                .count();
            if d > 0 && boundary(&c, q + d) {
                return Some(vec![id, c[q..q + d].iter().collect()]);
            }
        }
        if boundary(&c, e) {
            return Some(vec![id]);
        }
    }
    None
}

/// Вираз заголовка задачі: типовий (ручний розбір) або користувацький із профілю.
pub enum HeadingRe {
    Default,
    Custom(regex::Regex),
}

impl HeadingRe {
    pub fn new(pattern: Option<&str>) -> Result<HeadingRe, String> {
        match pattern {
            None => Ok(HeadingRe::Default),
            Some(p) if p == DEFAULT_TASK_HEADING => Ok(HeadingRe::Default),
            Some(p) => regex::Regex::new(p)
                .map(HeadingRe::Custom)
                .map_err(|e| e.to_string().replace('\n', " ")),
        }
    }

    /// Номери задач із груп збігу (перші — схожі на номер).
    fn ids(&self, text: &str) -> Vec<String> {
        match self {
            HeadingRe::Default => default_match(text).unwrap_or_default(),
            HeadingRe::Custom(re) => match re.captures(text) {
                Some(caps) => {
                    // .NET нумерує спершу неіменовані групи, потім іменовані.
                    let names: Vec<Option<&str>> = re.capture_names().collect();
                    let order = (1..caps.len())
                        .filter(|g| names[*g].is_none())
                        .chain((1..caps.len()).filter(|g| names[*g].is_some()));
                    order
                        .filter_map(|g| caps.get(g))
                        .map(|m| m.as_str())
                        .filter(|v| is_task_id(v))
                        .map(str::to_string)
                        .collect()
                }
                None => Vec::new(),
            },
        }
    }
}

/// Порядок номерів: 1 < 1b < 1c < 2 < 3.2 < 10.
pub fn compare_ids(a: &str, b: &str) -> Ordering {
    fn parts(s: &str) -> Vec<&str> {
        let b = s.as_bytes();
        let mut v = Vec::new();
        let mut i = 0;
        while i < b.len() {
            let digit = b[i].is_ascii_digit();
            let lower = b[i].is_ascii_lowercase();
            if !digit && !lower {
                i += 1;
                continue;
            }
            let st = i;
            while i < b.len()
                && (if digit {
                    b[i].is_ascii_digit()
                } else {
                    b[i].is_ascii_lowercase()
                })
            {
                i += 1;
            }
            v.push(&s[st..i]);
        }
        v
    }
    let (pa, pb) = (parts(a), parts(b));
    for i in 0..pa.len().max(pb.len()) {
        let Some(x) = pa.get(i) else {
            return Ordering::Less;
        };
        let Some(y) = pb.get(i) else {
            return Ordering::Greater;
        };
        let nx = x.as_bytes()[0].is_ascii_digit();
        let ny = y.as_bytes()[0].is_ascii_digit();
        if nx && ny {
            let (tx, ty) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
            let c = tx.len().cmp(&ty.len()).then_with(|| tx.cmp(ty));
            if c != Ordering::Equal {
                return c;
            }
        }
        if nx != ny {
            return if nx {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
        let c = x.cmp(y);
        if c != Ordering::Equal {
            return c;
        }
    }
    Ordering::Equal
}

pub fn sorted_ids(mut ids: Vec<String>) -> Vec<String> {
    ids.sort_by(|a, b| compare_ids(a, b));
    ids
}

pub struct Heading {
    pub level: usize,
    pub text: String,
    pub line: usize,
}

/// Заголовки поза блоками коду.
pub fn headings(lines: &[&str]) -> Vec<Heading> {
    let mut out = Vec::new();
    let mut fence: Option<char> = None;
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        let cs: Vec<char> = t.chars().take(3).collect();
        if cs.len() == 3 && (cs.iter().all(|c| *c == '`') || cs.iter().all(|c| *c == '~')) {
            let ch = cs[0];
            match fence {
                None => fence = Some(ch),
                Some(f) if f == ch => fence = None,
                _ => {}
            }
            continue;
        }
        if fence.is_some() {
            continue;
        }
        let level = line.chars().take_while(|c| *c == '#').count();
        if !(1..=6).contains(&level) {
            continue;
        }
        let rest = &line[level..];
        if !rest.chars().next().is_some_and(|c| c.is_whitespace()) {
            continue;
        }
        let rest = rest.trim_start();
        let mut end = rest.trim_end().len();
        end = rest[..end].trim_end_matches('#').len();
        end = rest[..end].trim_end().len();
        out.push(Heading {
            level,
            text: rest[..end].to_string(),
            line: i,
        });
    }
    out
}

pub struct Task {
    pub from: String,
    pub to: String,
    pub title: String,
    pub idx: usize,
}

pub struct Tasks {
    pub list: Vec<Task>,
    pub hs: Vec<Heading>,
}

pub fn tasks(lines: &[&str], re: &HeadingRe) -> Tasks {
    let hs = headings(lines);
    let mut list = Vec::new();
    for (idx, h) in hs.iter().enumerate() {
        let ids = re.ids(&format!("{} {}", "#".repeat(h.level), h.text));
        if ids.is_empty() {
            continue;
        }
        let from = ids[0].clone();
        let to = if ids.len() > 1 && is_int(&from) && is_int(&ids[1]) {
            ids[1].clone()
        } else {
            from.clone()
        };
        list.push(Task {
            from,
            to,
            title: h.text.clone(),
            idx,
        });
    }
    Tasks { list, hs }
}

fn in_task(t: &Task, id: &str) -> bool {
    if t.from == id {
        return true;
    }
    if !(is_int(id) && is_int(&t.from) && is_int(&t.to)) {
        return false;
    }
    match (
        id.parse::<i64>(),
        t.from.parse::<i64>(),
        t.to.parse::<i64>(),
    ) {
        (Ok(n), Ok(f), Ok(to)) => n >= f && n <= to,
        _ => false,
    }
}

fn section(lines: &[&str], hs: &[Heading], index: usize) -> String {
    let h = &hs[index];
    let end = hs[index + 1..]
        .iter()
        .find(|x| x.level <= h.level)
        .map_or(lines.len(), |x| x.line);
    lines[h.line..end].join("\n").trim_end().to_string()
}

/// Усі номери задач плану: діапазони розгорнуто, порядок природний.
pub fn plan_task_ids(plan_text: &str, re: &HeadingRe) -> Vec<String> {
    let lines: Vec<&str> = plan_text.split('\n').collect();
    let mut ids: Vec<String> = Vec::new();
    for t in tasks(&lines, re).list {
        if t.from == t.to || !is_int(&t.from) {
            if !ids.contains(&t.from) {
                ids.push(t.from);
            }
        } else if let (Ok(f), Ok(to)) = (t.from.parse::<i64>(), t.to.parse::<i64>()) {
            for n in f..=to {
                let s = n.to_string();
                if !ids.contains(&s) {
                    ids.push(s);
                }
            }
        }
    }
    sorted_ids(ids)
}

pub struct Brief {
    pub text: String,
    pub title: String,
    pub range: Option<String>,
    pub found: Vec<String>,
    pub missing: Vec<String>,
}

/// Бриф задачі: її секція плану + секції з профілю + блок «Команди»; None, коли задачі немає.
pub fn brief(
    plan_text: &str,
    n: &str,
    re: &HeadingRe,
    sections: &[String],
    plan_path: &str,
    commands: &str,
) -> Option<Brief> {
    let lines: Vec<&str> = plan_text.split('\n').collect();
    let tk = tasks(&lines, re);
    let t = tk.list.iter().find(|t| in_task(t, n))?;
    let mut parts: Vec<String> = vec![
        format!("# Бриф: задача {n} — план {plan_path}"),
        String::new(),
        section(&lines, &tk.hs, t.idx),
    ];
    let task_idx: Vec<usize> = tk.list.iter().map(|x| x.idx).collect();
    let mut found: Vec<usize> = Vec::new();
    let mut missing = Vec::new();
    for name in sections {
        let lname = name.to_lowercase();
        let idx = tk
            .hs
            .iter()
            .enumerate()
            .find(|(i, h)| h.text.to_lowercase().contains(&lname) && !task_idx.contains(i))
            .map(|(i, _)| i);
        let Some(idx) = idx else {
            missing.push(name.clone());
            continue;
        };
        if found.contains(&idx) {
            continue;
        }
        found.push(idx);
        parts.push(String::new());
        parts.push("---".to_string());
        parts.push(String::new());
        parts.push(section(&lines, &tk.hs, idx));
    }
    if !commands.is_empty() {
        parts.push(String::new());
        parts.push("---".to_string());
        parts.push(String::new());
        parts.push(commands.to_string());
    }
    Some(Brief {
        text: format!("{}\n", parts.join("\n")),
        title: t.title.clone(),
        range: if t.from == t.to {
            None
        } else {
            Some(format!("{}–{}", t.from, t.to))
        },
        found: found.iter().map(|i| tk.hs[*i].text.clone()).collect(),
        missing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_groups_are_numbered_after_unnamed_like_dotnet() {
        let re = HeadingRe::new(Some(r"^#+\s+Step\s+(?<a>[0-9]+)-([0-9]+)")).unwrap();
        assert_eq!(
            re.ids("## Step 1-3"),
            vec!["3".to_string(), "1".to_string()]
        );
    }

    fn ids(s: &str) -> Vec<String> {
        HeadingRe::Default.ids(s)
    }

    #[test]
    fn default_heading_boundaries_are_ascii() {
        assert_eq!(ids("## Задача 3"), ["3"]);
        assert_eq!(ids("### Task 1c: collation"), ["1c"]);
        assert_eq!(ids("### Tasks 7–13: x"), ["7", "13"]);
        // Кирилична літера після номера — не слово ASCII: задача 2.
        assert_eq!(ids("### Задача 2а"), ["2"]);
        // ASCII-літера після діапазону повертає назад до номера без діапазону.
        assert_eq!(ids("### Task 7-9x"), ["7"]);
        assert!(ids("# Task 1").is_empty());
        assert!(ids("##### Task 1").is_empty());
        assert!(ids("## Task 12ab").is_empty());
    }

    #[test]
    fn ids_sort_naturally() {
        let v = sorted_ids(
            ["10", "3.2", "2", "1c", "1b", "1"]
                .map(String::from)
                .to_vec(),
        );
        assert_eq!(v, ["1", "1b", "1c", "2", "3.2", "10"]);
    }

    #[test]
    fn headings_skip_fences_and_trailing_hashes() {
        let lines = ["## A ##", "```", "## no", "```", "## B"];
        let hs = headings(&lines);
        assert_eq!(
            hs.iter().map(|h| h.text.as_str()).collect::<Vec<_>>(),
            ["A", "B"]
        );
    }
}
