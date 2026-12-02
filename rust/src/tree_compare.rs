// Звірка дерев (еталон — tools/lib/TreeCompare.psm1): перелік відносних шляхів дерева на диску, binary-шляхи за
// `git check-attr`, класифікація «рівні / лише CR / змістовна / лише в дзеркалі / лише в дереві»; для `verify` — ще групи
// колізій регістру й клас «лише регістр шляху» (`compare_trees_classified`); adopt кличе без них. git — лише через
// ядро `git`.

use crate::case_guard::fold;
use crate::git;
use crate::supply::is_supply_relative_path;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

/// Службові файли платформи: у звірку не входять.
const PLATFORM_JUNK: [&str; 2] = ["ConfigDumpInfo.xml", "DumpFilesIndex.txt"];

/// `Test-KitComparableRelativePath`: не службовий файл платформи й не поставка вендора.
pub fn is_comparable_relative_path(rel: &str) -> bool {
    let leaf = rel.rsplit('/').next().unwrap_or(rel);
    !PLATFORM_JUNK.contains(&leaf) && !is_supply_relative_path(rel)
}

/// Чи прихований або системний запис: `Get-ChildItem` без `-Force` таких не перелічує (паритет).
fn hidden_or_system(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & (0x2 | 0x4) != 0
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) -> Result<(), String> {
    let err = |e: std::io::Error| format!("'{}': {e}", dir.display());
    for e in fs::read_dir(dir).map_err(err)? {
        let e = e.map_err(err)?;
        let meta = fs::symlink_metadata(e.path()).map_err(err)?;
        if hidden_or_system(&meta) {
            continue;
        }
        // Посилання на теку `Get-ChildItem -Recurse` не розгортає і як файл не перелічує.
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 && meta.file_attributes() & 0x10 != 0 {
                continue;
            }
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let child = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        if meta.is_dir() {
            walk(&e.path(), &child, out)?;
        } else {
            out.push(child);
        }
    }
    Ok(())
}

/// `Get-KitRelativeFiles`: відносні шляхи файлів під `root` з `/`, без службових файлів і поставки. Теки немає —
/// порожньо.
pub fn relative_files(root: &Path) -> Result<Vec<String>, String> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    walk(root, "", &mut out)?;
    out.retain(|r| is_comparable_relative_path(r));
    Ok(out)
}

