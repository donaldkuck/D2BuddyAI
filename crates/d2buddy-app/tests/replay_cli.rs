use std::process::Command;

fn app() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_d2buddy-ai"));
    cmd.current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    cmd
}

#[test]
fn study_lanes_without_a_file_never_enters_live_mode() {
    let out = app().arg("--study-lanes").output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--study-lanes 需要与 --replay"));
}

#[test]
fn replay_cannot_start_a_listener_or_install() {
    for mode in [
        "--voice-listen",
        "--install-gsi-cfg",
        "--vision-test",
        "--demo",
    ] {
        let out = app().args(["--replay", "fake.dem", mode]).output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("--replay 只能单独运行"));
    }
}

#[cfg(not(feature = "replay"))]
#[test]
fn missing_replay_feature_is_actionable() {
    let out = app().args(["--replay", "fake.dem"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--features replay"));
}

#[cfg(feature = "replay")]
#[test]
fn latest_checks_the_steam_library_and_rejects_bad_headers() {
    use std::fs;
    let home = std::env::temp_dir().join(format!("d2buddy-replay-{}", std::process::id()));
    fs::create_dir(&home).unwrap();
    let game = home.join("steamapps/common/dota 2 beta/game/dota");
    fs::create_dir_all(game.join("cfg")).unwrap();
    fs::create_dir_all(game.join("replays")).unwrap();
    let mut cmd = app();
    cmd.env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("STEAM_PATH", &home)
        .env_remove("ProgramFiles(x86)")
        .env_remove("ProgramFiles")
        .args(["--replay", "latest"]);
    fs::write(game.join("replays/ignore.dem.bz2"), b"compressed").unwrap();
    let missing = cmd.output().unwrap();
    fs::write(game.join("replays/match.DEM"), b"bad demo").unwrap();
    let invalid = cmd.output().unwrap();
    fs::remove_dir_all(home).unwrap();
    assert!(
        !missing.status.success()
            && String::from_utf8_lossy(&missing.stderr).contains("没有 .dem 录像")
    );
    assert!(
        !invalid.status.success()
            && String::from_utf8_lossy(&invalid.stderr).contains("需要解压后的")
    );
}

// OpenDota 解析的团战区间仅在子进程结束后核对，不参与提醒选择。
#[cfg(feature = "replay")]
#[test]
#[ignore = "requires four public Valve .dem files under target/coach-replays"]
fn compare_offline_matches() {
    let mut initial = (0, 0);
    for (id, fights) in [
        (
            "9141497146",
            &[
                (428, 466),
                (626, 680),
                (748, 792),
                (955, 989),
                (1153, 1188),
                (1173, 1215),
                (1419, 1457),
                (1952, 1989),
                (2320, 2373),
                (2767, 2812),
                (3603, 3653),
            ][..],
        ),
        ("9151480263", &[(651, 690), (737, 777), (1183, 1218)][..]),
        (
            "9153289722",
            &[
                (-8, 29),
                (260, 304),
                (451, 487),
                (783, 827),
                (965, 1011),
                (1489, 1553),
                (1656, 1711),
                (1823, 1863),
                (2078, 2136),
            ][..],
        ),
        (
            "9153234821",
            &[
                (492, 527),
                (522, 553),
                (821, 877),
                (871, 910),
                (1209, 1257),
                (1538, 1584),
                (1645, 1694),
                (2013, 2065),
                (2114, 2172),
                (2279, 2322),
                (2419, 2458),
                (2521, 2561),
                (2827, 2861),
                (3080, 3116),
                (3250, 3293),
            ][..],
        ),
    ] {
        let out = app()
            .arg("--replay")
            .arg(format!("target/coach-replays/{id}.dem"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let log = String::from_utf8(out.stdout).unwrap();
        assert!(log.contains("英雄视角 10，样本"));
        let used = log
            .lines()
            .find_map(|l| l.strip_prefix("交战案例采用 "))
            .and_then(|s| s.split_once('，'))
            .and_then(|(n, _)| n.parse::<usize>().ok())
            .expect("缺少交战案例汇总");
        assert_eq!(log.matches("〔交战案例，").count(), used);
        assert!(log.contains("〔装备计划〕"), "{id} 未读到装备计划");
        if id == "9153234821" {
            assert!(log.lines().any(|line| line.starts_with("[12:")
                && line.contains("antimage 〔装备计划〕")
                && line.contains("狂战斧")
                && line.contains("安全线")));
            assert!(log.contains("本人和队友、兵线同到"));
        }
        if id == "9141497146" {
            assert!(!log.contains("[19:43] pangolier 〔交战后〕"));
        }
        let mut n = 0;
        let mut hits = 0;
        let mut interior = 0;
        for line in log.lines().filter(|l| l.contains("〔交战后〕")) {
            let start = line.strip_prefix('[').unwrap().split_once(']').unwrap().0;
            let (m, s) = start.split_once(':').unwrap();
            let t = m.parse::<i32>().unwrap() * 60 + s.parse::<i32>().unwrap();
            n += 1;
            if fights.iter().any(|&(a, b)| a <= t && t <= b) {
                hits += 1;
            }
            // 整秒取整可能落在标注边界。相邻区间有重叠时，只要位于任一区间内部就计入。
            if fights.iter().any(|&(a, b)| a < t && t < b) {
                interior += 1;
            }
        }
        assert!(n > 0);
        println!(
            "{id} 与团战区间重叠 {hits}/{n}，其中仅落在边界 {}",
            hits - interior
        );
        for line in log.lines().filter(|l| {
            [
                "交战后提醒",
                "交战案例采用",
                "推进建议",
                "英雄视角",
                "装备计划 ",
                "主装备栏或背包",
            ]
            .iter()
            .any(|prefix| l.starts_with(prefix))
        }) {
            println!("{line}");
        }
        if matches!(id, "9141497146" | "9151480263") {
            initial.0 += n;
            initial.1 += hits;
        }
    }
    // 只对有旧版本基线的最初两场比较。关闭提醒不能通过测试。
    let (total, overlap) = initial;
    assert!(
        total >= 60 && overlap * 78 < total * 28,
        "{overlap}/{total}"
    );
}
