// Звіт сховища конфігурації (`tools/lib/StorageReport.psm1`): MXL-файл `/ConfigurationRepositoryReport` → версії.
// Розбір стоїть на двох застереженнях еталона: невпізнана комірка зупиняє розбір (історія в git незамінна), а мітки
// порівнюються без регістру (хеш-таблиці PowerShell). Збору звіту тут немає — його робить модуль `platform`.

use regex::Regex;
use std::path::Path;

/// Час версії зі звіту: календарні складові без часової зони (`[datetime]` з `ParseExact`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Stamp {
    pub year: u32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Stamp {
    /// `[datetime]::MinValue`: версія без дати чи часу.
    pub const MIN: Stamp = Stamp {
        year: 1,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
    };

    /// `yyyy-MM-dd HH:mm` — рядок переліку версій.
    pub fn short(&self) -> String {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute
        )
    }

    /// `yyyy-MM-ddTHH:mm:ss` — дата автора й комітера в git.
    pub fn git_date(&self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

/// Версія сховища зі звіту. Розділи «Добавлены/Изменены/Удалены» розбираються (форма звіту перевіряється), але
/// не зберігаються: `sync` їх не читає.
#[derive(Debug, Clone)]
pub struct VersionRecord {
    pub version: i64,
    pub user: String,
    /// Дата як у звіті (`d.M.yyyy`) — рядок для друку.
    pub date: String,
    pub config_version: String,
    pub comment: String,
    pub timestamp: Stamp,
}

impl VersionRecord {
    /// Перший непорожній рядок коментаря (за потреби — обрізаний): `Where-Object { $_.Trim() } | Select -First 1`.
    pub fn first_comment_line(&self) -> Option<String> {
        self.comment
            .split('\n')
            .map(|l| l.trim_end_matches('\r'))
            .find(|l| !l.trim().is_empty())
            .map(str::to_string)
    }
}

/// `Get-MxlStringCells`: рядкові комірки `{"#","…"}` з рядків MXL; комірка може тривати кілька рядків.
fn string_cells(lines: &[&str]) -> Result<Vec<String>, String> {
    let closing = Regex::new(r#""\}[,\d]*$"#).map_err(|e| e.to_string())?;
    let tail = Regex::new(r"\}[,\d]*$").map_err(|e| e.to_string())?;
    let mut cells: Vec<String> = Vec::new();
    let mut buffer: Option<String> = None;
    for line in lines {
        match buffer.as_mut() {
            Some(b) => {
                b.push('\n');
                b.push_str(line);
            }
            None => {
                let Some(rest) = line.strip_prefix("{\"#\",\"") else {
                    continue;
                };
                buffer = Some(rest.to_string());
            }
        }
        let Some(b) = buffer.as_ref() else { continue };
        if closing.is_match(b) {
            let stripped = tail.replace(b, "").trim_end().to_string();
            let value = stripped.strip_suffix('"').unwrap_or(&stripped);
            cells.push(value.replace("\"\"", "\""));
            buffer = None;
        }
    }
    if let Some(b) = buffer {
        let mut preview: String = b.chars().take(200).collect();
        if b.chars().count() > 200 {
            preview.push('…');
        }
        return Err(format!(
            "MXL-звіт обірвався всередині незакритої комірки: '{preview}'"
        ));
    }
    Ok(cells)
}

/// `ConvertFrom-MxlText`: UTF-8 без BOM (BOM — у перших 64 байтах), рядки за `\r?\n`.
fn mxl_text(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("'{}': {e}", path.display()))?;
    let limit = bytes.len().saturating_sub(2).min(64);
    let start = (0..limit)
        .find(|&i| bytes[i] == 0xEF && bytes[i + 1] == 0xBB && bytes[i + 2] == 0xBF)
        .map_or(0, |i| i + 3);
    Ok(String::from_utf8_lossy(&bytes[start..]).into_owned())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Version,
    User,
    Date,
    Time,
    ConfigVersion,
    Comment,
    /// «Метка:» і «Комментарий метки:» — комірка-значення читається, але `sync` її не використовує.
    Ignored,
}

fn label(cell: &str) -> Option<(&'static str, Field)> {
    let low = cell.to_lowercase();
    [
        ("Версия:", Field::Version),
        ("Пользователь:", Field::User),
        ("Дата создания:", Field::Date),
        ("Время создания:", Field::Time),
        ("Версия конфигурации:", Field::ConfigVersion),
        ("Комментарий:", Field::Comment),
        ("Метка:", Field::Ignored),
        ("Комментарий метки:", Field::Ignored),
    ]
    .into_iter()
    .find(|(l, _)| l.to_lowercase() == low)
}

fn is_list_label(cell: &str) -> bool {
    let low = cell.to_lowercase();
    ["Добавлены:", "Изменены:", "Удалены:"]
        .iter()
        .any(|l| l.to_lowercase() == low)
}

fn is_header_label(cell: &str) -> bool {
    let low = cell.to_lowercase();
    ["Дата отчета:", "Время отчета:"]
        .iter()
        .any(|l| l.to_lowercase() == low)
}

struct Draft {
    version: i64,
    user: String,
    date: String,
    time: String,
    config_version: String,
    comment: String,
}

/// `d.M.yyyy H:m:s`: одинарні специфікатори приймають одну чи дві цифри, рік — рівно чотири.
fn parse_stamp(date: &str, time: &str) -> Result<Stamp, String> {
    let bad = || {
        format!(
            "Рядок '{date} {time}' не розпізнано як дату й час звіту сховища (очікувалась форма d.M.yyyy H:m:s)."
        )
    };
    let num = |s: &str, max_len: usize| -> Option<u32> {
        if s.is_empty() || s.len() > max_len || !s.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    };
    let d: Vec<&str> = date.split('.').collect();
    let t: Vec<&str> = time.split(':').collect();
    if d.len() != 3 || t.len() != 3 || d[2].len() != 4 {
        return Err(bad());
    }
    let stamp = Stamp {
        day: num(d[0], 2).ok_or_else(bad)?,
        month: num(d[1], 2).ok_or_else(bad)?,
        year: num(d[2], 4).ok_or_else(bad)?,
        hour: num(t[0], 2).ok_or_else(bad)?,
        minute: num(t[1], 2).ok_or_else(bad)?,
        second: num(t[2], 2).ok_or_else(bad)?,
    };
    let valid = (1..=12).contains(&stamp.month)
        && (1..=31).contains(&stamp.day)
        && stamp.year >= 1
        && stamp.hour < 24
        && stamp.minute < 60
        && stamp.second < 60;
    if !valid {
        return Err(bad());
    }
    Ok(stamp)
}

/// `Read-StorageReport`: версії зі звіту, за номером версії (стабільно).
pub fn read_report(path: &Path) -> Result<Vec<VersionRecord>, String> {
    let text = mxl_text(path)?;
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let cells = string_cells(&lines)?;

    let mut drafts: Vec<Draft> = Vec::new();
    let mut pending: Option<Field> = None;
    let mut pending_list = false;
    let mut skip_header_value = false;
    // До першого відомого заголовка комірки — титульний рядок друкованої форми: їх ігноруємо.
    let mut saw_known_label = false;

    for cell in &cells {
        if skip_header_value {
            skip_header_value = false;
            continue;
        }
        if is_header_label(cell) {
            saw_known_label = true;
            skip_header_value = true;
            continue;
        }
        if let Some((_, field)) = label(cell) {
            saw_known_label = true;
            if field == Field::Version {
                drafts.push(Draft {
                    version: 0,
                    user: String::new(),
                    date: String::new(),
                    time: String::new(),
                    config_version: String::new(),
                    comment: String::new(),
                });
            }
            pending = Some(field);
            pending_list = false;
            continue;
        }
        if is_list_label(cell) {
            if drafts.is_empty() {
                return Err(format!(
                    "Розділ '{cell}' зустрівся до першої версії у звіті сховища — неочікувана форма звіту."
                ));
            }
            pending_list = true;
            pending = None;
            continue;
        }
        if let (Some(field), Some(cur)) = (pending, drafts.last_mut()) {
            match field {
                Field::Version => {
                    cur.version = cell.trim().parse::<i64>().map_err(|_| {
                        format!("Номер версії у звіті сховища не є числом: '{cell}'")
                    })?;
                }
                Field::User => cur.user = cell.clone(),
                Field::Date => cur.date = cell.clone(),
                Field::Time => cur.time = cell.clone(),
                Field::ConfigVersion => cur.config_version = cell.clone(),
                Field::Comment => cur.comment = cell.clone(),
                Field::Ignored => {}
            }
            pending = None;
            continue;
        }
        if pending_list && !drafts.is_empty() {
            continue;
        }
        if !saw_known_label {
            continue;
        }
        return Err(format!(
            "Неочікувана комірка звіту сховища (немає активного поля для неї): '{cell}'"
        ));
    }

    let mut result: Vec<VersionRecord> = Vec::new();
    for d in drafts {
        let timestamp = if !d.date.is_empty() && !d.time.is_empty() {
            parse_stamp(&d.date, &d.time)?
        } else {
            Stamp::MIN
        };
        result.push(VersionRecord {
            version: d.version,
            user: d.user,
            date: d.date,
            config_version: d.config_version,
            comment: d.comment,
            timestamp,
        });
    }
    result.sort_by_key(|r| r.version);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(lines: &[&str]) -> Vec<String> {
        string_cells(lines).unwrap()
    }

    #[test]
    fn multiline_cell_with_doubled_quotes_is_one_cell() {
        let got = cells(&[
            "{\"#\",\"Версия:\"},",
            "{\"#\",\"перший \"\"рядок\"\"",
            "другий рядок\"},1",
        ]);
        assert_eq!(
            got,
            vec![
                "Версия:".to_string(),
                "перший \"рядок\"\nдругий рядок".to_string()
            ]
        );
    }

    #[test]
    fn unclosed_cell_stops_with_its_beginning() {
        let e = string_cells(&["{\"#\",\"обірвано"]).unwrap_err();
        assert!(e.starts_with("MXL-звіт обірвався всередині незакритої комірки: 'обірвано"));
    }

    #[test]
    fn stamp_accepts_single_digit_parts_and_rejects_garbage() {
        let s = parse_stamp("3.12.2026", "1:27:39").unwrap();
        assert_eq!(s.git_date(), "2026-12-03T01:27:39");
        assert!(parse_stamp("31.02.2026x", "1:2:3").is_err());
        assert!(parse_stamp("3.12.26", "1:2:3").is_err());
    }
}
