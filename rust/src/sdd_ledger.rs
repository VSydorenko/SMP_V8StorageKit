// Журнал `sdd`: розбір і рядки (порт частини tools/lib/KitSdd.psm1). Формат — портованого SDD 7.0.1: граматика
// англійська й побайтно та сама, тож журнали, початі під SDD чи PowerShell-версією, читаються далі без міграції.
//
// У .NET-оригіналі частина виразів має ASCII-lookaround (`(?<![A-Za-z0-9_])`). Крейт `regex` його не має (ADR-0025),
// тому такі вирази розібрано вручну: ключове слово шукається з перевіркою попереднього байта (`find_kw`), а межі слова —
// `word_boundary`. Байти ≥ 0x80 ніколи не є ASCII-словом — як у оригіналі.

use crate::sdd_plan::id_len;
use regex::Regex;
use std::sync::LazyLock;

pub const LEDGER_NAME: &str = "progress.md";
pub const LEDGER_HEAD: &str = "# SDD ledger — plan: ";
pub const BIND_FILE: &str = "checkout";
pub const STATES: [&str; 10] = [
    "dispatched",
    "code",
    "review",
    "fix",
    "complete",
    "parked",
    "blocked",
    "needs-context",
    "fork",
    "skipped",
];
const TERMINAL: [&str; 2] = ["complete", "skipped"];
const OPEN_STATES: [&str; 4] = ["blocked", "needs-context", "fork", "parked"];

static WINDOW_ROW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^Window \(task ([0-9]+(?:\.[0-9]+)*[a-z]?)\): (open|close) ([0-9a-f]{7,40}) at (\S+?)(?:; report ([0-9]+))?(?: — .*)?$").unwrap()
});
static RULING_ROW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Ruling \(task ([0-9]+(?:\.[0-9]+)*[a-z]?)\): (.*)$").unwrap());

