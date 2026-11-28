// Розбір markdown для `doc` (порт tools/lib/Markdown.psm1 і якорів `<a name|id>` з tools/lib/KitDoc.psm1;
// спека фази 4 §5.1.5): заголовки поза огорожами, межі розділів, збіг номера `§N`, slug GitHub, якорі.
//
// Вхід — текст, не шлях: модуль нічого не читає з диска, рядки в ньому з нормалізованим кінцем (`\n`). BOM на
// початку тексту знімається до розбору (PowerShell-версія читала `ReadAllText`, який його знімає). Функції не
// панікують: жодних індексів без перевірки меж і зрізів рядка не на межі символу.
//
// Відомі відмінності від PowerShell-версії (обидві — на нетипових вхідних даних):
// - `to_lowercase` Rust — повне відображення Unicode, `ToLowerInvariant` .NET — посимвольне: розходяться лише
//   на кількох символах (напр. `İ`), яких у заголовках спек немає;
// - `(?=\S)` і `(?=$|[^\p{L}\p{N}])` у кроках зняття `_` крейт `regex` не підтримує (ADR-0025 п. 3: `fancy-regex`
//   не береться), тож ці два кроки — ручний прохід із тією самою семантикою, зокрема відкатом жадібного `_+`.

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
    // Шаблони — літерали цього файла; помилка компіляції виявилась би першим же тестом.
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
fn rx_html_id() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    rx(&C, r#"(?i)<a\s[^>]*(?:name|id)\s*=\s*["']([^"']+)["']"#)
}
fn rx_slug_drop() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    rx(&C, r"[^\p{L}\p{M}\p{N}\p{Pc}\- ]")
}
fn rx_alnum() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    rx(&C, r"^[\p{L}\p{N}]$")
}

/// Текст без ведучого BOM.
pub fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{FEFF}').unwrap_or(text)
}

