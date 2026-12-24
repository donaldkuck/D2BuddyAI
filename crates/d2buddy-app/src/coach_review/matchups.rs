//! 指导必须经得起同一帧替换英雄、施法状态、对手和口述来源的对照测试。
use super::*;
use coach::{AlertQueue, Turn};
use d2buddy_gsi::AbilitySlot;
use std::time::Duration;

const OD: &str = "npc_dota_hero_obsidian_destroyer";
const ASTRAL: &str = "obsidian_destroyer_astral_imprisonment";
const ORB: &str = "obsidian_destroyer_arcane_orb";

fn duel(t: i64, name: &str, ability: &str, cd: i32) -> GsiPayload {
    let mut f = frame(READY);
    f.map.as_mut().unwrap().clock_time = Some(t);
    let hero = f.hero.as_mut().unwrap();
    hero.name = Some(name.into());
    hero.abilities.clear();
    hero.abilities.insert(
        "ability1".into(),
        AbilitySlot {
            name: Some(ability.into()),
            level: Some(1),
            cooldown: Some(cd),
            can_cast: Some(cd == 0),
            ..Default::default()
        },
    );
    f
}

async fn local(turn: Turn) -> String {
    assert!(turn.focus.is_none());
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let line = turn
        .stream(&UnconfiguredLlm, tx)
        .await
        .unwrap_or_else(|e| panic!("期望本地回答 {:?} {e}", turn.topic));
    assert_eq!(rx.recv().await, Some(line.clone()));
    line
}

#[tokio::test]
async fn opening_uses_the_learned_skill_when_the_role_is_known() {
    let store = local_store();
    let mut ctx = detailed(None);
    let mut now = duel(0, "npc_dota_hero_marci", "marci_grapple", 0);
    now.hero.as_mut().unwrap().level = Some(1);
    let mut pre = now.clone();
    let map = pre.map.as_mut().unwrap();
    map.clock_time = Some(-5);
    map.game_state = Some("DOTA_GAMERULES_STATE_PRE_GAME".into());
    ctx.process(&pre, &store);
    ctx.question("我这局打五号位辅助。", &store);
    let tip = local(ctx.process(&now, &store).unwrap()).await;
    assert!(tip.contains("过肩摔") && !tip.contains("先学"), "{tip}");

    // 没有对应样本、也没确认技能时，五号位不应被要求先用技能抢正补。
    let mut ctx = detailed(None);
    let store = pro::store();
    pre.hero.as_mut().unwrap().abilities.clear();
    now.hero.as_mut().unwrap().abilities.clear();
    ctx.process(&pre, &store);
    ctx.question("我这局打五号位辅助。", &store);
    let tip = local(ctx.process(&now, &store).unwrap()).await;
    assert!(tip.contains("保护搭档") && tip.contains("反补"), "{tip}");
}

#[tokio::test]
async fn every_lesson_and_pair_can_be_reached_from_game_state() {
    let store = local_store();
    let book = store.guides();
    let mut counts = (0, 0, 0);
    for name in store.data().heroes.keys() {
        let hero = book.hero(name).unwrap();
        assert!(hero.skills.iter().any(|s| !s.ultimate), "{name}");
        counts.0 += 1;
        let mut ctx = GameContext::new(None);
        let other = if name == OD {
            "npc_dota_hero_viper"
        } else {
            OD
        };
        ctx.process(&duel(91, other, "unknown", 0), &store);
        let q = format!("怎么打{}？", hero.zh);
        let line = local(ctx.question(&q, &store)).await;
        assert!(line.contains(&hero.skills[0].avoid), "{q} {line}");
        for skill in &hero.skills {
            let q = format!("怎么躲{}的{}？", hero.zh, skill.title);
            let avoid = local(ctx.question(&q, &store)).await;
            assert!(avoid.contains(&skill.avoid), "{q} {avoid}");
            let mut ctx = GameContext::new(None);
            ctx.process(&duel(100, name, &skill.ability, 0), &store);
            let own = local(ctx.question("我的技能怎么用？", &store)).await;
            assert!(own.contains(&skill.play), "{name} {own}");
            let q = format!("{}怎么用？", skill.title);
            assert!(
                local(ctx.question(&q, &store)).await.contains(&skill.play),
                "{q}"
            );
            if skill.ultimate {
                assert!(local(ctx.question("我的大招怎么用", &store))
                    .await
                    .contains(&skill.play));
            }
            counts.1 += 1;
            for enemy in store.data().heroes.keys() {
                for plan in book
                    .plans(name, enemy)
                    .filter(|p| p.ability == skill.ability)
                {
                    let q = format!("{}怎么打？", book.hero(enemy).unwrap().zh);
                    let answer = local(ctx.question(&q, &store)).await;
                    assert_eq!(answer, plan.tip, "{name} {q}");
                    counts.2 += 1;
                }
            }
        }
    }
    assert_eq!(counts, book.counts());
    assert!(counts.0 >= 128 && counts.1 >= 176 && counts.2 >= 30);
}

