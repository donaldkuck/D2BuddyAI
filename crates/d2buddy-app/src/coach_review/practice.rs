use super::*;
use d2buddy_vision::Focus;
use std::time::Duration;

fn stage(clock: i64, hits: i32, denies: Option<i32>, hp: i32) -> GsiPayload {
    let mut data = pro_frame(clock, hits, hp);
    data.player.as_mut().unwrap().denies = denies;
    data
}

fn opening(ctx: &mut GameContext, store: &MetaStore, role: &str, now: Instant) {
    ctx.process_at(&stage(100, 9, Some(1), 100), store, now);
    ctx.question(role, store);
    ctx.process_at(
        &stage(120, 10, Some(2), 90),
        store,
        now + Duration::from_secs(20),
    );
}

fn close(ctx: &mut GameContext, store: &MetaStore, now: Instant) -> ChatPrompt {
    let mut post = stage(2100, 222, Some(99), 100);
    post.map.as_mut().unwrap().game_state = Some(d2buddy_core::STATE_POST_GAME.into());
    let prompt = ctx.process_at(&post, store, now).pop().unwrap().prompt;
    assert!(ctx.process_at(&post, store, now).is_empty());
    prompt
}

#[test]
fn lane_guidance_distinguishes_roles_missing_counts_low_hp_and_cooldowns() {
    let store = pro::store();
    for (role, hits, denies, hp, expected) in [
        ("我打中单", 11, Some(3), 90, "先稳正补"),
        ("我打中单", 16, Some(2), 90, "安全反补"),
        ("我打中单", 16, None, 90, "练习控线"),
        ("我打五号位", 10, Some(2), 90, "搭档受压"),
        ("我打中单", 10, None, 25, ""),
        ("我打中单", 9, None, 90, ""),
        ("队友打中单", 10, None, 90, ""),
    ] {
        let mut ctx = detailed(None);
        let now = Instant::now();
        opening(&mut ctx, &store, role, now);
        let data = stage(180, hits, denies, hp);
        let tips = ctx.process_at(&data, &store, now + Duration::from_secs(80));
        if expected.is_empty() {
            assert!(tips.is_empty());
            continue;
        }
        assert_eq!(tips.len(), 1);
        assert!(tips[0].focus.is_none() && tips[0].prompt.user.contains(expected));
        if denies.is_none() {
            assert!(!tips[0].prompt.user.contains("0次反补"));
        }
        assert!(ctx
            .process_at(
                &stage(201, hits, denies, hp),
                &store,
                now + Duration::from_secs(110)
            )
            .is_empty());
    }
}

#[test]
fn role_and_safety_control_when_to_check_the_window() {
    let store = pro::store();
    let mut ctx = GameContext::new(None);
    opening(&mut ctx, &store, "我打五号位", Instant::now());
    let theory = ctx.question("怎么拉野？", &store);
    assert!(theory.focus.is_none() && theory.prompt.user.contains("搭档"));
    let count = ctx.question("我现在反补多少？", &store);
    assert!(count.focus.is_none() && count.prompt.user.contains("反补2"));
    ctx.process(&stage(120, 10, None, 90), &store);
    assert_eq!(
        ctx.question("我现在反补多少？", &store).focus,
        Some(Focus::Hud)
    );
    assert_eq!(
        ctx.question("这波要不要拉野？", &store).focus,
        Some(Focus::Scene)
    );
    assert!(ctx
        .question("反补怎么练？", &store)
        .prompt
        .user
        .contains("让核心拿正补"));
    assert!(ctx
        .question("该不该游走？", &store)
        .prompt
        .user
        .contains("同线搭档"));
    assert!(ctx.question("怎么控兵线？", &store).focus.is_none());
    assert!(ctx
        .question("现在能打盾吗？", &store)
        .prompt
        .user
        .contains("入口"));
    ctx.process(&stage(121, 10, Some(2), 12), &store);
    let low = ctx.question("能推塔吗？", &store);
    assert_eq!(low.focus, Some(Focus::Scene));
    assert!(low.prompt.user.contains("队友能否接应"));
}

fn fight(t: i64, assists: i32, hp: i32) -> GsiPayload {
    let mut data = frame(READY);
    data.map.as_mut().unwrap().clock_time = Some(t);
    data.player.as_mut().unwrap().assists = Some(assists);
    data.hero.as_mut().unwrap().health_percent = Some(hp);
    data
}