/// Рядки з позначкою «у огорожі». Огорожу закриває лише той самий символ, не коротша за відкривальну й без
/// info-рядка (як у CommonMark); незакрита тягнеться до кінця тексту.
pub fn scan_lines(text: &str) -> Vec<ScannedLine> {
    let mut out = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for line in strip_bom(text).split('\n') {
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
    // Префіксні суми байтів: розмір розділу — різниця двох значень.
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

fn is_alnum(c: char) -> bool {
    let mut buf = [0u8; 4];
    rx_alnum().is_match(c.encode_utf8(&mut buf))
}

/// Прибирає `_` на початку слова: `(^|[^\p{L}\p{N}])_+(?=\S)` -> `$1`. Жадібний `_+` при відкаті віддає один `_`.
fn strip_leading_underscores(chars: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(chars.len());
    let mut s = 0;
    while s < chars.len() {
        // Варіант `^` (лише на початку, нульової ширини), потім «один не-літера-не-цифра символ».
        let mut hit: Option<(usize, usize)> = None; // (довжина префікса, кількість `_`)
        for plen in [0usize, 1] {
            if plen == 0 && s != 0 {
                continue;
            }
            if plen == 1 && is_alnum(chars[s]) {
                continue;
            }
            let p = s + plen;
            let u = chars[p..].iter().take_while(|c| **c == '_').count();
            if u == 0 {
                continue;
            }
            let n = if chars.get(p + u).is_some_and(|c| !c.is_whitespace()) {
                u
            } else if u >= 2 {
                u - 1
            } else {
                continue;
            };
            hit = Some((plen, n));
            break;
        }
        match hit {
            Some((plen, n)) => {
                out.extend(&chars[s..s + plen]);
                s += plen + n;
            }
            None => {
                out.push(chars[s]);
                s += 1;
            }
        }
    }
    out
}

/// Прибирає `_` наприкінці слова: `(\S)_+(?=$|[^\p{L}\p{N}])` -> `$1`.
fn strip_trailing_underscores(chars: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(chars.len());
    let mut s = 0;
    while s < chars.len() {
        if !chars[s].is_whitespace() {
            let u = chars[s + 1..].iter().take_while(|c| **c == '_').count();
            if u > 0 {
                let n = if chars.get(s + 1 + u).is_none_or(|c| !is_alnum(*c)) {
                    u
                } else {
                    u - 1
                };
                if n > 0 {
                    out.push(chars[s]);
                    s += 1 + n;
                    continue;
                }
            }
        }
        out.push(chars[s]);
        s += 1;
    }
    out
}

/// Текст заголовка так, як його показує GitHub: розмітка посилань, картинок, HTML-тегів, інлайн-коду, акцентів.
pub fn rendered_text(raw: &str) -> String {
    static STEPS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    static ENTITY: OnceLock<Regex> = OnceLock::new();
    let steps = STEPS.get_or_init(|| {
        [
            (r"!\[([^\]]*)\]\([^)]*\)", "${1}"),
            (r"\[([^\]]*)\]\([^)]*\)", "${1}"),
            (r"\[([^\]]*)\]\[[^\]]*\]", "${1}"),
            (r"<[^>]+>", ""),
            (r"`+([^`]*)`+", "${1}"),
            (r"\\([!-/:-@\[-`{-~])", "${1}"),
        ]
        .into_iter()
        .map(|(p, r)| (Regex::new(p).expect("шаблон markdown"), r))
        .collect()
    });
    let mut t = raw.to_string();
    for (re, rep) in steps {
        t = re.replace_all(&t, *rep).into_owned();
    }
    // `_акцент_` зникає при рендері, а `snake_case` лишається: `_` прибираємо лише на межі слова.
    let chars: Vec<char> = t.chars().collect();
    let chars = strip_trailing_underscores(&strip_leading_underscores(&chars));
    let t: String = chars.into_iter().collect();
    rx(&ENTITY, r"(?i)&[a-z]+;|&#[0-9]+;")
        .replace_all(&t, "")
        .into_owned()
}

/// Slug за `github-slugger`: нижній регістр, лишаються літери, знаки, цифри, `_`, `-` і пробіл; пробіли -> `-`.
pub fn slug(text: &str) -> String {
    let t = rendered_text(text).to_lowercase();
    rx_slug_drop().replace_all(&t, "").replace(' ', "-")
}

/// Slug-и заголовків з суфіксами дублів `-1`, `-2`, як у GitHub.
pub fn heading_slugs(heads: &[Heading]) -> Vec<String> {
    let mut seen: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut out = Vec::with_capacity(heads.len());
    for h in heads {
        let base = slug(&h.text);
        let mut cand = base.clone();
        while seen.contains_key(&cand) {
            let n = seen.get(&base).copied().unwrap_or(0) + 1;
            seen.insert(base.clone(), n);
            cand = format!("{base}-{n}");
        }
        seen.insert(cand.clone(), 0);
        out.push(cand);
    }
    out
}

/// Значення `name`/`id` якорів `<a …>` у тексті (весь текст, без огляду на огорожі — як у PowerShell-версії).
pub fn html_anchors(text: &str) -> Vec<String> {
    rx_html_id()
        .captures_iter(strip_bom(text))
        .map(|c| c[1].to_string())
        .collect()
}

/// `§6.4` відповідає «6.4 …», «6.4. …», «6.4) …», «§6.4 …», але не «6.40 …» і не «6.4.1 …». Без урахування регістру
/// (`10A` знаходить «10a. …»).
pub fn number_matches(text: &str, number: &str) -> bool {
    let pattern = format!(r"(?i)^(?:§\s*)?{}(?:\.?(?:\s|$)|\))", regex::escape(number));
    Regex::new(&pattern).is_ok_and(|re| re.is_match(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Еталон: вивід tools/lib/Markdown.psm1 (Get-MdHeadings, Get-MdHeadingSlugs, ConvertTo-MdSlug,
    // Test-MdNumberMatch) на цьому ж тексті, знятий pwsh 7 2026-11-28.
    const DOC: &str = "# Заголовок один\n\n```bash\n# не заголовок\n```  \n## Під \"розділ\" ##\n~~~\n# в тильдах\n```  \n# ще в тильдах\n~~~\n# Заголовок один\n## `code` і [link](x) _акцент_ snake_case\n### a__b _ x_\n# Заголовок один\n```sh\n# незакрита\n";

    fn row(h: &Heading) -> (usize, &str, usize, usize, usize, u64) {
        (h.level, h.text.as_str(), h.line, h.start, h.end, h.bytes)
    }

    #[test]
    fn headings_match_powershell_reference() {
        let heads = headings(DOC);
        let rows: Vec<_> = heads.iter().map(row).collect();
        assert_eq!(
            rows,
            vec![
                (1, "Заголовок один", 1, 1, 11, 158),
                (2, "Під \"розділ\"", 6, 6, 11, 87),
                (1, "Заголовок один", 12, 12, 14, 93),
                (2, "`code` і [link](x) _акцент_ snake_case", 13, 13, 14, 63),
                (3, "a__b _ x_", 14, 14, 14, 14),
                (1, "Заголовок один", 15, 15, 17, 57),
            ]
        );
        // `#` в огорожах ``` і ~~~ — не заголовок; ``` усередині ~~~ її не закриває; незакрита — до кінця.
        assert!(!heads.iter().any(|h| h.text.contains("тильдах")
            || h.text.contains("не заголовок")
            || h.text.contains("незакрита")));
    }

    #[test]
    fn slugs_match_powershell_reference() {
        let slugs = heading_slugs(&headings(DOC));
        assert_eq!(
            slugs,
            [
                "заголовок-один",
                "під-розділ",
                "заголовок-один-1",
                "code-і-link-акцент-snake_case",
                "a_b-_-x",
                "заголовок-один-2",
            ]
        );
        for (raw, want) in [
            ("__a", "a"),
            ("_-_x", "-x"),
            ("a__b", "a_b"),
            ("a__", "a"),
            ("Привіт, Світе!", "привіт-світе"),
            ("Foo & bar &amp; baz", "foo--bar--baz"),
            ("_ _a", "_-a"),
            ("__", "_"),
            ("a_ b_", "a-b"),
        ] {
            assert_eq!(slug(raw), want, "{raw}");
        }
    }

    #[test]
    fn no_trailing_newline_matches_reference() {
        let rows: Vec<_> = headings("# A\nтекст\n## Б")
            .iter()
            .map(row)
            .collect::<Vec<_>>()
            .iter()
            .map(|r| (r.2, r.3, r.4, r.5))
            .collect();
        assert_eq!(rows, vec![(1, 1, 3, 21), (3, 3, 3, 6)]);
    }

    #[test]
    fn bom_before_first_heading_is_stripped() {
        let with = headings("\u{FEFF}# Один\n## Два\n");
        let without = headings("# Один\n## Два\n");
        assert_eq!(with, without);
        assert_eq!(with.len(), 2);
        assert_eq!(with[0].text, "Один");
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
        for t in ["6.40 Текст", "6.4.1 Текст", "16.4 X"] {
            assert!(!number_matches(t, "6.4"), "{t}");
        }
        assert!(number_matches("10a. X", "10A"));
        assert!(!number_matches("10a. X", "10"));
        // Крапка в номері — літерал, не будь-який символ.
        assert!(!number_matches("6x4 X", "6.4"));
    }

    #[test]
    fn html_anchors_name_and_id() {
        let a = html_anchors(
            "<a name=\"x1\"></a> текст <A ID='y-2'>\n```\n<a name=\"в-коді\">\n```\n<a href=\"z\">",
        );
        assert_eq!(a, ["x1", "y-2", "в-коді"]);
    }

    #[test]
    fn empty_and_degenerate_inputs_do_not_panic() {
        assert!(headings("").is_empty());
        assert!(headings("\n").is_empty());
        assert_eq!(slug(""), "");
        assert_eq!(slug("_"), "_");
        assert!(!number_matches("", "6.4"));
        assert!(headings("#").first().is_some_and(|h| h.text.is_empty()));
    }
}