#[tokio::test]
async fn named_threat_overrides_the_generic_plan_without_assuming_enemy_cooldowns() {
    let store = local_store();
    let mut ctx = GameContext::new(None);
    ctx.process(&duel(100, OD, ASTRAL, 0), &store);
    ctx.question("我对线毒龙", &store);
    let line = local(ctx.question("怎么躲毒龙的幽冥剧毒", &store)).await;
    assert!(line.contains("毒池") && !line.contains("禁锢"));
    let line = local(ctx.question("他的大招怎么防", &store)).await;
    assert!(line.contains("蝮蛇突袭") && !line.contains("禁锢"));
    let line = local(ctx.question("毒龙的毒性攻击怎么防", &store)).await;
    assert!(line.contains("禁锢"));
    let line = local(ctx.question("我的大招怎么用", &store)).await;
    assert!(line.contains("还没确认神智之蚀") && !line.contains("禁锢"));
}

#[tokio::test]
async fn same_question_uses_only_known_castable_skills_and_stops_on_danger() {
    let store = local_store();
    let mut ctx = GameContext::new(None);
    let mut f = duel(100, OD, ASTRAL, 0);
    let orb = duel(100, OD, ORB, 0)
        .hero
        .unwrap()
        .abilities
        .remove("ability1")
        .unwrap();
    f.hero
        .as_mut()
        .unwrap()
        .abilities
        .insert("ability0".into(), orb);
    ctx.process(&f, &store);
    for question in [
        "毒龙怎么打？",
        "教练，怎么打 Viper？",
        "黑鸟打毒龙怎么打",
        "我对线的是毒龙，怎么打？",
    ] {
        let line = local(ctx.question(question, &store)).await;
        assert!(line.contains("星体禁锢") && line.contains("叠毒"), "{line}");
    }
    f.hero
        .as_mut()
        .unwrap()
        .abilities
        .get_mut("ability1")
        .unwrap()
        .cooldown = Some(9);
    ctx.process(&f, &store);
    assert!(local(ctx.question("对线怎么打", &store))
        .await
        .contains("奥术天球"));
    for (level, cd, can_cast) in [
        (None, Some(0), Some(true)),
        (Some(0), Some(0), Some(true)),
        (Some(1), None, Some(true)),
        (Some(1), Some(0), None),
        (Some(1), Some(0), Some(false)),
    ] {
        let slot = f
            .hero
            .as_mut()
            .unwrap()
            .abilities
            .get_mut("ability0")
            .unwrap();
        (slot.level, slot.cooldown, slot.can_cast) = (level, cd, can_cast);
        ctx.process(&f, &store);
        let line = local(ctx.question("对线怎么打", &store)).await;
        assert!(
            line.contains("毒性攻击") && !line.contains("天球") && !line.contains("禁锢"),
            "{line}"
        );
    }
    f.hero.as_mut().unwrap().health = Some(300);
    ctx.process(&f, &store);
    let tip = local(ctx.question("毒龙怎么打", &store)).await;
    assert!(
        tip.contains("毒性攻击") && !tip.contains("先退到安全位置恢复"),
        "{tip}"
    );
    f.hero.as_mut().unwrap().alive = Some(false);
    ctx.process(&f, &store);
    assert!(local(ctx.question("毒龙怎么打", &store))
        .await
        .contains("复活"));
}