#[derive(Debug, Clone)]
pub struct Win {
    pub n: String,
    pub open: bool,
    pub sha: String,
    pub report: i64,
    pub line: usize,
    pub close: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Fix {
    pub round: u64,
    pub kind: String,
    pub source: String,
    pub approved: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub n: String,
    pub state: String,
    pub base: Option<String>,
    pub base_line: Option<usize>,
    pub commits: Option<String>,
    pub reviewed: Option<String>,
    pub review_line: Option<usize>,
    pub model: Option<String>,
    pub review: Option<String>,
    pub rounds: u64,
    pub weight: Option<String>,
    pub notes: Vec<String>,
    pub fixes: Vec<Fix>,
    pub windows: Vec<Win>,
}

#[derive(Debug, Clone)]
pub struct Ruling {
    pub n: String,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Parsed {
    pub head: Option<String>,
    pub rows: Vec<Row>,
    pub closed: Option<String>,
    pub rulings: Vec<Ruling>,
    pub windows: Vec<Win>,
}

impl Parsed {
    pub fn row(&self, n: &str) -> Option<&Row> {
        self.rows.iter().find(|r| r.n == n)
    }
}

pub fn is_done(r: &Row) -> bool {
    TERMINAL.contains(&r.state.as_str())
}

pub fn is_open(r: &Row) -> bool {
    OPEN_STATES.contains(&r.state.as_str())
}

fn isw(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Попередній байт — не ASCII-слово (або початок рядка).
fn prev_free(b: &[u8], i: usize) -> bool {
    i == 0 || !isw(b[i - 1])
}

/// ASCII-межа слова в позиції `p`.
fn word_boundary(b: &[u8], p: usize) -> bool {
    let prev = p > 0 && isw(b[p - 1]);
    let next = p < b.len() && isw(b[p]);
    prev != next
}

/// Перше входження `kw` з вільним попереднім байтом, для якого `f` дає значення (`(?<![A-Za-z0-9_])kw…`).
fn find_kw<T>(s: &str, kw: &str, f: impl Fn(&str) -> Option<T>) -> Option<T> {
    let b = s.as_bytes();
    s.match_indices(kw)
        .filter(|(i, _)| prev_free(b, *i))
        .find_map(|(i, _)| f(&s[i + kw.len()..]))
}

fn hex_run(b: &[u8]) -> usize {
    b.iter()
        .take_while(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
        .count()
}

/// `SHA\.\.SHA` на початку `b`: довжина збігу (перший SHA — 7..=40 цілком, другий — жадібно до 40).
fn sha_pair(b: &[u8]) -> Option<usize> {
    let h1 = hex_run(b);
    if !(7..=40).contains(&h1) || !b[h1..].starts_with(b"..") {
        return None;
    }
    let q = h1 + 2;
    let h2 = hex_run(&b[q..]);
    if h2 < 7 {
        return None;
    }
    Some(q + h2.min(40))
}

fn find_commits(rest: &str) -> Option<String> {
    find_kw(rest, "commits ", |t| {
        let b = t.as_bytes();
        let mut end = sha_pair(b)?;
        while b.get(end) == Some(&b',') {
            match sha_pair(&b[end + 1..]) {
                Some(e) => end += 1 + e,
                None => break,
            }
        }
        Some(t[..end].to_string())
    })
}

fn find_code(rest: &str) -> Option<String> {
    let b = rest.as_bytes();
    (0..b.len())
        .filter(|i| prev_free(b, *i))
        .find_map(|i| sha_pair(&b[i..]).map(|e| rest[i..i + e].to_string()))
}

/// `(?<!W)(?:base|BASE) SHA(?!W)`: перший збіг зліва за обома написаннями.
fn find_base(rest: &str) -> Option<String> {
    let b = rest.as_bytes();
    let mut best: Option<(usize, String)> = None;
    for kw in ["base ", "BASE "] {
        for (i, _) in rest.match_indices(kw) {
            if !prev_free(b, i) {
                continue;
            }
            let t = &rest[i + kw.len()..];
            let tb = t.as_bytes();
            let h = hex_run(tb);
            if (7..=40).contains(&h) && !tb.get(h).is_some_and(|c| isw(*c)) {
                if best.as_ref().is_none_or(|(p, _)| i < *p) {
                    best = Some((i, t[..h].to_string()));
                }
                break;
            }
        }
    }
    best.map(|(_, s)| s)
}

fn digits(t: &str) -> &str {
    let n = t.bytes().take_while(u8::is_ascii_digit).count();
    &t[..n]
}

fn num(s: &str) -> u64 {
    s.parse().unwrap_or(u64::MAX)
}

fn run_of(t: &str, ok: impl Fn(u8) -> bool) -> &str {
    let n = t.bytes().take_while(|c| ok(*c)).count();
    &t[..n]
}

/// Модель: `model ([A-Za-z0-9_.-]+)` або `(sonnet|opus|haiku|fable)` у дужках — що зліва.
fn find_model(meta: &str) -> Option<String> {
    let b = meta.as_bytes();
    for i in 0..b.len() {
        if b[i..].starts_with(b"model ") && prev_free(b, i) {
            let r = run_of(&meta[i + 6..], |c| isw(c) || c == b'.' || c == b'-');
            if !r.is_empty() {
                return Some(r.to_string());
            }
        }
        if b[i] == b'(' {
            for m in ["sonnet", "opus", "haiku", "fable"] {
                if meta[i + 1..].starts_with(m) && b.get(i + 1 + m.len()) == Some(&b')') {
                    return Some(m.to_string());
                }
            }
        }
    }
    None
}

fn find_review(meta: &str) -> Option<String> {
    find_kw(meta, "review ", |t| {
        let word = |s: &str| run_of(s, |c| isw(c) || c == b'-').to_string();
        if let Some(after) = t.strip_prefix("by ") {
            let w = word(after);
            if !w.is_empty() {
                return Some(w);
            }
        }
        let w = word(t);
        (!w.is_empty()).then_some(w)
    })
}

fn find_weight(meta: &str) -> Option<String> {
    find_kw(meta, "weight ", |t| {
        ["trivial", "standard", "risky"]
            .iter()
            .find(|w| t.starts_with(**w))
            .map(|w| w.to_string())
    })
}

fn find_type(meta: &str) -> Option<String> {
    find_kw(meta, "type ", |t| {
        ["patch", "redesign"].iter().find_map(|w| {
            let after = t.strip_prefix(w)?;
            (!after.bytes().next().is_some_and(isw)).then(|| w.to_string())
        })
    })
}

fn find_source(meta: &str) -> Option<String> {
    find_kw(meta, "source ", |t| {
        let r = run_of(t, isw);
        (!r.is_empty()).then(|| r.to_string())
    })
}

fn find_approved(meta: &str) -> Option<String> {
    find_kw(meta, "approved ", |t| {
        let r = run_of(t, |c| c != b';' && c != b')');
        (!r.is_empty()).then(|| r.trim().to_string())
    })
}

fn find_round(rest: &str) -> Option<u64> {
    find_kw(rest, "round ", |t| {
        let d = digits(t);
        (!d.is_empty()).then(|| num(d))
    })
}

fn find_legacy_ruling(note: &str) -> Option<String> {
    find_kw(note, "Ruling: ", |t| Some(t.trim().to_string()))
}

struct StateRow<'a> {
    n: &'a str,
    state: &'a str,
    round: Option<u64>,
    rest: &'a str,
}

/// `^Task (ID): ([a-z][a-z-]*)(?: (?:round )?([0-9]+)(?:\/[0-9]+)?)?<межа слова>(.*)$` — із поверненням назад, як у .NET.
fn state_row(seg: &str) -> Option<StateRow<'_>> {
    let b = seg.as_bytes();
    let tail = seg.strip_prefix("Task ")?;
    let idl = id_len(tail.as_bytes())?;
    let n = &tail[..idl];
    let after_id = &tail[idl..];
    let p0 = seg.len() - after_id.len() + 2;
    if !after_id.starts_with(": ") || !b.get(p0).is_some_and(u8::is_ascii_lowercase) {
        return None;
    }
    let run = 1 + b[p0 + 1..]
        .iter()
        .take_while(|c| c.is_ascii_lowercase() || **c == b'-')
        .count();
    for l in (1..=run).rev() {
        let q = p0 + l;
        let state = &seg[p0..q];
        // Необов'язкова група: пробіл, `round `, число, `/число`.
        if b.get(q) == Some(&b' ') {
            let r = q + 1;
            let mut starts = Vec::new();
            if seg[r..].starts_with("round ") {
                starts.push(r + 6);
            }
            starts.push(r);
            for s in starts {
                let d = digits(&seg[s..]).len();
                for dl in (1..=d).rev() {
                    let e1 = s + dl;
                    let g3 = num(&seg[s..e1]);
                    let slash = if b.get(e1) == Some(&b'/') {
                        digits(&seg[e1 + 1..]).len()
                    } else {
                        0
                    };
                    for k in (1..=slash).rev() {
                        if word_boundary(b, e1 + 1 + k) {
                            return Some(StateRow {
                                n,
                                state,
                                round: Some(g3),
                                rest: &seg[e1 + 1 + k..],
                            });
                        }
                    }
                    if word_boundary(b, e1) {
                        return Some(StateRow {
                            n,
                            state,
                            round: Some(g3),
                            rest: &seg[e1..],
                        });
                    }
                }
            }
        }
        if word_boundary(b, q) {
            return Some(StateRow {
                n,
                state,
                round: None,
                rest: &seg[q..],
            });
        }
    }
    None
}

/// Позиції «Task ID: » з вільним попереднім байтом.
fn split_points(line: &str) -> Vec<usize> {
    let b = line.as_bytes();
    let mut out = Vec::new();
    for (i, _) in line.match_indices("Task ") {
        if !prev_free(b, i) {
            continue;
        }
        let Some(idl) = id_len(&b[i + 5..]) else {
            continue;
        };
        if line[i + 5 + idl..].starts_with(": ") {
            out.push(i);
        }
    }
    out
}

pub fn parse_ledger(text: &str) -> Parsed {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let head = lines
        .first()
        .and_then(|l| l.strip_prefix(LEDGER_HEAD))
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty());
    let mut closed = None;
    let mut rulings: Vec<Ruling> = Vec::new();
    let mut rows: Vec<Row> = Vec::new();
    let mut events: Vec<Win> = Vec::new();
    for (line, l) in lines.iter().enumerate() {
        if let Some(c) = l.strip_prefix("# closed ") {
            let c = c.trim();
            closed = if c.is_empty() {
                None
            } else {
                Some(c.to_string())
            };
        }
        if let Some(m) = WINDOW_ROW.captures(l) {
            events.push(Win {
                n: m[1].to_string(),
                open: &m[2] == "open",
                sha: m[3].to_string(),
                report: m
                    .get(5)
                    .map_or(0, |r| r.as_str().parse().unwrap_or(i64::MAX)),
                line,
                close: None,
            });
            continue;
        }
        if let Some(m) = RULING_ROW.captures(l) {
            rulings.push(Ruling {
                n: m[1].to_string(),
                text: m[2].trim().to_string(),
            });
            continue;
        }
        let mut cuts = split_points(l);
        cuts.retain(|c| *c > 0);
        let mut segs: Vec<&str> = Vec::new();
        let mut prev = 0;
        for c in cuts {
            segs.push(&l[prev..c]);
            prev = c;
        }
        segs.push(&l[prev..]);
        for (i, seg) in segs.iter().enumerate() {
            let Some(m) = state_row(seg) else {
                continue;
            };
            // Посеред рядка «Task 5b: opus рев'ю…» — нотатка, а не новий рядок SDD: окремий сегмент — лише з відомим станом.
            if i > 0 && !STATES.contains(&m.state) {
                continue;
            }
            let pos = match rows.iter().position(|r| r.n == m.n) {
                Some(p) => p,
                None => {
                    rows.push(Row {
                        n: m.n.to_string(),
                        state: String::new(),
                        base: None,
                        base_line: None,
                        commits: None,
                        reviewed: None,
                        review_line: None,
                        model: None,
                        review: None,
                        rounds: 0,
                        weight: None,
                        notes: Vec::new(),
                        fixes: Vec::new(),
                        windows: Vec::new(),
                    });
                    rows.len() - 1
                }
            };
            let r = &mut rows[pos];
            let state = m.state;
            let rest = m.rest;
            if state == "fix"
                && let Some(g) = m.round
            {
                r.rounds = r.rounds.max(g);
            }
            if let Some(g) = find_round(rest) {
                r.rounds = r.rounds.max(g);
            }
            let commits = find_commits(rest);
            if let Some(c) = &commits {
                r.commits = Some(c.clone());
            }
            if let Some(b) = find_base(rest)
                && r.base.is_none()
            {
                r.base = Some(b);
                r.base_line = Some(line);
            }
            if state == "review"
                && let Some(c) = &commits
            {
                let last = c.rsplit(',').next().unwrap_or(c);
                r.reviewed = Some(last.rsplit("..").next().unwrap_or(last).to_string());
            }
            if state == "review" {
                r.review_line = Some(line);
            }
            if state == "code"
                && let Some(c) = find_code(rest)
            {
                r.commits = Some(c);
            }
            // Модель, рецензію й вагу беремо лише з метаданих до « — »: у нотатках це текст, а не поле.
            let meta = rest.split(" — ").next().unwrap_or(rest);
            if let Some(v) = find_model(meta) {
                r.model = Some(v);
            }
            if let Some(v) = find_review(meta) {
                r.review = Some(v);
            }
            if let Some(v) = find_weight(meta) {
                r.weight = Some(v);
            }
            r.state = state.to_string();
            let note = rest.split_once(" — ").map(|(_, n)| n.to_string());
            if state == "fix" {
                r.fixes.push(Fix {
                    round: r.rounds,
                    kind: find_type(meta).unwrap_or_else(|| "patch".to_string()),
                    source: find_source(meta).unwrap_or_else(|| "review".to_string()),
                    approved: find_approved(meta),
                    note: note.clone().unwrap_or_default(),
                });
            }
            if let Some(nt) = note {
                if let Some(t) = find_legacy_ruling(&nt) {
                    rulings.push(Ruling {
                        n: m.n.to_string(),
                        text: t,
                    });
                }
                r.notes.push(nt);
            }
        }
    }
    // close — останньому відкритому вікну своєї задачі.
    let mut opens: Vec<Win> = Vec::new();
    for w in &events {
        if w.open {
            opens.push(w.clone());
            continue;
        }
        if let Some(o) = opens.iter_mut().rev().find(|o| o.n == w.n)
            && o.close.is_none()
        {
            o.close = Some(w.sha.clone());
        }
    }
    let mut synthetic: Vec<Win> = Vec::new();
    for r in &mut rows {
        let mut mine: Vec<Win> = opens.iter().filter(|o| o.n == r.n).cloned().collect();
        // Задачу почато старим sdd (dispatch без вікна), а раунд — новим: перше вікно відновлюємо з BASE.
        if !mine.is_empty()
            && let (Some(base), Some(bl)) = (&r.base, r.base_line)
            && !mine.iter().any(|w| &w.sha == base)
        {
            let syn = Win {
                n: r.n.clone(),
                open: true,
                sha: base.clone(),
                report: 0,
                line: bl,
                close: None,
            };
            mine.push(syn.clone());
            mine.sort_by_key(|w| w.line);
            synthetic.push(syn);
        }
        r.windows = mine;
    }
    opens.extend(synthetic);
    opens.sort_by_key(|w| w.line);
    Parsed {
        head,
        rows,
        closed,
        rulings,
        windows: opens,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    pub from: String,
    pub to: String,
}

/// Діапазони комітів задачі за її вікнами; None — вікон немає (рахують від BASE, як до вікон).
pub fn task_ranges(p: &Parsed, n: &str, head: &str, after_line: i64) -> Option<Vec<Range>> {
    let r = p.row(n)?;
    if r.windows.is_empty() {
        return None;
    }
    let mut out: Vec<Range> = Vec::new();
    for w in &r.windows {
        if (w.line as i64) <= after_line {
            continue;
        }
        let to = match &w.close {
            Some(c) => c.clone(),
            None => p
                .windows
                .iter()
                .find(|x| x.line > w.line)
                .map_or_else(|| head.to_string(), |x| x.sha.clone()),
        };
        if to == w.sha {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.to == w.sha => last.to = to,
            _ => out.push(Range {
                from: w.sha.clone(),
                to,
            }),
        }
    }
    Some(out)
}

pub fn format_ranges(r: &[Range]) -> String {
    r.iter()
        .map(|x| format!("{}..{}", x.from, x.to))
        .collect::<Vec<_>>()
        .join(",")
}

fn one_line(s: &str) -> String {
    static NL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\n\s*").unwrap());
    NL.replace_all(s, " ").into_owned()
}

/// Рядок стану: `Task 3: complete (commits a..b; model opus; review clean; round 1; weight risky) — нотатка`.
#[derive(Default)]
pub struct RowFields<'a> {
    pub base: &'a str,
    pub commits: &'a str,
    pub model: &'a str,
    pub review: &'a str,
    pub round: &'a str,
    pub weight: &'a str,
    pub kind: &'a str,
    pub source: &'a str,
    pub approved: &'a str,
    pub note: &'a str,
}

pub fn format_row(n: &str, state: &str, f: &RowFields) -> String {
    let mut meta: Vec<String> = Vec::new();
    for (k, v) in [
        ("base", f.base),
        ("commits", f.commits),
        ("model", f.model),
        ("review", f.review),
        ("round", f.round),
        ("weight", f.weight),
        ("type", f.kind),
        ("source", f.source),
    ] {
        if !v.is_empty() {
            meta.push(format!("{k} {v}"));
        }
    }
    if !f.approved.is_empty() {
        let a: String = f
            .approved
            .chars()
            .map(|c| if matches!(c, ';' | '(' | ')') { ' ' } else { c })
            .collect();
        meta.push(format!("approved {}", a.trim()));
    }
    let mut row = format!("Task {n}: {state}");
    if !meta.is_empty() {
        row += &format!(" ({})", meta.join("; "));
    }
    if !f.note.is_empty() {
        row += &format!(" — {}", one_line(f.note));
    }
    row
}

pub fn format_window(n: &str, open: bool, sha: &str, at: &str, report: i64, by: &str) -> String {
    let mut row = format!(
        "Window (task {n}): {} {sha} at {at}",
        if open { "open" } else { "close" }
    );
    if open {
        row += &format!("; report {report}");
    }
    if !by.is_empty() {
        row += &format!(" — {by}");
    }
    row
}

pub fn format_ruling(n: &str, text: &str) -> String {
    format!("Ruling (task {n}): {}", one_line(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_ascii_metadata_does_not_panic_and_empty_markers_are_ignored() {
        assert_eq!(
            find_model("approved архітектор; model opus"),
            Some("opus".to_string())
        );
        assert_eq!(find_model("complete – en dash"), None);
        let p = parse_ledger(
            "# SDD ledger — plan: 
Task 1: complete (commits a..b) готово
# closed 
",
        );
        assert!(p.head.is_none());
        assert!(p.closed.is_none());
    }

    const A: &str = "aaaaaaa1";
    const B: &str = "bbbbbbb2";

    #[test]
    fn state_rows_old_and_new_forms() {
        let t = format!(
            "{}p\nTask 1: dispatched (base {A}; model opus; weight risky)\nTask 1: window\nTask 1: fix 2/2 — note\nTask 1: review (commits {A}..{B})\nTask 2: complete (commits {A}..{B}; review clean; round 1)\n",
            LEDGER_HEAD
        );
        let p = parse_ledger(&t);
        assert_eq!(p.head.as_deref(), Some("p"));
        let r1 = p.row("1").unwrap();
        assert_eq!(r1.state, "review");
        assert_eq!(r1.base.as_deref(), Some(A));
        assert_eq!(r1.model.as_deref(), Some("opus"));
        assert_eq!(r1.weight.as_deref(), Some("risky"));
        assert_eq!(r1.rounds, 2);
        assert_eq!(r1.reviewed.as_deref(), Some(B));
        assert_eq!(r1.fixes.len(), 1);
        let r2 = p.row("2").unwrap();
        assert!(is_done(r2));
        assert_eq!(r2.review.as_deref(), Some("clean"));
        assert_eq!(r2.commits.as_deref(), Some(format!("{A}..{B}").as_str()));
    }

    #[test]
    fn state_must_end_on_ascii_word_boundary() {
        assert!(state_row("Task 1: fix2").is_none());
        let r = state_row("Task 1: fix- x").unwrap();
        assert_eq!((r.state, r.rest), ("fix", "- x"));
        // Кирилиця одразу після стану — не слово ASCII.
        assert_eq!(state_row("Task 1: fixё").unwrap().state, "fix");
    }

    #[test]
    fn base_and_commits_follow_the_dotnet_rules() {
        assert_eq!(find_base("x FIX_BASE aaaaaaa1").as_deref(), None);
        assert_eq!(find_base("BASE aaaaaaa1 z").as_deref(), Some(A));
        assert_eq!(find_base("base aaaaaaa1g"), None);
        assert_eq!(find_base(&format!("base {}", "a".repeat(41))), None);
        assert_eq!(
            find_commits(&format!("(commits {A}..{B},{B}..{A})")).as_deref(),
            Some(format!("{A}..{B},{B}..{A}").as_str())
        );
    }

    #[test]
    fn windows_close_and_ranges_merge() {
        let t = format!(
            "{LEDGER_HEAD}p\nTask 1: dispatched (base {A})\nWindow (task 1): open {A} at 2026-01-01T00:00:00.000Z; report 0 — dispatch\nWindow (task 1): close {B} at 2026-01-01T00:00:01.000Z — review\nTask 1: review (commits {A}..{B})\n"
        );
        let p = parse_ledger(&t);
        assert_eq!(p.windows.len(), 1);
        let ranges = task_ranges(&p, "1", "ffffffff", -1).unwrap();
        assert_eq!(
            ranges,
            [Range {
                from: A.into(),
                to: B.into()
            }]
        );
    }

    #[test]
    fn formats_rows_like_the_original() {
        let f = RowFields {
            kind: "patch",
            source: "controller",
            approved: "architect (m4); x",
            note: "a\n  b",
            round: "3",
            ..Default::default()
        };
        assert_eq!(
            format_row("1", "fix", &f),
            "Task 1: fix (round 3; type patch; source controller; approved architect  m4   x) — a b"
        );
    }
}
