// `storage_branch::verify_version` на справжньому git (#240): версія й merge-base читаються за ПЕРЕДАНИМ sha, а не за
// іменем гілки. Це інваріант verify «-Ref читається в sha один раз»: коміт, що ліг у головну гілку між фіксацією sha
// і читанням версії, не мусить зсунути ні версію, ні merge-base. Чорною скринькою вікно між `rev-parse` і
// `merge-base` не відтворити (хука там немає), тож перевірка — на рівні функції.

use kit::git;
use kit::storage_branch::verify_version;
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

fn commit(repo: &Path, file: &str, version: u32) {
    std::fs::write(repo.join(file), format!("v{version}")).unwrap();
    ok(repo, &["add", "-A"]);
    let trailers = format!("Storage-Source: X\nStorage-Version: {version}");
    ok(repo, &["commit", "-q", "-m", "версія", "-m", &trailers]);
}

#[test]
fn verify_version_uses_pinned_sha() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp = TempDir(
        std::env::temp_dir().join(format!("kit-verify-core-{}-{nanos}", std::process::id())),
    );
    let repo = tmp.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    ok(&repo, &["init", "-q", "-b", "main"]);
    ok(&repo, &["config", "user.email", "a@b.c"]);
    ok(&repo, &["config", "user.name", "n"]);
    commit(&repo, "a.txt", 1);
    ok(&repo, &["branch", "storage/X"]);
    // Фіксація sha: головна гілка на версії 1.
    let pinned = ok(&repo, &["rev-parse", "main"]);

    // Після фіксації: нова версія 2 на дзеркалі й її злиття в main.
    ok(&repo, &["checkout", "-q", "storage/X"]);
    commit(&repo, "a.txt", 2);
    ok(&repo, &["checkout", "-q", "main"]);
    ok(&repo, &["merge", "-q", "--no-edit", "storage/X"]);

    // За sha — стан на момент фіксації: версія 1, merge-base — зафіксований коміт, версія 2 — «сховище попереду».
    let v = verify_version(&repo, &pinned, "storage/X").unwrap();
    assert_eq!((v.version, v.newer.clone()), (1, vec![2]));
    assert_eq!(v.commit, pinned);

    // Контроль, що перевірка вміє впасти: за ІМЕНЕМ main merge-base — нова версія 2, нових версій немає.
    let by_name = verify_version(&repo, "main", "storage/X").unwrap();
    assert_eq!((by_name.version, by_name.newer.len()), (2, 0));
}

#[test]
fn verify_version_stops_with_the_documented_texts() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp = TempDir(
        std::env::temp_dir().join(format!("kit-verify-core2-{}-{nanos}", std::process::id())),
    );
    let repo = tmp.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    ok(&repo, &["init", "-q", "-b", "main"]);
    ok(&repo, &["config", "user.email", "a@b.c"]);
    ok(&repo, &["config", "user.name", "n"]);
    std::fs::write(repo.join("a.txt"), "x").unwrap();
    ok(&repo, &["add", "-A"]);
    ok(&repo, &["commit", "-q", "-m", "без трейлера"]);
    let sha = ok(&repo, &["rev-parse", "main"]);

    let e = verify_version(&repo, &sha, "storage/X").unwrap_err();
    assert!(e.starts_with("Гілки storage/X ще немає"), "{e}");
    ok(&repo, &["branch", "storage/X"]);
    let e = verify_version(&repo, &sha, "storage/X").unwrap_err();
    assert!(e.contains("не має трейлера Storage-Version"), "{e}");
}

/// Той самий інваріант на шарі, який кличе команда: `version_for` читає версію за sha, а ім'я `-Ref` бере лише в текст.
/// Мутація «передати ім'я замість sha» дає версію 2 і валить тест.
#[test]
fn version_for_reads_the_pinned_sha_not_the_moved_name() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp = TempDir(
        std::env::temp_dir().join(format!("kit-verify-core3-{}-{nanos}", std::process::id())),
    );
    let repo = tmp.0.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    ok(&repo, &["init", "-q", "-b", "main"]);
    ok(&repo, &["config", "user.email", "a@b.c"]);
    ok(&repo, &["config", "user.name", "n"]);
    commit(&repo, "a.txt", 1);
    ok(&repo, &["branch", "storage/X"]);
    let pinned = ok(&repo, &["rev-parse", "main"]);
    ok(&repo, &["checkout", "-q", "storage/X"]);
    commit(&repo, "a.txt", 2);
    ok(&repo, &["checkout", "-q", "main"]);
    ok(&repo, &["merge", "-q", "--no-edit", "storage/X"]);
    assert_ne!(ok(&repo, &["rev-parse", "main"]), pinned);

    let v = kit::verify::version_for(&repo, "main", &pinned, "storage/X").unwrap();
    assert_eq!((v.version, v.newer), (1, vec![2]));
    assert_eq!(v.commit, pinned);
}