#[tokio::test]
async fn lane_memory_needs_explicit_speech_or_a_direct_answer() {
    let store = local_store();
    let mut ctx = GameContext::new(None);
    ctx.process(&duel(100, OD, ASTRAL, 0), &store);
    for q in [
        "毒龙怎么打",
        "我对线毒龙？",
        "队友是毒龙",
        "假如我对线毒龙",
        "我和毒龙",
        "对面是毒龙",
        "小小心一点",
        "毒龙",
    ] {
        ctx.question(q, &store);
        let line = local(ctx.question("对线怎么打", &store)).await;
        assert!(line.contains("谁对线"), "{q} {line}");
    }
    let question = ctx.question("对线怎么打", &store);
    assert!(ctx.remember_question(
        question.topic,
        &question.prompt.user,
        Instant::now() + Duration::from_secs(8)
    ));
    assert!(local(ctx.question("毒龙。", &store)).await.contains("禁锢"));
    ctx.question("影魔怎么打", &store);
    assert!(local(ctx.question("怎么打他", &store))
        .await
        .contains("叠毒"));
    for correction in ["我说错了", "换线了", "我对线的不是毒龙", "我改打四号位"]
    {
        ctx.question("我和毒龙对线，怎么打", &store);
        assert!(local(ctx.question("对线怎么打", &store))
            .await
            .contains("叠毒"));
        ctx.question(correction, &store);
        assert!(
            local(ctx.question("对线怎么打", &store))
                .await
                .contains("谁对线"),
            "{correction}"
        );
    }
    for (start, end, hero) in [
        (100, 341, OD),
        (430, 601, OD),
        (120, 121, "npc_dota_hero_lina"),
        (120, 1, OD),
    ] {
        ctx.process(&duel(start, OD, ASTRAL, 0), &store);
        ctx.question("我对线毒龙", &store);
        assert!(local(ctx.question("对线怎么打", &store))
            .await
            .contains("叠毒"));
        ctx.process(&duel(end, hero, ASTRAL, 0), &store);
        assert!(local(ctx.question("对线怎么打", &store))
            .await
            .contains("谁对线"));
    }
}

#[tokio::test]
async fn scene_supplements_only_this_turn_and_only_for_one_identified_opponent() {
    let store = local_store();
    let mut ctx = GameContext::new(None);
    ctx.process(&duel(100, OD, ASTRAL, 0), &store);
    for names in [
        vec![],
        vec!["OD".into()],
        vec!["Viper".into(), "Lina".into()],
        vec!["未知".into()],
    ] {
        let mut turn = ctx.question("这波怎么打", &store);
        let before = turn.prompt.user.clone();
        turn.observe_enemies(&names);
        assert_eq!(turn.prompt.user, before);
    }
    for q in ["这波怎么打", "我现在怎么对线"] {
        let mut turn = ctx.question(q, &store);
        assert_eq!(turn.focus, Some(d2buddy_vision::Focus::Scene));
        turn.observe_enemies(&["Viper".into()]);
        assert!(turn.prompt.user.contains("叠毒") && turn.prompt.user.contains("仅作应对参考"));
    }
    assert!(local(ctx.question("怎么打他", &store))
        .await
        .contains("谁对线"));
    let items = ctx.question("对面毒龙有什么装备", &store);
    assert_eq!(items.focus, Some(d2buddy_vision::Focus::EnemyItems));
}

#[tokio::test]
async fn first_observed_recovery_prompts_once_and_is_revoked_when_spent() {
    let store = local_store();
    let mut ctx = detailed(None);
    let mut queue = AlertQueue::default();
    let start = Instant::now();
    let now = |t| start + Duration::from_secs(t);
    queue.update(&mut ctx, &duel(100, OD, ASTRAL, 27), &store, now(100));
    ctx.question("我对线毒龙", &store);
    for t in 101..=127 {
        queue.update(
            &mut ctx,
            &duel(t, OD, ASTRAL, 127 - t as i32),
            &store,
            now(t as u64),
        );
    }
    let hint = local(queue.start(&ctx, now(127)).unwrap()).await;
    assert!(hint.contains("星体禁锢可用了") && hint.contains("叠毒"));
    assert!(queue.update(&mut ctx, &duel(128, OD, ASTRAL, 30), &store, now(128)));
    queue.update(&mut ctx, &duel(157, OD, ASTRAL, 1), &store, now(157));
    queue.update(&mut ctx, &duel(158, OD, ASTRAL, 0), &store, now(158));
    assert!(queue.start(&ctx, now(158)).is_none());
}

