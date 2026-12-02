// `adopt::remove_supply_from_index` на справжньому git (перенос блоку Pester `Remove-KitSupplyFromIndex`, що
// імпортував модуль adopt.psm1): поставка знімається з індексу, файл на диску цілий, чужий застейджений файл
// лишається — і без злиття, і в стані злиття (MERGE_HEAD).

use kit::adopt::remove_supply_from_index;
use kit::git;
use std::path::{Path, PathBuf};

const SUPPLY: &str = "src/Ext/ParentConfigurations";

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = kit::path_safety::remove_directory(&self.0);
    }
}

fn ok(repo: &Path, args: &[&str]) -> String {
    let out = git::run(repo, args, None, false).unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn staged(repo: &Path, path: &str) -> usize {
    ok(repo, &["diff", "--cached", "--name-only", "--", path])
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count()
}

/// Репозиторій з одним комітом, застейдженим `.cf` поставки й чужим `src/Other.xml`; з `merge` — у стані злиття.
fn staged_supply_repo(name: &str, merge: bool) -> (TempDir, PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp = TempDir(
        std::env::temp_dir().join(format!("kit-adopt-{name}-{}-{nanos}", std::process::id())),
    );
    let repo = tmp.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    ok(&repo, &["init", "-q", "-b", "main"]);
    ok(&repo, &["config", "user.email", "a@b.c"]);
    ok(&repo, &["config", "user.name", "n"]);
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    ok(&repo, &["add", "-A"]);
    ok(&repo, &["commit", "-q", "-m", "init"]);
    if merge {
        ok(&repo, &["checkout", "-q", "-b", "other"]);
        std::fs::write(repo.join("o.txt"), "o").unwrap();
        ok(&repo, &["add", "-A"]);
        ok(&repo, &["commit", "-q", "-m", "other"]);
        ok(&repo, &["checkout", "-q", "main"]);
        ok(
            &repo,
            &["merge", "--no-commit", "--no-ff", "-s", "ours", "other"],
        );
    }
    let dir = repo.join(SUPPLY);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Vendor.cf"), "cf").unwrap();
    std::fs::write(repo.join("src/Other.xml"), "x").unwrap();
    ok(&repo, &["add", "-A"]);
    (tmp, repo)
}

#[test]
fn unstages_supply_keeps_file_and_foreign_staged_without_and_with_merge() {
    for merge in [false, true] {
        let (_tmp, repo) = staged_supply_repo(if merge { "merge" } else { "plain" }, merge);
        assert_eq!(staged(&repo, SUPPLY), 1, "передумова: .cf застейджено");
        let removed = remove_supply_from_index(&repo, SUPPLY).unwrap();
        assert!(
            removed.contains(&format!("{SUPPLY}/Vendor.cf")),
            "{removed:?}"
        );
        assert_eq!(staged(&repo, SUPPLY), 0);
        assert!(repo.join(SUPPLY).join("Vendor.cf").exists());
        assert_eq!(staged(&repo, "src/Other.xml"), 1);
        if merge {
            let head = git::run(
                &repo,
                &["rev-parse", "-q", "--verify", "MERGE_HEAD"],
                None,
                true,
            )
            .unwrap();
            assert_eq!(head.code, 0, "злиття не скасовано");
        }
    }
}

#[test]
fn nothing_staged_gives_empty_result() {
    let (_tmp, repo) = staged_supply_repo("none", false);
    ok(&repo, &["reset", "-q"]);
    assert!(remove_supply_from_index(&repo, SUPPLY).unwrap().is_empty());
}
