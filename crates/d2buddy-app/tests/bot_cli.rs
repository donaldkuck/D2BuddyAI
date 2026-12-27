use std::fs;
use std::process::Command;

#[test]
fn install_creates_gsi_subdirectory_in_the_library_with_dota() {
    let home = std::env::temp_dir().join(format!("d2buddy-install-{}", std::process::id()));
    fs::create_dir(&home).unwrap();
    let steam = home.join("Steam");
    let library = home.join("Library Two");
    let cfg = library.join("steamapps/common/dota 2 beta/game/dota/cfg");
    fs::create_dir_all(&cfg).unwrap();
    fs::create_dir_all(steam.join("steamapps")).unwrap();
    fs::write(
        steam.join("steamapps/libraryfolders.vdf"),
        format!(r#""libraryfolders" {{ "1" {{ "path" {:?} }} }}"#, library),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_d2buddy-ai"))
        .current_dir(&home)
        .env("HOME", &home)
        .env("STEAM_PATH", &steam)
        .env_remove("ProgramFiles(x86)")
        .env_remove("ProgramFiles")
        .args(["--install-gsi-cfg", "--port", "31057"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let name = "gamestate_integration_d2buddy.cfg";
    assert!(!cfg.join(name).exists());
    let file = cfg.join("gamestate_integration").join(name);
    assert_eq!(
        fs::read_to_string(file).unwrap(),
        d2buddy_gsi::cfg_content(31057)
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn install_finds_manifest_install_dir_even_without_existing_cfg_folder() {
    let home = std::env::temp_dir().join(format!("d2buddy-manifest-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir(&home).unwrap();
    let steam = home.join("Steam");
    let library = home.join("DotaLibrary");
    fs::create_dir_all(steam.join("steamapps")).unwrap();
    fs::create_dir_all(library.join("steamapps/common/Custom Dota/game/dota")).unwrap();
    fs::write(
        steam.join("steamapps/libraryfolders.vdf"),
        format!(r#""libraryfolders" {{ "1" {{ "path" {:?} }} }}"#, library),
    )
    .unwrap();
    fs::write(
        library.join("steamapps/appmanifest_570.acf"),
        "\"AppState\" { \"appid\" \"570\" \"installdir\" \"Custom Dota\" }",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_d2buddy-ai"))
        .current_dir(&home)
        .env("HOME", &home)
        .env("STEAM_PATH", &steam)
        .env_remove("ProgramFiles(x86)")
        .env_remove("ProgramFiles")
        .args(["--install-gsi-cfg", "--port", "31058"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let file = library
        .join("steamapps/common/Custom Dota/game/dota/cfg/gamestate_integration")
        .join("gamestate_integration_d2buddy.cfg");
    assert!(file.is_file(), "missing {}", file.display());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn replay_requires_listener_and_separate_output() {
    for args in [
        vec!["--voice-input", "question.wav"],
        vec![
            "--voice-listen",
            "--voice-input",
            "question.wav",
            "--output-wav",
            "question.wav",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_d2buddy-ai"))
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            err.contains("--voice-listen") || err.contains("同一路径"),
            "{err}"
        );
    }
}

#[test]
fn replay_gsi_uses_ordered_frames_and_reports_bad_line() {
    let path = std::env::temp_dir().join(format!("d2buddy-{}.gsi.jsonl", std::process::id()));
    let payload: serde_json::Value = serde_json::from_str(include_str!(
        "../../d2buddy-gsi/tests/fixtures/bot_pregame.json"
    ))
    .unwrap();
    let frame = |ms: u64| serde_json::json!({"ms": ms, "payload": payload}).to_string();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_d2buddy-ai"));
    cmd.current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .arg("--gsi-replay")
        .arg(&path);
    fs::write(&path, format!("{}\n{}", frame(2), frame(4))).unwrap();
    let ok = cmd.output().unwrap();
    fs::write(&path, format!("{}\n{}", frame(2), frame(1))).unwrap();
    let bad = cmd.output().unwrap();
    fs::remove_file(path).unwrap();
    assert!(ok.status.success(), "{ok:?}");
    assert!(String::from_utf8_lossy(&ok.stdout).contains("2 帧"));
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("第 2 行"));
}