#[test]
fn level_up_uses_the_spoken_lane_only_if_the_skill_is_still_ready() {
    let store = local_store();
    for (speech, cd, expect_pair, expect_skill) in [
        ("我对线毒龙", 0, true, false),
        ("毒龙怎么打", 0, false, true),
        ("我对线毒龙", 8, false, false),
    ] {
        let mut ctx = detailed(None);
        let mut f = duel(100, OD, ASTRAL, cd);
        f.hero.as_mut().unwrap().level = Some(1);
        ctx.process(&f, &store);
        ctx.question(speech, &store);
        f.hero.as_mut().unwrap().level = Some(2);
        f.map.as_mut().unwrap().clock_time = Some(102);
        let alert = ctx.process(&f, &store).unwrap();
        assert_eq!(alert.prompt.user.contains("追着叠毒"), expect_pair);
        assert_eq!(alert.prompt.user.contains("星体禁锢练习建议"), expect_skill);
    }
}

#[tokio::test]
async fn a_conflicting_roster_clears_the_lane_and_blocks_new_claims() {
    let store = local_store();
    for draft in [
        serde_json::json!({"team2":{"picks":[OD,"npc_dota_hero_viper"]}}),
        serde_json::json!({"team3":{"picks":["npc_dota_hero_lina","npc_dota_hero_axe","npc_dota_hero_antimage","npc_dota_hero_pudge","npc_dota_hero_kunkka"]}}),
    ] {
        let mut ctx = GameContext::new(None);
        let mut f = duel(100, OD, ASTRAL, 0);
        ctx.process(&f, &store);
        ctx.question("我对线毒龙", &store);
        f.draft = Some(draft);
        ctx.process(&f, &store);
        assert!(local(ctx.question("对线怎么打", &store))
            .await
            .contains("谁对线"));
        assert!(local(ctx.question("我对线毒龙", &store))
            .await
            .contains("冲突"));
        let mut live = ctx.question("这波怎么打", &store);
        live.observe_enemies(&["Viper".into()]);
        assert!(!live.prompt.user.contains("叠毒"));
    }
}

#[cfg(feature = "voice-vision")]
#[tokio::test]
async fn scene_uses_one_checked_frame_and_never_uploads_the_question() {
    use axum::{routing::post, Router};
    use image::{Rgba, RgbaImage};
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = AppConfig::default();
    config.vision.enabled = true;
    config.vision.provider = "vlm".into();
    config.vision.vlm_base_url = Some(format!("http://{}", server.local_addr().unwrap()));
    let router=Router::new().route("/chat/completions",post(|body:String|async move{
        assert_eq!(body.matches("data:image/jpeg;base64,").count(),1);
        assert!(!body.contains("这波怎么打"));
        r#"{"choices":[{"message":{"content":"{\"visible_units\":[{\"name\":\"Viper\",\"bar\":\"red\",\"x\":248,\"y\":490}]}"}}]}"#
    }));
    let task = tokio::spawn(async move { axum::serve(server, router).await.unwrap() });
    let store = local_store();
    let mut ctx = GameContext::new(None);
    ctx.process(&duel(100, OD, ASTRAL, 0), &store);
    for bar in [false, true] {
        let mut turn = ctx.question("这波怎么打", &store);
        vision::observe_with(&config, &mut turn, true, None, move || {
            let mut img = RgbaImage::from_pixel(1280, 720, Rgba([30, 30, 30, 255]));
            if bar {
                let bar = RgbaImage::from_pixel(60, 7, Rgba([200, 45, 5, 255]));
                image::imageops::replace(&mut img, &bar, 290, 357);
            }
            Ok(img)
        })
        .await;
        assert!(turn.focus.is_none() && turn.prompt.user.contains("单帧观测"));
        assert_eq!(turn.prompt.user.contains("叠毒"), bar);
        vision::observe_with(&config, &mut turn, true, None, || panic!("重复截图")).await;
    }
    task.abort();
    assert!(local(ctx.question("对线怎么打", &store))
        .await
        .contains("谁对线"));
}