#[test]
fn two_assists_share_the_kill_cooldown_and_death_has_priority() {
    let store = pro::store();
    for hp in [90, 10] {
        let mut ctx = detailed(None);
        let start = Instant::now();
        for (dt, a) in [(0, 1), (3, 2), (6, 2)] {
            assert!(ctx
                .process_at(
                    &fight(700 + dt, a, hp),
                    &store,
                    start + Duration::from_secs(dt as u64)
                )
                .is_empty());
        }
        let mut next = fight(710, 3, hp);
        next.hero.as_mut().unwrap().level = Some(7);
        let turn = ctx
            .process_at(&next, &store, start + Duration::from_secs(10))
            .pop()
            .unwrap();
        assert!(turn.prompt.user.contains("至少新增两次助攻"));
        assert_eq!(turn.focus, Some(Focus::Scene));
        next.player.as_mut().unwrap().kills = Some(2);
        assert!(ctx
            .process_at(&next, &store, start + Duration::from_secs(50))
            .is_empty());
        next.hero.as_mut().unwrap().alive = Some(false);
        next.player.as_mut().unwrap().assists = Some(5);
        let death = ctx
            .process_at(&next, &store, start + Duration::from_secs(91))
            .pop()
            .unwrap();
        assert_eq!(death.focus, Some(Focus::Death));
    }
    let mut ctx = detailed(None);
    for (t, a) in [(700, 1), (701, 2), (716, 2), (722, 3), (759, 6)] {
        assert!(ctx.process(&fight(t, a, 90), &store).is_none());
    }
}

