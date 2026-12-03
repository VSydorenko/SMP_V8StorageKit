// Зразки з templates/ (`v8storagekit.yaml.example`, `v8storagekit.local.yaml.example`), які плагін роздає
// репозиторіям-споживачам, проходять власну схему: читач крейта розбирає їх без помилки.

use kit::config::manifest::{ProductKind, read_manifest};
use kit::config::overlay::read_overlay;
use std::path::PathBuf;

fn template(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("templates")
        .join(name)
}

#[test]
fn manifest_example_is_read_without_stop() {
    let m = read_manifest(&template("v8storagekit.yaml.example"), false).unwrap();
    assert_eq!(m.kind, ProductKind::Product);
    assert!(m.workspaces.len() >= 2);
}

#[test]
fn overlay_example_is_read_without_stop() {
    let o = read_overlay(&template("v8storagekit.local.yaml.example")).unwrap();
    assert!(!o.infobases.is_empty());
}
