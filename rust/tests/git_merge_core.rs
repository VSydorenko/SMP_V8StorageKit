// `git_merge::merge_branch_into` на справжньому git (перенос запобіжників `tools/tests/GitMerge.Tests.ps1`, #240):
// зупинки лишають і гілку, і файли цілими; щасливий шлях in-place оновлює і ref, і робочу копію.

use kit::git;
use kit::git_merge::{Outcome, merge_branch_into};
use std::path::{Path, PathBuf};

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = kit::path_safety::remove_directory(&self.0);
    }
}

fn ok(repo: &Path, args: &[&str]) -> String {
    let out = git::run(repo, args, None, false).unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(repo: &Path, rel: &str, text: &str) {
    let p = repo.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn read(repo: &Path, rel: &str) -> String {
    std::fs::read_to_string(repo.join(rel)).unwrap()
}

fn commit(repo: &Path, msg: &str) {
    ok(repo, &["add", "-A"]);
    ok(repo, &["commit", "-q", "-m", msg]);
}

/// `main` (a.txt, b.txt) вибрана; `storage/X` відгалужена від першого коміту й додає `m.txt` (+ `extra`).
fn repo(name: &str, extra: &[(&str, &str)]) -> (TempDir, PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp =
        TempDir(std::env::temp_dir().join(format!("kit-gm-{name}-{}-{nanos}", std::process::id())));
    let r = tmp.0.join("repo");
    std::fs::create_dir_all(&r).unwrap();
    ok(&r, &["init", "-q", "-b", "main"]);
    ok(&r, &["config", "user.email", "a@b.c"]);
    ok(&r, &["config", "user.name", "n"]);
    write(&r, "a.txt", "a");
    commit(&r, "init");
    ok(&r, &["checkout", "-q", "-b", "storage/X"]);
    write(&r, "m.txt", "mirror");
    for (p, t) in extra {
        write(&r, p, t);
    }
    commit(&r, "mirror");
    ok(&r, &["checkout", "-q", "main"]);
    write(&r, "b.txt", "b");
    commit(&r, "main work");
    (tmp, r)
}

fn msg() -> &'static str {
    "verify: звірочний коміт"
}

#[test]
fn happy_path_in_place_updates_ref_and_working_copy_then_already() {
    let (_t, r) = repo("happy", &[]);
    let m = merge_branch_into(&r, "storage/X", "main", msg(), false).unwrap();
    assert_eq!((m.outcome, m.via), (Outcome::Merged, "in-place"));
    assert_eq!(ok(&r, &["rev-parse", "main"]), m.sha);
    assert_eq!(ok(&r, &["rev-parse", "HEAD"]), m.sha);
    assert_eq!(read(&r, "m.txt"), "mirror");
    assert_eq!(ok(&r, &["status", "--porcelain"]), "");
    let again = merge_branch_into(&r, "storage/X", "main", msg(), false).unwrap();
    assert_eq!((again.outcome, again.via), (Outcome::Already, "none"));
    assert_eq!(again.sha, m.sha);
}

#[test]
fn dirty_working_copy_stops_and_leaves_file_and_ref() {
    for (name, untracked) in [("dirty-tracked", false), ("dirty-untracked", true)] {
        let (_t, r) = repo(name, &[]);
        let before = ok(&r, &["rev-parse", "main"]);
        if untracked {
            write(&r, "mine.txt", "моє");
        } else {
            write(&r, "a.txt", "змінено");
        }
        let e = merge_branch_into(&r, "storage/X", "main", msg(), false).unwrap_err();
        assert!(e.contains("робоча копія не чиста"), "{name}: {e}");
        assert_eq!(ok(&r, &["rev-parse", "main"]), before, "{name}");
        assert_eq!(
            read(&r, if untracked { "mine.txt" } else { "a.txt" }),
            if untracked {
                "моє"
            } else {
                "змінено"
            }
        );
        assert!(!r.join("m.txt").exists(), "{name}");
    }
}

#[test]
fn ignored_untracked_file_that_the_merge_would_overwrite_stops() {
    let (_t, r) = repo("ignored", &[]);
    write(&r, ".gitignore", "m.txt\n");
    commit(&r, "ignore");
    write(&r, "m.txt", "чужий вміст");
    // status порожній — саме тому потрібна окрема перевірка.
    assert_eq!(ok(&r, &["status", "--porcelain"]), "");
    let before = ok(&r, &["rev-parse", "main"]);
    let e = merge_branch_into(&r, "storage/X", "main", msg(), false).unwrap_err();
    assert!(e.contains("перезаписало б ігноровані"), "{e}");
    assert_eq!(ok(&r, &["rev-parse", "main"]), before);
    assert_eq!(read(&r, "m.txt"), "чужий вміст");
}

#[test]
fn ignored_file_with_the_same_content_is_not_a_loss() {
    let (_t, r) = repo("ignored-same", &[]);
    write(&r, ".gitignore", "m.txt\n");
    commit(&r, "ignore");
    write(&r, "m.txt", "mirror");
    let m = merge_branch_into(&r, "storage/X", "main", msg(), false).unwrap();
    assert_eq!(m.outcome, Outcome::Merged);
    assert_eq!(read(&r, "m.txt"), "mirror");
}

#[test]
fn conflict_stops_without_moving_ref_or_leaving_merge_state() {
    let (_t, r) = repo("conflict", &[("a.txt", "дзеркало")]);
    write(&r, "a.txt", "main");
    commit(&r, "main changes a");
    let before = ok(&r, &["rev-parse", "main"]);
    let e = merge_branch_into(&r, "storage/X", "main", msg(), false).unwrap_err();
    assert!(e.contains("конфлікт"), "{e}");
    assert!(e.contains("a.txt"), "{e}");
    assert_eq!(ok(&r, &["rev-parse", "main"]), before);
    assert!(!r.join(".git/MERGE_HEAD").exists());
    assert_eq!(read(&r, "a.txt"), "main");
}

#[test]
fn branch_checked_out_in_another_worktree_stops() {
    let (t, r) = repo("worktree", &[]);
    ok(&r, &["checkout", "-q", "-b", "task"]);
    let wt = t.0.join("wt");
    ok(&r, &["worktree", "add", "-q", wt.to_str().unwrap(), "main"]);
    let before = ok(&r, &["rev-parse", "main"]);
    let e = merge_branch_into(&r, "storage/X", "main", msg(), false).unwrap_err();
    assert!(e.contains("в іншому worktree"), "{e}");
    assert_eq!(ok(&r, &["rev-parse", "main"]), before);
}

#[test]
fn from_a_task_branch_only_the_ref_moves() {
    let (_t, r) = repo("via-ref", &[]);
    ok(&r, &["checkout", "-q", "-b", "task"]);
    let task = ok(&r, &["rev-parse", "task"]);
    let m = merge_branch_into(&r, "storage/X", "main", msg(), false).unwrap();
    assert_eq!((m.outcome, m.via), (Outcome::Merged, "ref"));
    assert_eq!(ok(&r, &["rev-parse", "main"]), m.sha);
    assert_eq!(ok(&r, &["rev-parse", "task"]), task);
    assert!(!r.join("m.txt").exists());
}

#[test]
fn a_new_case_group_stops_and_changes_nothing() {
    let (_t, r) = repo("case", &[("foo.txt", "нижній")]);
    write(&r, "Foo.txt", "верхній");
    commit(&r, "main has Foo.txt");
    let before = ok(&r, &["rev-parse", "main"]);
    let e = merge_branch_into(&r, "storage/X", "main", msg(), false).unwrap_err();
    assert!(e.contains("різняться лише регістром"), "{e}");
    assert_eq!(ok(&r, &["rev-parse", "main"]), before);
    assert!(!r.join("m.txt").exists());
}

#[test]
fn mirror_target_and_missing_branch_are_refused() {
    let (_t, r) = repo("refuse", &[]);
    let e = merge_branch_into(&r, "main", "storage/X", msg(), false).unwrap_err();
    assert!(e.contains("дзеркало сховища"), "{e}");
    let e = merge_branch_into(&r, "storage/X", "nope", msg(), false).unwrap_err();
    assert!(e.contains("Гілки 'nope' немає"), "{e}");
}