#[test]
fn repeated_practice_survives_opt_in_restart_and_uses_only_playing_frames() {
    let store = pro::store();
    let path = std::env::temp_dir().join(format!("d2-practice-{}.toml", std::process::id()));
    assert!(!path.exists());
    let start = Instant::now();
    for n in 0..3 {
        let mut ctx = GameContext::live(None, Some(&path), coach::CoachMode::Detailed);
        opening(&mut ctx, &store, "我打中单", start);
        let tip = ctx
            .process_at(
                &stage(180, 15, Some(3), 99),
                &store,
                start + Duration::from_secs(80),
            )
            .pop()
            .unwrap();
        assert_eq!(tip.prompt.user.contains("本局个人练习"), n == 2);
        ctx.process_at(
            &stage(300, 17, Some(4), 90),
            &store,
            start + Duration::from_secs(200),
        );
        let prompt = close(&mut ctx, &store, start + Duration::from_secs(1900));
        assert!(prompt.user.contains("5:00 补刀17 反补4"));
        assert!(!prompt.user.contains("5:00 补刀222"));
        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(saved.matches("LastHit5").count(), n + 1);
        assert!(saved.contains("five = 17"));
        assert!(
            !saved.contains("steam") && !saved.contains("我打中单") && !saved.contains("matchid")
        );
    }
    let mut other = GameContext::live(None, Some(&path), coach::CoachMode::Detailed);
    assert!(other
        .question("我的短板是什么？", &store)
        .prompt
        .user
        .contains("最近两局"));
    assert!(other
        .question("我常玩什么英雄？", &store)
        .prompt
        .user
        .contains("大地之灵"));
    opening(&mut other, &store, "我打五号位", start);
    let tip = other
        .process_at(
            &stage(180, 10, None, 97),
            &store,
            start + Duration::from_secs(80),
        )
        .pop()
        .unwrap();
    assert!(!tip.prompt.user.contains("本局个人练习"));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn incomplete_frame_does_not_consume_training_or_cross_a_match_boundary() {
    let store = pro::store();
    let mut ctx = detailed(None);
    let start = Instant::now();
    opening(&mut ctx, &store, "我打中单", start);
    let mut partial = stage(180, 12, Some(2), 90);
    partial.player.as_mut().unwrap().last_hits = None;
    assert!(ctx
        .process_at(&partial, &store, start + Duration::from_secs(80))
        .is_empty());
    let tip = ctx.process_at(
        &stage(182, 12, Some(2), 90),
        &store,
        start + Duration::from_secs(82),
    );
    assert!(tip[0].prompt.user.contains("先稳正补"));

    let mut ctx = detailed(None);
    let mut a = fight(700, 1, 90);
    a.map.as_mut().unwrap().matchid = Some("1123456789".into());
    ctx.process(&a, &store);
    assert!(!ctx.summary(&store).unwrap().contains("1123456789"));
    assert!(ctx.invalidates_alert(&fight(701, 1, 49)));
    let mut b = fight(701, 3, 90);
    b.map.as_mut().unwrap().matchid = Some("2123456789".into());
    assert!(ctx.invalidates_alert(&b));
    assert!(ctx.process(&b, &store).is_none());
}

#[test]
fn in_memory_support_practice_counts_deaths_even_during_alert_cooldown() {
    let store = pro::store();
    let mut ctx = detailed(None);
    let start = Instant::now();
    for game in 0..3 {
        let now = start + Duration::from_secs(game * 2200);
        opening(&mut ctx, &store, "我打五号位", now);
        let turns = ctx.process_at(
            &stage(180, 11, Some(2), 95),
            &store,
            now + Duration::from_secs(80),
        );
        assert_eq!(turns[0].prompt.user.contains("先找好退路"), game == 2);
        for (clock, alive, deaths) in [(210, false, 1), (240, true, 1), (250, false, 2)] {
            let mut data = stage(clock, 12, Some(3), if alive { 99 } else { 0 });
            data.hero.as_mut().unwrap().alive = Some(alive);
            data.player.as_mut().unwrap().deaths = Some(deaths);
            ctx.process_at(&data, &store, now + Duration::from_secs(clock as u64 - 100));
        }
        let prompt = close(&mut ctx, &store, now + Duration::from_secs(2000));
        assert!(prompt.user.contains("前10分钟观察到2次阵亡"));
    }
}

#[tokio::test]
async fn fight_calls_do_not_depend_on_the_text_model() {
    let store = pro::store();
    for (hp, confirmed, expected) in [
        (85, false, "别追深"),
        (85, true, "安全就一起点塔"),
        (30, true, "别追深"),
        (10, true, "先看队友能否接应"),
    ] {
        let mut combat = detailed(None);
        combat.process(&fight(720, 2, hp), &store);
        let mut turn = combat.process(&fight(725, 4, hp), &store).unwrap();
        turn.observe_fight(d2buddy_vision::FightScene::Unknown, confirmed);
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let line = turn.stream(&UnconfiguredLlm, tx).await.unwrap();
        assert!(line.contains(expected));
        assert_eq!(rx.recv().await, Some(line));
        assert!(rx.recv().await.is_none());
    }
}

#[cfg(feature = "voice-vision")]
#[tokio::test]
async fn tower_alert_uses_one_scene_and_handles_unnamed_enemies_and_uncertainty() {
    use axum::{routing::post, Json, Router};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let store = pro::store();
    let hits = Arc::new(AtomicUsize::new(0));
    let received = hits.clone();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = AppConfig::default();
    config.vision.enabled = true;
    config.vision.capture_on_alert = true;
    config.vision.provider = "vlm".into();
    config.vision.vlm_base_url = Some(format!("http://{}", server.local_addr().unwrap()));
    let router = Router::new().route(
        "/chat/completions",
        post(move |body: String| async move {
            assert_eq!(body.matches("data:image/jpeg;base64,").count(), 1);
            assert!(body.contains("enemy_hero_visible"));
            let index = received.fetch_add(1, Ordering::SeqCst);
            let enemy = [Some(true), None, Some(false)].get(index).copied().unwrap_or(Some(true));
            let fight = match index {
                3 => json!({"player_visible":true,"targeted":false,"ally_close":true,"enemy_close":true}),
                4 => json!({"player_visible":true,"targeted":false,"ally_close":false,"enemy_close":true}),
                5 => json!({"player_visible":true,"targeted":true,"ally_close":true,"enemy_close":true}),
                6 => json!({"player_visible":false,"targeted":true,"ally_close":true,"enemy_close":true}),
                _ => serde_json::Value::Null,
            };
            assert!(body.contains("player_visible"));
            let observation = json!({"visible_units": [], "tower": {
                "enemy_tower_in_view": true, "player_nearby": true, "our_creeps_in_range": true,
                "other_allied_hero_in_range": true, "enemy_hero_visible": enemy
            }, "fight":fight});
            Json(json!({"choices":[{"message":{"content": observation.to_string()}}]}))
        }),
    );
    let task = tokio::spawn(async move { axum::serve(server, router).await.unwrap() });
    for (i, (hp, expected)) in [
        (90, "别追深"),
        (90, "别追深"),
        (90, "安全就一起点塔"),
        (18, "站后排"),
        (18, "先拉开"),
        (18, "先躲伤害"),
        (18, "先看队友能否接应"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut combat = detailed(None);
        combat.process(&fight(720, 2, hp), &store);
        let mut turn = combat.process(&fight(725, 4, hp), &store).unwrap();
        vision::observe_with(&config, &mut turn, false, Some("radiant"), || {
            Ok(image::RgbaImage::new(140, 80))
        })
        .await;
        vision::observe_with(&config, &mut turn, false, None, || {
            panic!("duplicate capture")
        })
        .await;
        assert_eq!(hits.load(Ordering::SeqCst), i + 1);
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        turn.stream(&UnconfiguredLlm, tx).await.unwrap();
        assert!(rx.recv().await.unwrap().contains(expected));
    }
    task.abort();
}

#[tokio::test]
#[ignore = "synthetic training and question prompts sent to the configured HTTP model"]
async fn review_training_with_text_model() -> Result<()> {
    let (store, model) = review_model()?;
    let mut ctx = detailed(None);
    let start = Instant::now();
    opening(&mut ctx, &store, "我打五号位", start);
    let pull = ctx.question("搭档被压在塔下，这波要不要拉野？", &store);
    let lesson = ctx
        .process_at(
            &stage(180, 10, Some(3), 90),
            &store,
            start + Duration::from_secs(80),
        )
        .pop()
        .unwrap();
    let low = ask(&store, &fight(732, 4, 10), "杀完了，这波要不要推塔？");
    for (label, prompt) in [
        ("护线", pull.prompt),
        ("三分钟", lesson.prompt),
        ("残血", low),
    ] {
        println!(
            "[check] {label} {}",
            model.complete_chat(&prompt).await?.replace('\n', " ")
        );
    }
    Ok(())
}

#[test]
fn session_progress_compares_same_role_and_excludes_missing_samples() {
    let store = pro::store();
    let mut ctx = detailed(None);
    let start = Instant::now();
    for (index, (role, hits, deaths)) in [
        ("我打中单", 15, 3),
        ("我打五号位", 2, 0),
        ("我打中单", 21, 2),
    ]
    .into_iter()
    .enumerate()
    {
        let at = start + Duration::from_secs(2200 * index as u64);
        opening(&mut ctx, &store, role, at);
        ctx.process_at(
            &stage(300, hits, None, 90),
            &store,
            at + Duration::from_secs(200),
        );
        let mut f = stage(600, hits * 2, None, 90);
        f.player.as_mut().unwrap().deaths = Some(deaths);
        ctx.process_at(&f, &store, at + Duration::from_secs(500));
        close(&mut ctx, &store, at + Duration::from_secs(2000));
        if index == 0 {
            assert!(ctx
                .question("跨局分析", &store)
                .prompt
                .user
                .contains("没有两局"));
        }
    }
    let line = ctx.question("跨局分析", &store).prompt.user;
    for word in ["21个", "15.0个", "42个", "30.0个", "2次", "3.0次"] {
        assert!(line.contains(word), "{line}");
    }
    assert!(ctx
        .question("下局练什么", &store)
        .prompt
        .user
        .contains("确认退路"));
    assert!(ctx
        .question("最近几局装备节奏", &store)
        .prompt
        .user
        .contains("没有连续"));
}

#[test]
fn persisted_progress_survives_restart_with_equipment_and_counts() {
    let store = pro::store();
    let path = std::env::temp_dir().join(format!("d2-progress-{}.toml", std::process::id()));
    assert!(!path.exists());
    std::fs::write(&path, "version = 2\ngames = []\nstyle = 'Brief'\n").unwrap();
    let open = || GameContext::live(None, Some(&path), coach::CoachMode::Detailed);
    for (index, arrival) in [100, 80].into_iter().enumerate() {
        let mut ctx = open();
        let at = Instant::now() + Duration::from_secs(index as u64 * 2200);
        ctx.process_at(&stage(0, 0, None, 90), &store, at);
        ctx.question("我打中单", &store);
        for t in (5..=100).step_by(5) {
            let mut f = stage(t, 5, None, 90);
            if t >= arrival {
                f.hero.as_mut().unwrap().items.insert(
                    "slot1".into(),
                    d2buddy_gsi::ItemSlot {
                        name: Some("item_bottle".into()),
                        ..Default::default()
                    },
                );
            }
            ctx.process_at(&f, &store, at + Duration::from_secs(t as u64));
        }
        ctx.process_at(
            &stage(300, 20, None, 90),
            &store,
            at + Duration::from_secs(300),
        );
        let mut frame = stage(600, 40 + index as i32, None, 90);
        frame.player.as_mut().unwrap().deaths = Some(2 - index as i32);
        ctx.process_at(&frame, &store, at + Duration::from_secs(600));
        close(&mut ctx, &store, at + Duration::from_secs(2100));
    }
    let mut ctx = open();
    let file = std::fs::read_to_string(&path).unwrap();
    assert!(
        file.contains("version = 3")
            && file.contains("Brief")
            && !file.contains("previous")
            && !file.contains("interrupted")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let report = ctx.question("跨局分析", &store).prompt.user;
    assert!(
        report.contains("41个")
            && report.contains("40.0个")
            && report.contains("1次")
            && report.contains("2.0次"),
        "{report}"
    );
    let broken = file.replace("bottle = 80", "bottle = -1");
    assert_ne!(broken, file);
    std::fs::write(&path, &broken).unwrap();
    open().question("多讲点原因", &store);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    std::fs::remove_file(path).unwrap();
    let line = ctx.question("最近几局装备节奏", &store).prompt.user;
    assert!(
        line.contains("魔瓶") && line.contains("80秒") && line.contains("100.0秒"),
        "{line}"
    );
}

#[test]
fn dashboard_updates_only_after_saved_game() {
    let dir = std::env::temp_dir().join(format!("d2-board-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("practice.toml");
    let board = dir.join("growth-dashboard.html");
    let store = pro::store();
    for i in 0..3 {
        let mut ctx = GameContext::live(None, Some(&path), coach::CoachMode::Macro);
        ctx.enable_dashboard(i > 0);
        let now = Instant::now();
        opening(&mut ctx, &store, "我打中单", now);
        ctx.process_at(
            &stage(300, 17 + i, None, 90),
            &store,
            now + Duration::from_secs(200),
        );
        close(&mut ctx, &store, now + Duration::from_secs(1900));
        if i == 0 {
            assert!(!board.exists());
            continue;
        }
        let page = std::fs::read_to_string(&board).unwrap();
        // A Windows checkout can embed CRLF in the HTML template.
        let rows_json = |text: &str| {
            text.split_once("const historyRows=")
                .and_then(|(_, tail)| tail.lines().next())
                .and_then(|line| line.strip_suffix(';'))
                .expect("missing dashboard history")
                .to_owned()
        };
        let data = rows_json(&page);
        assert_eq!(
            data,
            rows_json(&page.lines().collect::<Vec<_>>().join("\r\n"))
        );
        let rows: Vec<serde_json::Value> = serde_json::from_str(&data).unwrap();
        assert_eq!(rows.len(), i as usize + 1);
        assert_eq!(rows.last().unwrap()["five"], 17 + i);
        assert_eq!(rows[0]["hero"], "大地之灵");
        assert_eq!(rows[0]["lane"], "中单");
        assert!(!data.contains("我打中单"));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn overlay_shows_goal_only_for_same_role_without_raw_frame() {
    let store = pro::store();
    let mut ctx = detailed(None);
    let now = Instant::now();
    opening(&mut ctx, &store, "我打中单", now);
    ctx.process_at(
        &stage(300, 17, None, 90),
        &store,
        now + Duration::from_secs(200),
    );
    close(&mut ctx, &store, now + Duration::from_secs(900));
    let at = now + Duration::from_secs(1000);
    let mut f = stage(125, 10, None, 80);
    f.map.as_mut().unwrap().matchid = Some("765432101".into());
    ctx.process_at(&f, &store, at);
    ctx.watch_role("2");
    let panel = ctx.panel_state(&store, at, "先看兵线");
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../../scripts/overlay-test.json")).unwrap();
    let fields = fixture.as_object().unwrap();
    assert_eq!(panel.as_object().unwrap().len(), fields.len());
    for (key, sample) in fields {
        if key == "compact" {
            assert_eq!(sample, false);
            assert_eq!(panel[key], false);
        } else {
            assert!(sample.is_string() && panel[key].is_string(), "{key}");
        }
    }
    assert_eq!(panel["clock"], "02:05");
    assert_eq!(panel["advice"], "先看兵线");
    assert!(panel["goal"].as_str().unwrap().contains("18 个"), "{panel}");
    assert!(!panel.to_string().contains("765432101"));
    ctx.watch_role("4");
    assert!(!ctx.panel_state(&store, at, "")["goal"]
        .as_str()
        .unwrap()
        .contains("18 个"));
}

#[test]
fn panel_focus_tracks_personal_pressure_and_recovers() {
    let store = pro::store();
    let mut ctx = GameContext::new(None);
    let start = Instant::now();
    let mut check = |t: i64, hp, assists, alive, expected| {
        let mut f = stage(t, 10, None, hp);
        f.hero.as_mut().unwrap().alive = Some(alive);
        f.player.as_mut().unwrap().assists = Some(assists);
        f.map.as_mut().unwrap().radiant_score = Some(t as i32);
        let at = start + Duration::from_secs(t as u64);
        ctx.process_at(&f, &store, at);
        let panel = ctx.panel_state(&store, at, "先撤");
        assert_eq!(panel["compact"], expected, "clock {t}");
        assert_eq!(panel["advice"], "先撤");
    };
    check(100, 100, 0, true, false);
    check(101, 89, 0, true, false);
    check(103, 80, 0, true, true);
    check(107, 80, 0, true, true);
    check(109, 80, 0, true, true);
    check(111, 80, 0, true, false);
    check(112, 80, 1, true, true);
    check(113, 0, 1, false, false);
    check(114, 100, 1, true, false);
    check(140, 40, 2, true, false);
    check(141, 15, 2, true, true);
    assert_eq!(
        ctx.panel_state(&store, start + Duration::from_secs(149), "")["compact"],
        false
    );
}

#[test]
fn panel_focus_does_not_cross_matches_or_disconnects() {
    let store = pro::store();
    let mut ctx = GameContext::new(None);
    let start = Instant::now();
    for (wall, id, kills, expected) in [
        (0, "100", 0, false),
        (1, "100", 1, true),
        (2, "200", 2, false),
        (3, "200", 3, true),
        (11, "200", 4, false),
    ] {
        let mut frame = stage(120, 10, None, 90);
        frame.map.as_mut().unwrap().matchid = Some(id.into());
        frame.player.as_mut().unwrap().kills = Some(kills);
        let at = start + Duration::from_secs(wall);
        ctx.process_at(&frame, &store, at);
        assert_eq!(
            ctx.panel_state(&store, at, "")["compact"],
            expected,
            "wall {wall}"
        );
    }
}

#[test]
fn training_reuses_two_completed_attempts_across_restart() {
    let store = pro::store();
    let path = std::env::temp_dir().join(format!("d2-adapt-{}.toml", std::process::id()));
    assert!(!path.exists());
    let start = Instant::now();
    for (index, hits) in [15, 16, 17].into_iter().enumerate() {
        let mut ctx = GameContext::live(None, Some(&path), coach::CoachMode::Detailed);
        opening(&mut ctx, &store, "我打中单", start);
        ctx.process_at(
            &stage(300, hits, None, 90),
            &store,
            start + Duration::from_secs(200),
        );
        close(&mut ctx, &store, start + Duration::from_secs(1900));
        assert_eq!(ctx.local_review().contains("连续两次达标"), index == 2);
    }
    let mut ctx = GameContext::live(None, Some(&path), coach::CoachMode::Detailed);
    opening(&mut ctx, &store, "我打中单", start);
    let line = ctx.training_line(&store);
    assert!(
        line.contains("18 个") && line.contains("连续两次达标"),
        "{line}"
    );
    assert!(ctx
        .question("下局练什么", &store)
        .prompt
        .user
        .contains(&line));
    ctx.watch_role("4");
    assert!(!ctx.training_line(&store).contains("连续两次"));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn death_patterns_count_games_not_deaths_and_survive_restart() {
    let store = pro::store();
    let path = std::env::temp_dir().join(format!("d2-defense-{}.toml", std::process::id()));
    assert!(!path.exists());
    for (role, key, expected) in [
        ("我打五号位", "black_king_bar", ""),
        ("我打中单", "black_king_bar", ""),
        ("我打五号位", "magic_stick", ""),
        ("我打五号位", "black_king_bar", "黑皇杖"),
        ("我打五号位", "magic_wand", "魔棒或魔杖"),
        ("我打五号位", "boots", ""),
        ("我打五号位", "boots", ""),
        ("我打五号位", "boots", ""),
        ("我打五号位", "black_king_bar", ""),
    ] {
        let mut ctx = GameContext::live(None, Some(&path), coach::CoachMode::Detailed);
        let now = Instant::now();
        opening(&mut ctx, &store, role, now);
        // 无命中局也保留十分钟检查点，让旧命中滑出最近五条记录。
        if key == "boots" {
            ctx.process_at(
                &stage(600, 35, None, 90),
                &store,
                now + Duration::from_secs(600),
            );
        }
        for start in [700, 800] {
            for (offset, hp) in [(0, 90), (1, 40), (2, 0)] {
                let t = start + offset;
                let mut f = stage(t, 40, None, hp);
                let hero = f.hero.as_mut().unwrap();
                hero.alive = Some(hp > 0);
                hero.items.insert(
                    "slot1".into(),
                    d2buddy_gsi::ItemSlot {
                        name: Some(format!("item_{key}")),
                        charges: Some(7),
                        cooldown: Some(0),
                        can_cast: Some(true),
                        ..Default::default()
                    },
                );
                ctx.process_at(&f, &store, now + Duration::from_secs(t as u64));
            }
        }
        close(&mut ctx, &store, now + Duration::from_secs(2100));
        let line = ctx.local_review();
        assert_eq!(
            line.contains("近期同英雄同位置"),
            !expected.is_empty(),
            "{line}"
        );
        if !expected.is_empty() {
            assert!(
                line.contains(&format!("有2局在阵亡前看到{expected}")),
                "{line}"
            );
            assert!(
                line.contains(if key == "magic_wand" {
                    "接战前先看"
                } else {
                    "进场前先想好"
                }),
                "{line}"
            );
        }
    }
    let saved = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(saved.contains("bkb_ready_at_death = true"));
    assert!(!saved.contains("charges") && !saved.contains("health"));
}

#[test]
fn voice_growth_queries_cover_deaths_and_recent_progress() {
    let store = pro::store();
    let path = std::env::temp_dir().join(format!("d2-growth-ask-{}.toml", std::process::id()));
    assert!(!path.exists());
    for (index, hits) in [17, 21].into_iter().enumerate() {
        let mut ctx = GameContext::live(None, Some(&path), coach::CoachMode::Detailed);
        let now = Instant::now();
        opening(&mut ctx, &store, "我打中单", now);
        ctx.process_at(
            &stage(300, hits, None, 90),
            &store,
            now + Duration::from_secs(300),
        );
        let mut mid = stage(600, hits * 2, None, 90);
        mid.player.as_mut().unwrap().deaths = Some(2);
        ctx.process_at(&mid, &store, now + Duration::from_secs(600));
        for (t, hp) in [(700, 90), (701, 40), (702, 0)] {
            let mut f = stage(t, hits * 2, None, hp);
            let hero = f.hero.as_mut().unwrap();
            hero.alive = Some(hp > 0);
            hero.items.insert(
                "slot1".into(),
                d2buddy_gsi::ItemSlot {
                    name: Some("item_magic_stick".into()),
                    charges: Some(7),
                    cooldown: Some(0),
                    can_cast: Some(true),
                    ..Default::default()
                },
            );
            ctx.process_at(&f, &store, now + Duration::from_secs(t as u64));
        }
        close(&mut ctx, &store, now + Duration::from_secs(2100));
        if index == 1 {
            let deaths = ctx.question("我最近为什么总死", &store).prompt.user;
            assert!(
                deaths.contains("2局里") && deaths.contains("至少阵亡两次"),
                "{deaths}"
            );
            assert!(deaths.contains("显示可用"), "{deaths}");
            let progress = ctx.question("我最近有什么进步", &store).prompt.user;
            assert!(progress.contains("此前1局平均"), "{progress}");
        }
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn dashboard_command_file_builds_without_python_and_rejects_bad_history() {
    let store = pro::store();
    let dir = std::env::temp_dir().join(format!("d2-board-file-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("practice.toml");
    std::fs::write(&path, "version = 3\ngames = []\nstyle = 'Normal'\n").unwrap();
    let (output, count) = coach::write_dashboard(&path, &store).unwrap();
    assert_eq!(count, 0);
    assert_eq!(output, dir.join("growth-dashboard.html"));
    let page = std::fs::read_to_string(&output).unwrap();
    assert!(page.contains("D2Buddy") && page.contains("const historyRows=[];"));
    let bad = dir.join("bad.toml");
    std::fs::write(&bad, "version = 99\ngames = []\n").unwrap();
    assert!(coach::write_dashboard(&bad, &store).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