/// `Get-KitBinaryPaths`: які з відносних шляхів (під `repo_path`) git вважає binary.
pub fn binary_paths(
    repo_root: &Path,
    repo_path: &str,
    relative: &[String],
) -> Result<HashSet<String>, String> {
    let mut set = HashSet::new();
    if relative.is_empty() {
        return Ok(set);
    }
    let prefix = repo_path
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    let mut stdin = Vec::new();
    for r in relative {
        stdin.extend_from_slice(format!("{prefix}/{r}").as_bytes());
        stdin.push(0);
    }
    let out = git::run(
        repo_root,
        &["check-attr", "-z", "binary", "--stdin"],
        Some(&stdin),
        true,
    )
    .map_err(|e| e.to_string())?;
    if out.code != 0 {
        return Err(format!(
            "git check-attr завершився з кодом {}: {}",
            out.code,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let fields: Vec<&str> = text.split('\0').collect();
    let mut i = 0;
    while i + 2 < fields.len() {
        if fields[i + 2] == "set" {
            let p = fields[i];
            let rel = p.get(prefix.len()..).unwrap_or(p).trim_start_matches('/');
            set.insert(rel.to_string());
        }
        i += 3;
    }
    Ok(set)
}

/// Група шляхів, що різняться лише регістром (`Get-KitCaseCollisions`): `in_dump` — перший член, який є в дампі.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseGroup {
    pub paths: Vec<String>,
    pub in_dump: Option<String>,
}

/// Пара «лише регістр шляху»: той самий файл у дампі й дереві під іменами, що різняться регістром.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseOnly {
    pub dump: String,
    pub tree: String,
    pub content_equal: bool,
}

/// Результат `Compare-KitTrees`. Поля регістру заповнює лише `compare_trees_classified`.
#[derive(Debug, Default)]
pub struct Diff {
    pub equal: usize,
    pub cr_only: Vec<String>,
    pub content: Vec<String>,
    pub only_in_dump: Vec<String>,
    pub only_in_tree: Vec<String>,
    pub total: usize,
    pub case_collisions: Vec<CaseGroup>,
    pub case_only: Vec<CaseOnly>,
    /// Шляхи з `total`, що пішли в групи регістру (на NTFS група в дереві — один файл).
    pub case_collided_paths: usize,
}

/// `Compare-KitTrees` (без `-CaseCollisions`/`-ClassifyCase`): шляхи порівнюються ординально, порядок — ординальний;
/// binary — лише побайтово.
pub fn compare_trees(
    dump_dir: &Path,
    tree_dir: &Path,
    binary: &HashSet<String>,
) -> Result<Diff, String> {
    compare_trees_classified(dump_dir, tree_dir, binary, &[], false)
}

/// `Compare-KitTrees -CaseCollisions … [-ClassifyCase]` (verify): шляхи груп регістру (відносні до `tree_dir`)
/// звітуються окремим класом, бо на NTFS члени групи вже злились в один файл при експорті. Клас «лише регістр шляху»
/// — лише на явний запит verify: adopt кличе без нього, інакше пара мусить лишатись в `only_in_dump`/`only_in_tree`.
pub fn compare_trees_classified(
    dump_dir: &Path,
    tree_dir: &Path,
    binary: &HashSet<String>,
    collisions: &[Vec<String>],
    classify_case: bool,
) -> Result<Diff, String> {
    let dump: HashSet<String> = relative_files(dump_dir)?.into_iter().collect();
    let tree: HashSet<String> = relative_files(tree_dir)?.into_iter().collect();
    let all: BTreeSet<&String> = dump.iter().chain(tree.iter()).collect();
    let mut d = Diff {
        total: all.len(),
        ..Diff::default()
    };
    let mut collided: HashSet<String> = HashSet::new();
    for g in collisions {
        collided.extend(g.iter().map(|p| fold(p)));
        d.case_collisions.push(CaseGroup {
            paths: g.clone(),
            in_dump: g.iter().find(|p| dump.contains(*p)).cloned(),
        });
    }
    let read = |p: &Path| fs::read(p).map_err(|e| format!("'{}': {e}", p.display()));
    for rel in all {
        if collided.contains(&fold(rel)) {
            d.case_collided_paths += 1;
            continue;
        }
        let (in_dump, in_tree) = (dump.contains(rel), tree.contains(rel));
        if in_dump && !in_tree {
            d.only_in_dump.push(rel.clone());
            continue;
        }
        if in_tree && !in_dump {
            d.only_in_tree.push(rel.clone());
            continue;
        }
        let a = read(&dump_dir.join(rel))?;
        let b = read(&tree_dir.join(rel))?;
        if a == b {
            d.equal += 1;
            continue;
        }
        if binary.contains(rel) {
            d.content.push(rel.clone());
            continue;
        }
        let strip = |v: &[u8]| v.iter().copied().filter(|b| *b != 13).collect::<Vec<u8>>();
        if strip(&a) == strip(&b) {
            d.cr_only.push(rel.clone());
        } else {
            d.content.push(rel.clone());
        }
    }
    if classify_case && !d.only_in_dump.is_empty() && !d.only_in_tree.is_empty() {
        // Ключ — шлях дерева без регістру; пара можлива, лише коли такий шлях у дереві рівно один.
        let mut by_fold: HashMap<String, Vec<String>> = HashMap::new();
        for t in &d.only_in_tree {
            by_fold.entry(fold(t)).or_default().push(t.clone());
        }
        let mut paired_dump: Vec<String> = Vec::new();
        let mut paired_tree: Vec<String> = Vec::new();
        for dp in &d.only_in_dump {
            let Some(group) = by_fold.get(&fold(dp)) else {
                continue;
            };
            let [tp] = group.as_slice() else { continue };
            let content_equal = read(&dump_dir.join(dp))? == read(&tree_dir.join(tp))?;
            d.case_only.push(CaseOnly {
                dump: dp.clone(),
                tree: tp.clone(),
                content_equal,
            });
            paired_dump.push(dp.clone());
            paired_tree.push(tp.clone());
        }
        d.only_in_dump.retain(|p| !paired_dump.contains(p));
        d.only_in_tree.retain(|p| !paired_tree.contains(p));
    }
    Ok(d)
}

/// `Get-KitTreePaths`: повні шляхи файлів `rev` (опційно під `path`) — сирі, UTF-8 (`ls-tree -r -z --name-only`).
pub fn tree_paths(root: &Path, rev: &str, path: Option<&str>) -> Result<Vec<String>, String> {
    let mut args: Vec<String> = ["ls-tree", "-r", "-z", "--name-only", rev]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if let Some(p) = path.filter(|p| !p.is_empty()) {
        args.push("--".to_string());
        args.push(p.replace('\\', "/").trim_end_matches('/').to_string());
    }
    let out = git::run(root, &args, None, true).map_err(|e| e.to_string())?;
    if out.code != 0 {
        return Err(format!(
            "git ls-tree {rev} завершився з кодом {}: {}",
            out.code,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect())
}
