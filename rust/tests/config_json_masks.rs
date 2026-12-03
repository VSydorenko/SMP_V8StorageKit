// Форма JSON результату префлайту (`config::preflight::report_json`) і маска секретів у ньому: пароль у JSON — лише
// ознака «задано»; будь-який вивід шляху сховища йде через маску userinfo. Колишні перевірки прихованої підкоманди
// `config-preflight` перенесено на API крейта (#137). Контроль, що вміє впасти, — у config_markers.rs.

use kit::config::{Mode, preflight};
use std::path::PathBuf;

fn repo(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("kit-cfgjson-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join(".git")).unwrap();
    std::fs::create_dir_all(d.join("ws")).unwrap();
    std::fs::write(
        d.join("v8storagekit.yaml"),
        "version: 1\nproduct: P\nworkspaces:\n  - path: ws\n    sources:\n      cf: { truth: storage, storage: { path: 'C:\\st' } }\n",
    )
    .unwrap();
    std::fs::write(
        d.join("ws").join("v8project.yaml"),
        "providers: { push: designer, pull: designer, download: designer }\nsource-set:\n  - { name: cf, type: CONFIGURATION, path: cf }\n",
    )
    .unwrap();
    d
}

fn report(d: &std::path::Path, truth: &[&str]) -> (String, serde_json::Value) {
    let truth: Vec<String> = truth.iter().map(|s| s.to_string()).collect();
    let v = preflight::report_json(d, Mode::Lenient, None, None, &truth);
    (v.to_string(), v)
}

#[test]
fn stop_is_json_for_missing_root() {
    let missing = std::env::temp_dir().join(format!("kit-cfgjson-none-{}", std::process::id()));
    let v = preflight::report_json(&missing, Mode::Strict, None, None, &[]);
    assert!(
        v["stop"]["check"].is_null() && v["stop"]["message"].as_str().unwrap().contains("не існує")
    );
}

#[test]
fn json_shape_and_secrets_mask() {
    let d = repo("mask");
    let marker = "МАРКЕР-пароль-9";
    std::fs::write(
        d.join("v8storagekit.local.yaml"),
        format!("storages:\n  cf: {{ password: {marker} }}\n"),
    )
    .unwrap();
    std::fs::write(
        d.join("ws").join("v8project.local.yaml"),
        format!("infobases:\n  origin:\n    connection: 'File=build/ib'\n    password: {marker}\n    dbms: {{ password: {marker} }}\n"),
    )
    .unwrap();
    let (text, v) = report(&d, &["storage", "git"]);
    assert!(!text.contains(marker), "{text}");
    assert!(v["stop"].is_null() && v["context"]["ok"] == true, "{text}");
    assert_eq!(v["selected"][0]["storagePasswordSet"], true);
    let base = &v["context"]["workspaces"][0]["agentBase"]["base"];
    assert_eq!(
        (&base["passwordSet"], &base["dbmsSet"]),
        (&true.into(), &true.into())
    );
    assert!(base.get("password").is_none() && base["connection"]["parses"] == true);
    // Значення truth поза словником нічого не вибирає.
    let (_, v) = report(&d, &["bogus"]);
    assert_eq!(v["selected"].as_array().unwrap().len(), 0);
}

// Інваріант: будь-який вивід шляху сховища йде через маску userinfo. Маркер у паролі адреси не потрапляє в JSON;
// позитивний двійник — `***@host` у ньому є (шлях дійшов до друку).
#[test]
fn storage_path_userinfo_is_masked() {
    let d = repo("userinfo");
    let (m1, m2) = ("МАРКЕР-адреса-1", "МАРКЕР-накладка-2");
    std::fs::write(
        d.join("v8storagekit.yaml"),
        format!("version: 1\nproduct: P\nworkspaces:\n  - path: ws\n    sources:\n      cf: {{ truth: storage, storage: {{ path: 'tcp://user:{m1}@host/x' }} }}\n"),
    )
    .unwrap();
    let (text, _) = report(&d, &["storage"]);
    assert!(!text.contains(m1), "{text}");
    assert!(text.contains("tcp://***@host/x"), "{text}");

    // Шлях із накладки — теж через маску (і в `selected`, і в самій накладці).
    std::fs::write(
        d.join("v8storagekit.local.yaml"),
        format!("storages:\n  cf: {{ path: 'http://u:{m2}@srv/r' }}\n"),
    )
    .unwrap();
    let (text, _) = report(&d, &["storage"]);
    assert!(!text.contains(m1) && !text.contains(m2), "{text}");
    assert!(text.matches("http://***@srv/r").count() >= 2, "{text}");
}
