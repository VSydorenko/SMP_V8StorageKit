// Звірка дерев (еталон — tools/lib/TreeCompare.psm1): перелік відносних шляхів дерева на диску, binary-шляхи за
// `git check-attr`, класифікація «рівні / лише CR / змістовна / лише в дзеркалі / лише в дереві». Копія для
// `adopt`: класу «лише регістр шляху» (`-ClassifyCase`) і груп колізій регістру тут немає — їх просить лише
// `verify`, який ще в PowerShell. git — лише через ядро `git`.

use crate::git;
use crate::supply::is_supply_relative_path;
use std::collections::{BTreeSet, HashSet};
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

/// Результат `Compare-KitTrees` (без класів регістру).
#[derive(Debug, Default)]
pub struct Diff {
    pub equal: usize,
    pub cr_only: Vec<String>,
    pub content: Vec<String>,
    pub only_in_dump: Vec<String>,
    pub only_in_tree: Vec<String>,
    pub total: usize,
}

/// `Compare-KitTrees` (без `-CaseCollisions`/`-ClassifyCase`): шляхи порівнюються ординально, порядок — ординальний;
/// binary — лише побайтово.
pub fn compare_trees(
    dump_dir: &Path,
    tree_dir: &Path,
    binary: &HashSet<String>,
) -> Result<Diff, String> {
    let dump: HashSet<String> = relative_files(dump_dir)?.into_iter().collect();
    let tree: HashSet<String> = relative_files(tree_dir)?.into_iter().collect();
    let all: BTreeSet<&String> = dump.iter().chain(tree.iter()).collect();
    let mut d = Diff {
        total: all.len(),
        ..Diff::default()
    };
    let read = |p: &Path| fs::read(p).map_err(|e| format!("'{}': {e}", p.display()));
    for rel in all {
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
    Ok(d)
}
