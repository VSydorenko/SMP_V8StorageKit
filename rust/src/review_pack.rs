// `kit review-pack` — пакет рецензії для git-діапазону одним файлом (порт tools/lib/KitReviewPack.psm1 і
// tools/commands/review-pack.psm1, ADR-0027 п. 3): заголовок, коміти, stat і дифф із контекстом. Діф береться як
// один рядок байт-у-байт (`\r` CRLF-файлів 1С лишається). Коди: 0 записано; 1 збій; 2 помилка виклику чи невідомий
// ref; 3 «не перевірено»: base не предок голови, порожній діапазон, не git.

use crate::git;
use crate::profile::{self, Profile};
use regex::Regex;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

pub const COMMAND: &str = "review-pack";

pub const USAGE: &str = "\
review-pack <base> [<head>=HEAD] [-Out <файл>] [-Context <n>=10] [-Exclude <glob>]... [-Split <кб>]
review-pack -Branch [<head>=HEAD] …

Пише Markdown-пакет рецензії для base..head: заголовок (діапазон, коміти, файли, +/-),
список комітів, stat і дифф із <n> рядками контексту.

Лише зміни самої гілки: коли origin/<pr.base> (типово main) влили в гілку після <base>,
його коміти виходять зі списку, а його зміни — з діфу. Заголовок про це каже.

  -Branch          base = спільний предок голови й origin/<pr.base>: уся гілка
                   (фінальна рецензія перед PR).
  -Exclude <glob>  не включати шляхи в дифф (повторюваний); додається до поля профілю
                   \"review.exclude\" (lock-файли, згенероване). Виключені файли
                   лишаються переліченими в заголовку.
  -Split <кб>      коли пакет більший — кілька частин по межах файлів
                   (<ім'я>-part1.md, …).
  -Out <файл>      типово: <головний checkout>/.agents/out/review-<base7>-<head7>.md

Друкує кожен записаний шлях із розміром у КБ і приблизною кількістю токенів (символів/4).
Код: 0 записано; 2 помилка виклику чи невідомий ref; 3 не перевірено: base не предок
голови або порожній діапазон.";

/// Зупинка команди: код виходу й текст без префікса `review-pack: ERROR`.
#[derive(Debug)]
pub struct Stop {
    pub code: i32,
    pub message: String,
}

fn usage_err(m: impl Into<String>) -> Stop {
    Stop {
        code: 2,
        message: m.into(),
    }
}
fn not_checked(m: impl Into<String>) -> Stop {
    Stop {
        code: 3,
        message: m.into(),
    }
}
fn refusal(m: impl Into<String>) -> Stop {
    Stop {
        code: 1,
        message: m.into(),
    }
}

impl From<profile::ProfileError> for Stop {
    fn from(e: profile::ProfileError) -> Stop {
        Stop {
            code: e.code,
            message: e.message,
        }
    }
}

#[derive(Debug, Default)]
pub struct Args {
    pub positional: Vec<String>,
    pub out: Option<String>,
    pub context: Option<String>,
    pub exclude: Vec<String>,
    pub split: Option<String>,
    pub branch: bool,
}

pub struct Written {
    pub path: PathBuf,
    pub kb: f64,
    pub tokens: i64,
}

pub struct Packed {
    pub files: Vec<Written>,
    pub range: String,
    pub commits: usize,
    pub file_count: usize,
    pub plus: u64,
    pub minus: u64,
    excluded: usize,
    base_merged: bool,
    upstream: String,
}

struct G {
    root: PathBuf,
}

struct GitRes {
    code: i32,
    out: String,
    err: String,
}

impl G {
    fn try_run(&self, args: &[&str]) -> Result<GitRes, Stop> {
        let o = git::run(&self.root, args, None, true).map_err(|e| refusal(e.to_string()))?;
        Ok(GitRes {
            code: o.code,
            out: String::from_utf8_lossy(&o.stdout).into_owned(),
            err: String::from_utf8_lossy(&o.stderr).into_owned(),
        })
    }

    /// Без дозволу на збій: ненульовий код — зупинка з першим рядком stderr (як `Invoke-KitGit`).
    fn run(&self, args: &[&str]) -> Result<String, Stop> {
        let r = self.try_run(args)?;
        if r.code != 0 {
            let first = r
                .err
                .split('\n')
                .map(|l| l.trim_end_matches('\r'))
                .find(|l| !l.trim().is_empty())
                .unwrap_or("без повідомлення");
            return Err(refusal(format!(
                "git {} завершився з кодом {}: {first}",
                args[0], r.code
            )));
        }
        Ok(r.out)
    }
}

fn fence_for(text: &str) -> String {
    let mut longest = 0;
    let mut cur = 0;
    for c in text.chars() {
        if c == '`' {
            cur += 1;
            longest = longest.max(cur);
        } else {
            cur = 0;
        }
    }
    "`".repeat(3.max(longest + 1))
}

/// Дифф ділиться на шматки по файлах: кожен починається з `diff --git ` на початку рядка.
fn split_by_file(diff: &str) -> Vec<String> {
    let mut starts = vec![0usize];
    let mut pos = 0;
    while let Some(i) = diff[pos..].find('\n') {
        let next = pos + i + 1;
        if diff[next..].starts_with("diff --git ") {
            starts.push(next);
        }
        pos = next;
    }
    starts.sort_unstable();
    starts.dedup();
    let mut chunks = Vec::new();
    for (k, s) in starts.iter().enumerate() {
        let e = starts.get(k + 1).copied().unwrap_or(diff.len());
        let c = &diff[*s..e];
        if !c.trim().is_empty() {
            chunks.push(c.to_string());
        }
    }
    chunks
}

fn chunk_file(chunk: &str) -> String {
    let re = Regex::new(r"(?m)^diff --git a/(.*?) b/([^\r\n]*)").expect("шаблон review-pack");
    re.captures(chunk).map_or_else(
        || "?".to_string(),
        |c| c[2].trim_end_matches('\r').to_string(),
    )
}

fn lines_of(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|l| l.trim_end_matches('\r').to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

fn lexical_full(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn short(sha: &str) -> &str {
    &sha[..7.min(sha.len())]
}

fn quoted(items: &[String]) -> String {
    items
        .iter()
        .map(|s| format!("`{s}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn write_file(path: &Path, text: &str) -> Result<(), Stop> {
    let r = (|| -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, text.as_bytes())
    })();
    r.map_err(|e| refusal(format!("не вдалось записати {}: {e}", path.display())))
}

fn written(path: PathBuf, text: &str) -> Written {
    let bytes = text.len() as f64;
    Written {
        path,
        kb: (bytes / 1024.0 * 10.0).round_ties_even() / 10.0,
        tokens: (text.encode_utf16().count() as f64 / 4.0).round_ties_even() as i64,
    }
}

fn profile_list(p: &Profile, path: &str) -> Vec<String> {
    match p.value(path) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.iter().map(profile::ps_string).collect(),
        Some(v) => vec![profile::ps_string(v)],
    }
}

pub fn pack(cwd: &Path, a: &Args) -> Result<Packed, Stop> {
    let branch = a.branch;
    let pos = &a.positional;
    if branch {
        if pos.len() > 1 {
            return Err(usage_err("з -Branch можна вказати лише <head>"));
        }
    } else if pos.is_empty() || pos.len() > 2 {
        return Err(usage_err("потрібен <base>, далі необов'язковий <head>"));
    }
    let context: u32 = match &a.context {
        None => 10,
        Some(c) => c
            .parse::<u32>()
            .ok()
            .filter(|_| !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| usage_err("-Context має бути невід'ємним цілим"))?,
    };
    let split_kb: f64 = match &a.split {
        None => 0.0,
        Some(s) => Some(crate::doc::to_number(s))
            .filter(|v| *v > 0.0)
            .ok_or_else(|| usage_err("-Split має бути додатним числом КБ"))?,
    };
    let (base, head) = if branch {
        (None, pos.first().cloned().unwrap_or_else(|| "HEAD".into()))
    } else {
        (
            Some(pos[0].clone()),
            pos.get(1).cloned().unwrap_or_else(|| "HEAD".into()),
        )
    };

    let prof = Profile::load(cwd)?;
    let g = G {
        root: prof.root.clone(),
    };
    let pr_base = prof.value("pr.base").map_or_else(
        || "main".to_string(),
        // Явний `null` у профілі PowerShell перетворював на порожній рядок: `origin/`.
        |v| {
            if v.is_null() {
                String::new()
            } else {
                profile::ps_string(v)
            }
        },
    );
    let upstream = format!("origin/{pr_base}");
    let up_r = g.try_run(&[
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("{upstream}^{{commit}}"),
    ])?;
    let up_ok = up_r.code == 0;
    if branch && !up_ok {
        return Err(usage_err(format!(
            "-Branch: немає {upstream} (git fetch origin?)"
        )));
    }
    let base_ref = if branch {
        let mb = g.try_run(&["merge-base", up_r.out.trim(), &head])?;
        if mb.code != 0 {
            return Err(not_checked(format!(
                "-Branch: немає спільного предка {upstream} і {head}"
            )));
        }
        mb.out.trim().to_string()
    } else {
        base.clone().unwrap_or_default()
    };
    let mut sha = Vec::new();
    for (name, r) in [("base", &base_ref), ("head", &head)] {
        let x = g.try_run(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{r}^{{commit}}"),
        ])?;
        if x.code != 0 {
            return Err(usage_err(format!("невідомий ref ({name}): {r}")));
        }
        sha.push(x.out.trim().to_string());
    }
    let (sha_base, sha_head) = (sha[0].clone(), sha[1].clone());
    let range = format!("{sha_base}..{sha_head}");

    let anc = g.try_run(&["merge-base", "--is-ancestor", &sha_base, &sha_head])?;
    if anc.code == 1 {
        return Err(not_checked(format!(
            "не перевірено: {base_ref} не предок {head}"
        )));
    }
    if anc.code != 0 {
        return Err(refusal(format!(
            "git merge-base завершився з кодом {}: {}",
            anc.code,
            anc.err
                .split('\n')
                .next()
                .unwrap_or("")
                .trim_end_matches('\r')
        )));
    }

    // Гілка влила main після BASE: коміти — без досяжних з main, дифф — від «BASE + той main» (віртуальний мердж).
    let mut from = sha_base.clone();
    let mut not_main: Vec<String> = Vec::new();
    let mut adjusted: Option<String> = None;
    if up_ok {
        let t = g.try_run(&["merge-base", &sha_head, up_r.out.trim()])?;
        let t_sha = (t.code == 0).then(|| t.out.trim().to_string());
        let foreign: i64 = match &t_sha {
            Some(t) => g
                .run(&["rev-list", "--count", &format!("{sha_base}..{t}")])?
                .trim()
                .parse()
                .unwrap_or(0),
            None => 0,
        };
        if let Some(t) = t_sha
            && foreign > 0
            && t != sha_head
        {
            not_main = vec!["--not".into(), t.clone()];
            let (b7, t7) = (short(&sha_base), short(&t));
            let mt = g.try_run(&["merge-tree", "--write-tree", &sha_base, &t])?;
            if mt.code == 0 {
                from = mt.out.split('\n').next().unwrap_or("").trim().to_string();
                adjusted = Some(format!(
                    "- Гілка влила {upstream}: {foreign} його комітів виключено; дифф — проти {b7}, злитого з {t7}"
                ));
            } else {
                from = t.clone();
                adjusted = Some(format!(
                    "- Гілка влила {upstream}: {foreign} його комітів виключено; {b7} і {t7} конфліктують, тож дифф — проти {t7} і показує також роботу гілки до {base_ref}"
                ));
            }
        }
    }
    let span = [from.as_str(), sha_head.as_str()];

    let mut log = vec![
        "log",
        "--no-color",
        "--oneline",
        "--no-decorate",
        range.as_str(),
    ];
    log.extend(not_main.iter().map(String::as_str));
    let commits = g.run(&log)?.trim_end().to_string();
    if commits.is_empty() {
        let extra = if not_main.is_empty() {
            String::new()
        } else {
            format!(" (лише коміти {upstream})")
        };
        return Err(not_checked(format!(
            "не перевірено: порожній діапазон {base_ref}..{head}{extra}"
        )));
    }

    let mut globs = profile_list(&prof, "review.exclude");
    globs.extend(a.exclude.iter().cloned());
    globs.retain(|s| !s.is_empty());
    let mut pathspec: Vec<String> = Vec::new();
    if !globs.is_empty() {
        pathspec.push("--".into());
        pathspec.push(".".into());
        pathspec.extend(globs.iter().map(|g| format!(":(exclude,glob){g}")));
    }
    let with_span = |head: &[&str]| -> Vec<String> {
        let mut v: Vec<String> = head.iter().map(|s| s.to_string()).collect();
        v.extend(span.iter().map(|s| s.to_string()));
        v.extend(pathspec.iter().cloned());
        v
    };
    let run_owned = |v: Vec<String>| -> Result<String, Stop> {
        let r: Vec<&str> = v.iter().map(String::as_str).collect();
        g.run(&r)
    };
    let all_files = {
        let mut v: Vec<String> = ["diff", "--name-only"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        v.extend(span.iter().map(|s| s.to_string()));
        lines_of(&run_owned(v)?)
    };
    let kept = lines_of(&run_owned(with_span(&["diff", "--name-only"]))?);
    let excluded: Vec<String> = all_files
        .iter()
        .filter(|f| !kept.contains(f))
        .cloned()
        .collect();

    let (mut plus, mut minus) = (0u64, 0u64);
    for line in lines_of(&run_owned(with_span(&["diff", "--numstat"]))?) {
        let f: Vec<&str> = line.split('\t').collect();
        if let Some(n) = f
            .first()
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            plus += n.parse::<u64>().unwrap_or(0);
        }
        if let Some(n) = f
            .get(1)
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            minus += n.parse::<u64>().unwrap_or(0);
        }
    }
    let stat = run_owned(with_span(&["diff", "--no-color", "--stat=120"]))?
        .trim_end()
        .to_string();
    let ctx_arg = format!("-U{context}");
    let diff = run_owned(with_span(&[
        "diff",
        "--no-color",
        "--no-ext-diff",
        &ctx_arg,
    ]))?;
    let count = commits.split('\n').count();
    let (base7, head7) = (short(&sha_base).to_string(), short(&sha_head).to_string());

    let mut header = vec![
        format!("# Пакет рецензії: {base7}..{head7}"),
        String::new(),
        format!("- Діапазон: `{base_ref}..{head}` = `{range}`"),
        format!(
            "- Комітів: {count}; файлів: {}; +{plus} / -{minus}; контекст: {context} рядків",
            kept.len()
        ),
    ];
    if let Some(adj) = &adjusted {
        header.push(adj.clone());
    }
    if !excluded.is_empty() {
        header.push(format!(
            "- Виключено з діфу ({}): {}",
            excluded.len(),
            quoted(&excluded)
        ));
    }
    let commits_block = vec![
        String::new(),
        "## Коміти".into(),
        String::new(),
        commits.clone(),
    ];
    let stat_fence = fence_for(&stat);
    let stat_block = vec![
        String::new(),
        "## Змінені файли".into(),
        String::new(),
        format!("{stat_fence}text"),
        stat.clone(),
        stat_fence,
    ];
    let diff_block = |body: &str, title: &str| -> Vec<String> {
        let f = fence_for(body);
        vec![
            String::new(),
            title.to_string(),
            String::new(),
            format!("{f}diff"),
            body.trim_end().to_string(),
            f,
            String::new(),
        ]
    };

    let out_path = match &a.out {
        Some(o) => {
            let p = Path::new(o);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                cwd.join(p)
            }
        }
        None => {
            profile::agents_out_dir(&prof.root, true)?.join(format!("review-{base7}-{head7}.md"))
        }
    };
    let out_path = lexical_full(&out_path);
    let mut whole_lines = header.clone();
    whole_lines.extend(commits_block.clone());
    whole_lines.extend(stat_block.clone());
    whole_lines.extend(diff_block(&diff, "## Дифф"));
    let whole = whole_lines.join("\n");

    let mut files: Vec<Written> = Vec::new();
    if split_kb <= 0.0 || (whole.len() as f64) <= split_kb * 1024.0 {
        write_file(&out_path, &whole)?;
        files.push(written(out_path.clone(), &whole));
    } else {
        let limit = split_kb * 1024.0;
        let mut groups: Vec<Vec<String>> = Vec::new();
        let mut cur: Vec<String> = Vec::new();
        let mut size = 0f64;
        for chunk in split_by_file(&diff) {
            let n = chunk.len() as f64;
            if !cur.is_empty() && size + n > limit {
                groups.push(std::mem::take(&mut cur));
                size = 0.0;
            }
            cur.push(chunk);
            size += n;
        }
        if !cur.is_empty() {
            groups.push(cur);
        }
        let ext = out_path.extension().map_or_else(
            || ".md".to_string(),
            |e| format!(".{}", e.to_string_lossy()),
        );
        let full = out_path.to_string_lossy().into_owned();
        let own_ext_len = out_path
            .extension()
            .map_or(0, |e| e.to_string_lossy().len() + 1);
        let stem = &full[..full.len() - own_ext_len];
        let n = groups.len();
        for (i, grp) in groups.iter().enumerate() {
            let path = PathBuf::from(format!("{stem}-part{}{ext}", i + 1));
            let names: Vec<String> = grp.iter().map(|c| chunk_file(c)).collect();
            let part_line = format!(
                "- Частина {} з {n}: файлів {} — {}",
                i + 1,
                names.len(),
                quoted(&names)
            );
            let mut lines = header.clone();
            lines.push(part_line);
            lines.extend(commits_block.clone());
            if i == 0 {
                lines.extend(stat_block.clone());
            }
            lines.extend(diff_block(
                &grp.concat(),
                &format!("## Дифф (частина {}/{n})", i + 1),
            ));
            let body = lines.join("\n");
            write_file(&path, &body)?;
            files.push(written(path, &body));
        }
    }

    Ok(Packed {
        files,
        range: format!("{base7}..{head7}"),
        commits: count,
        file_count: kept.len(),
        plus,
        minus,
        excluded: excluded.len(),
        base_merged: adjusted.is_some(),
        upstream,
    })
}

