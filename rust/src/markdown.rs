// Розбір markdown для `doc` (порт tools/lib/Markdown.psm1; джерело — issue-164-r0-foundation, лише потрібне `doc`):
// заголовки поза огорожами, межі розділів, збіг номера `§N`. Вхід — текст, не шлях; рядки з кінцем `\n`.
// Слаги й якорі не переносились: ворота посилань із `doc` прибрано (ADR-0027 п. 2).

use regex::Regex;
use std::sync::OnceLock;

/// Рядок тексту з позначкою «у огорожі коду» (сам рядок огорожі — теж «у огорожі»).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedLine {
    pub line: String,
    pub code: bool,
}

/// Заголовок: `line`, `start`, `end` — номери рядків з 1; `bytes` — розмір рядків `start..=end` у UTF-8 разом із
/// кінцем рядка. `end` — останній рядок розділу разом із підрозділами.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub level: usize,
    pub text: String,
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub bytes: u64,
}

fn rx(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("шаблон markdown"))
}

fn rx_atx() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    rx(&C, r"^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t]*$")
}
fn rx_fence_open() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    rx(&C, r"^ {0,3}(`{3,}|~{3,})")
}
fn rx_fence_close() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    rx(&C, r"^ {0,3}[`~]+[ \t]*$")
}
fn rx_head_tail() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    rx(&C, r"[ \t]+#+[ \t]*$")
}
fn rx_head_hashes() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    rx(&C, r"^#+$")
}

/// Рядки з позначкою «у огорожі». Огорожу закриває лише той самий символ, не коротша за відкривальну й без
/// info-рядка (як у CommonMark); незакрита тягнеться до кінця тексту.
pub fn scan_lines(text: &str) -> Vec<ScannedLine> {
    let mut out = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for line in text.split('\n') {
        let open = rx_fence_open().captures(line).map(|c| c[1].to_string());
        let code = match (fence, open) {
            (Some((ch, len)), open) => {
                if let Some(f) = open
                    && f.starts_with(ch)
                    && f.chars().count() >= len
                    && rx_fence_close().is_match(line)
                {
                    fence = None;
                }
                true
            }
            (None, Some(f)) => {
                fence = f.chars().next().map(|c| (c, f.chars().count()));
                true
            }
            (None, None) => false,
        };
        out.push(ScannedLine {
            line: line.to_string(),
            code,
        });
    }
    out
}

/// Текст заголовка без закривальних `#` (`## Foo ##` -> `Foo`).
fn heading_text(raw: &str) -> String {
    let t = rx_head_tail().replace(raw, "");
    let t = rx_head_hashes().replace(&t, "");
    t.trim().to_string()
}

/// Заголовки поза огорожами з межами розділів і розміром у байтах.
pub fn headings(text: &str) -> Vec<Heading> {
    let scanned = scan_lines(text);
    let total = scanned.len();
    let mut prefix = vec![0u64; total + 1];
    for (i, s) in scanned.iter().enumerate() {
        prefix[i + 1] = prefix[i] + s.line.len() as u64 + 1;
    }
    let mut heads: Vec<Heading> = Vec::new();
    for (i, s) in scanned.iter().enumerate() {
        if s.code {
            continue;
        }
        if let Some(c) = rx_atx().captures(&s.line) {
            heads.push(Heading {
                level: c[1].len(),
                text: heading_text(c.get(2).map_or("", |m| m.as_str())),
                line: i + 1,
                start: i + 1,
                end: 0,
                bytes: 0,
            });
        }
    }
    for i in 0..heads.len() {
        let (level, start) = (heads[i].level, heads[i].start);
        let next_line = heads[i + 1..]
            .iter()
            .find(|h| h.level <= level)
            .map(|h| h.line);
        let mut end = next_line.map_or(total, |l| l - 1);
        // Хвостовий порожній рядок файла (після останнього `\n`) не рахуємо.
        if next_line.is_none() && scanned.last().is_some_and(|s| s.line.is_empty()) {
            end = start.max(total - 1);
        }
        heads[i].end = end;
        heads[i].bytes = prefix[end] - prefix[start - 1];
    }
    heads
}

/// `§6.4` відповідає «6.4 …», «6.4. …», «6.4) …», «§6.4 …», але не «6.40 …» і не «6.4.1 …». Без урахування регістру.
pub fn number_matches(text: &str, number: &str) -> bool {
    let pattern = format!(r"(?i)^(?:§\s*)?{}(?:\.?(?:\s|$)|\))", regex::escape(number));
    Regex::new(&pattern).is_ok_and(|re| re.is_match(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fences_hide_headings_and_bounds_are_sections() {
        let doc = "# А\n```bash\n# коментар\n```\n## Б\n~~~\n```\n# ще\n~~~\n# В\n";
        let h = headings(doc);
        let rows: Vec<_> = h
            .iter()
            .map(|x| (x.level, x.text.as_str(), x.start, x.end))
            .collect();
        assert_eq!(rows, vec![(1, "А", 1, 9), (2, "Б", 5, 9), (1, "В", 10, 10)]);
    }

    #[test]
    fn number_match_cases() {
        for t in [
            "6.4 Текст",
            "6.4) Текст",
            "§6.4",
            "§ 6.4 Текст",
            "6.4. X",
            "6.4",
        ] {
            assert!(number_matches(t, "6.4"), "{t}");
        }
        for t in ["6.40 Текст", "6.4.1 Текст", "16.4 X", "6x4 X"] {
            assert!(!number_matches(t, "6.4"), "{t}");
        }
        assert!(number_matches("10a. X", "10A"));
        assert!(!number_matches("10a. X", "10"));
    }
}