pub fn thousands(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// Шлях для друку: відносний від `cwd` із `/`, якщо лежить під ним; інакше — повний.
fn display_path(path: &Path, cwd: &Path) -> String {
    let (p, c) = (path.to_string_lossy(), cwd.to_string_lossy());
    let c = c.trim_end_matches(['\\', '/']);
    let under = p.len() > c.len() + 1
        && p.get(..c.len()).is_some_and(|h| h.eq_ignore_ascii_case(c))
        && matches!(p.as_bytes()[c.len()], b'\\' | b'/');
    if under {
        p[c.len() + 1..].replace('\\', "/")
    } else {
        p.into_owned()
    }
}

/// Виконує команду; `Ok(lines)` — рядки stdout, `Err` — зупинка.
pub fn run(cwd: &Path, a: &Args) -> Result<Vec<String>, Stop> {
    let r = pack(cwd, a)?;
    let mut out = Vec::new();
    for f in &r.files {
        out.push(format!(
            "записано {}: {:.1} КБ, ~{} токенів",
            display_path(&f.path, cwd),
            f.kb,
            thousands(f.tokens)
        ));
    }
    let mut line = format!(
        "діапазон {}: комітів {}, файлів {}, +{}/-{}",
        r.range, r.commits, r.file_count, r.plus, r.minus
    );
    if r.excluded > 0 {
        line += &format!(", виключено {}", r.excluded);
    }
    if r.files.len() > 1 {
        line += &format!(", частин {}", r.files.len());
    }
    if r.base_merged {
        line += &format!("; {} влито: його змін немає в пакеті", r.upstream);
    }
    out.push(line);
    if r.files.is_empty() {
        // Порожній дифф із -Split: PowerShell-версія падала на `$r.Files[0]` цим самим текстом.
        return Err(refusal("Index was outside the bounds of the array."));
    }
    let target = if r.files.len() > 1 {
        format!("{} частини", r.files.len())
    } else {
        display_path(&r.files[0].path, cwd)
    };
    out.push(format!(
        "next: передай {target} рецензенту (агент v8storagekit:task-reviewer або скіл v8storagekit:review)"
    ));
    Ok(out)
}
