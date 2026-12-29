//! 用默认配置回放，检查排队、识图和等待玩家补充时的行为。
use super::*;
mod fights;
use coach::CoachMode;
use d2buddy_vision::{FightScene, Focus};

fn game() -> Replay {
    let cfg: AppConfig = toml::from_str("gsi_port = 3000").unwrap();
    assert_eq!(cfg.coach_mode, CoachMode::Macro);
    Replay::with_context(GameContext::live(None, None, cfg.coach_mode))
}

#[tokio::test]
#[ignore = "uses two synthetic text questions with the configured HTTP model, no screenshots"]
async fn compare_macro_roles_with_text_model() -> Result<()> {
    let (store, model) = review_model()?;
    for role in ["我打五号位", "我打一号位"] {
        let mut ctx = GameContext::new(None);
        ctx.process(&point(372, 22, 2, 84), &store);
        ctx.question(role, &store);
        ctx.process(&point(380, 23, 2, 84), &store);
        let turn = ctx.question("我现在该干嘛？", &store);
        assert!(turn.prompt.system.contains("一两波兵"));
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let line = turn.stream(&model, tx).await?;
        println!("[check] {role} {line}");
        assert!(!line.is_empty());
    }
    Ok(())
}

#[test]
fn existing_config_uses_macro_and_detailed_is_explicit() {
    assert_eq!(AppConfig::default().coach_mode, CoachMode::Macro);
    let config: AppConfig =
        toml::from_str(include_str!("../../../../../config.example.toml")).unwrap();
    assert_eq!(config.coach_mode, CoachMode::Macro);
    let config: AppConfig = toml::from_str("coach_mode = 'detailed'").unwrap();
    assert_eq!(config.coach_mode, CoachMode::Detailed);
    assert!(toml::from_str::<AppConfig>("coach_mode = 'typo'").is_err());
}

#[tokio::test]
async fn contact_silences_the_coach_without_spending_the_next_objective() {
    let mut r = game();
    r.push(point(372, 10, 1, 78));
    r.ask("我打五号位");
    let combat = r.ask("这波能反打吗？");
    assert!(combat.live_decision && combat.prompt.system.contains("语音有延迟"));
    assert!(!combat.prompt.system.contains("4到6个字"));
    r.push(point(373, 10, 1, 18));
    assert!(r.queue.supersedes_live_decision(&r.ctx));
    assert!(r.take(373).is_none());
    for t in 374..385 {
        r.push(point(t, 10, 1, if t < 378 { 18 } else { 82 }));
        assert!(r.take(t).is_none(), "{t}");
    }
    r.push(point(385, 10, 1, 82));
    let line = local(r.take(385).unwrap()).await;
    assert!(
        line.contains("7分钟") && line.contains("搭档") && !line.contains("秒"),
        "{line}"
    );
    assert!(r.push(point(387, 10, 1, 60)));
    assert!(r.take(387).is_none());
}

#[tokio::test]
async fn objectives_respect_role_deduplication_and_both_clocks() {
    for (role, expected) in [
        ("我打一号位", "守线"),
        ("我打中单", "处理"),
        ("我打四号位", "视野"),
    ] {
        let mut r = game();
        r.push(point(370, 4, 0, 84));
        r.ask(role);
        r.push(point(375, 4, 0, 84));
        let line = local(r.take(375).unwrap()).await;
        assert!(
            line.contains("智慧之龛") && line.contains(expected),
            "{role} {line}"
        );
        r.finish(380);
        for t in [400, 402, 406, 420] {
            r.push(point(t, 4, 0, 84));
            assert!(r.take(t).is_none());
        }
    }
    let mut stale = game();
    stale.push(point(402, 4, 0, 84));
    assert!(stale.take(412).is_none());
    let mut pending = game();
    pending.push(point(402, 4, 0, 84));
    let now = pending.at(403);
    pending
        .queue
        .update(&mut pending.ctx, &point(412, 4, 0, 84), &pending.store, now);
    assert!(pending.take(403).is_none());
    let mut late = game();
    late.push(point(403, 4, 0, 84));
    assert!(late.take(403).is_none());
    let mut turbo = Replay::with_context(GameContext::new(Some("turbo".into())));
    turbo.push(point(377, 4, 0, 84));
    assert!(turbo.take(377).is_none());
}

fn participation(t: i64, kills: i32, assists: i32, hp: i32) -> GsiPayload {
    let mut f = point(t, 15, 1, hp);
    let p = f.player.as_mut().unwrap();
    p.kills = Some(kills);
    p.assists = Some(assists);
    f
}

#[tokio::test]
async fn conversion_waits_for_quiet_and_never_calls_a_position() {
    for (kills, assists, scene, tower, expected) in [
        (1, 0, FightScene::Unknown, false, "先看兵线"),
        (0, 2, FightScene::AllyNearby, true, "如果队友和兵线还在塔下"),
        (0, 2, FightScene::UnderAttack, true, ""),
        (1, 0, FightScene::EnemyWithoutCover, false, ""),
        (0, 1, FightScene::Unknown, false, ""),
    ] {
        let mut r = game();
        r.push(participation(721, 0, 0, 98));
        let mut minor = participation(722, 0, 0, 98);
        minor.hero.as_mut().unwrap().items.clear();
        r.push(minor);
        for t in 723..739 {
            r.push(participation(t, kills, assists, 98));
            assert!(r.take(t).is_none());
        }
        r.push(participation(739, kills, assists, 98));
        if kills == 0 && assists == 1 {
            assert!(r.take(739).is_none());
            continue;
        }
        let mut plan = r.take(739).unwrap();
        assert_eq!(plan.focus.take(), Some(Focus::Scene));
        plan.observe_fight(scene, tower);
        if expected.is_empty() {
            let (tx, mut rx) = tokio::sync::mpsc::channel(1);
            assert!(plan.stream(&UnconfiguredLlm, tx).await.unwrap().is_empty());
            assert!(rx.recv().await.is_none());
            continue;
        }
        let line = local(plan).await;
        assert!(
            line.contains(expected) && !line.contains("团战赢了"),
            "{line}"
        );
        assert!(r.push(participation(740, kills, assists, 73)));
        assert!(r.take(740).is_none());
    }
}

#[test]
fn missed_conversion_is_not_replayed_on_recovery_or_after_a_gap() {
    for lost_frames in [false, true] {
        let mut r = game();
        r.push(participation(721, 0, 0, 98));
        r.push(participation(722, 1, 0, 98));
        for t in 723..=765 {
            if lost_frames && t < 735 {
                continue;
            }
            let hp = if lost_frames || t >= 754 { 98 } else { 15 };
            r.push(participation(t, 1, 0, hp));
            assert!(r.take(t).is_none(), "{t}");
        }
    }
}

#[tokio::test]
async fn opening_and_live_questions_use_the_same_role_and_priorities() {
    let mut r = game();
    r.push(point(0, 0, 0, 100));
    let opening = r.take(0).unwrap();
    let topic = opening.topic.clone();
    let question = local(opening).await;
    assert!(r
        .ctx
        .remember_question(topic, &question, Instant::now() + Duration::from_secs(18)));
    let reply = r.ask("五号位");
    assert!(reply.prompt.system.contains("接下来一两波兵"));
    assert!(reply.prompt.user.contains("辅助") && reply.focus.is_none());
    r.finish(1);
    r.push(point(330, 10, 0, 90));
    assert!(local(r.take(330).unwrap()).await.contains("帮中路控符"));
    let plan = r.ask("我现在该干嘛？");
    assert_eq!(plan.focus, Some(Focus::Scene));
    assert!(plan.prompt.system.contains("改变计划的条件"));
    assert!(!plan.prompt.user.contains("目标计时"));
    assert!(!plan.prompt.user.contains("已学技能机制"));
    assert!(
        plan.prompt.user.contains("6分钟") && !plan.prompt.user.contains("已确认可用的应急手段")
    );
    assert!(!r
        .ask("现在买什么装备？")
        .prompt
        .system
        .contains("接下来一两波兵"));
}

#[tokio::test]
async fn farm_requires_relevant_data_and_a_death_plan_ends_at_respawn() {
    for (role, hits, expected) in [
        ("我打中单", 19, true),
        ("我打中单", 20, false),
        ("我打五号位", 1, false),
    ] {
        let mut r = game();
        r.push(point(299, hits, 0, 90));
        r.ask(role);
        r.push(point(300, hits, 0, 90));
        let advice = r.take(300);
        assert_eq!(advice.is_some(), expected);
        if let Some(turn) = advice {
            assert!(local(turn).await.contains("补发育"));
        }
    }
    let mut r = game();
    r.push(point(820, 10, 0, 24));
    let mut dead = point(821, 10, 0, 0);
    let h = dead.hero.as_mut().unwrap();
    h.alive = Some(false);
    h.respawn_seconds = Some(20);
    for t in 821..=826 {
        dead.map.as_mut().unwrap().clock_time = Some(t);
        r.push(dead.clone());
        if t < 826 {
            assert!(r.take(t).is_none());
        }
    }
    assert!(local(r.take(826).unwrap()).await.contains("复活前"));
    assert!(r.push(point(827, 10, 0, 100)));
}

#[test]
fn pangolier_does_not_get_a_push_call_mid_fight() {
    // 9141497146，石鳞剑士。19:43 旧版开口，19:46 因掉血取消，19:49 又拿到助攻。
    let mut r = game();
    let hp = [
        95, 88, 76, 62, 61, 63, 64, 64, 62, 61, 61, 71, 71, 71, 72, 72, 72, 69, 67, 59, 57, 57, 54,
    ];
    for t in 1167..=1210 {
        let assists = match t {
            ..=1167 => 2,
            1168..=1172 => 3,
            1173..=1188 => 4,
            _ => 5,
        };
        r.push(participation(
            t,
            4,
            assists,
            hp.get((t - 1167) as usize).copied().unwrap_or(55),
        ));
        assert!(r.take(t).is_none(), "{t}");
    }
}

#[tokio::test]
async fn recent_assist_defers_but_does_not_discard_a_quiet_opportunity() {
    for (hp, expected) in [(38, "补给"), (80, "肉山")] {
        let mut r = game();
        for t in 1300..=1324 {
            r.push(participation(
                t,
                i32::from(t >= 1301),
                i32::from(t >= 1308),
                hp,
            ));
            if t < 1324 {
                assert!(r.take(t).is_none(), "{t}");
            }
        }
        let mut plan = r.take(1324).unwrap();
        assert_eq!(plan.focus.take(), (hp > 40).then_some(Focus::Scene));
        let line = local(plan).await;
        assert!(line.contains(expected), "{line}");
    }
}

#[test]
fn short_death_or_buyback_does_not_leave_a_stale_plan() {
    for buyback in [true, false] {
        let mut r = game();
        r.push(point(920, 10, 0, 85));
        for t in 921..=938 {
            let mut frame = point(t, 10, 0, 100);
            let left = if buyback { 965 } else { 935 } - t;
            if left > 0 && (!buyback || t < 924) {
                let h = frame.hero.as_mut().unwrap();
                h.alive = Some(false);
                h.respawn_seconds = Some(left as i32);
                h.health_percent = Some(0);
            }
            r.push(frame);
            assert!(r.take(t).is_none(), "{t}");
        }
    }
}

#[test]
fn later_wisdom_is_available_on_request_without_repeating_the_timer() {
    let mut r = game();
    r.push(point(1215, 100, 2, 90));
    assert!(r.take(1215).is_none());
    assert!(r.ask("现在该干嘛").prompt.user.contains("21分钟看智慧之龛"));
}

#[tokio::test]
async fn repeated_death_advice_waits_for_a_different_decision() {
    let mut r = game();
    for (start, left, expected) in [
        (1000, 40, Some("集合")),
        (1330, 40, None),
        (1650, 70, Some("高地")),
    ] {
        r.push(point(start - 1, 50, 1, 80));
        for t in start..=start + 5 {
            let mut f = point(t, 50, 1, 0);
            let h = f.hero.as_mut().unwrap();
            h.alive = Some(false);
            h.respawn_seconds = Some(left - (t - start) as i32);
            r.push(f);
        }
        let turn = r.take(start + 5);
        if let Some(expected) = expected {
            assert!(local(turn.unwrap()).await.contains(expected));
            r.finish(start + 11);
        } else {
            assert!(turn.is_none());
        }
    }
}

fn scored(t: i64, own: i32, other: i32) -> GsiPayload {
    let mut frame = participation(t, i32::from(t >= 1301), 0, 90);
    let map = frame.map.as_mut().unwrap();
    map.radiant_score = Some(own);
    map.dire_score = Some(other);
    frame
}

#[tokio::test]
async fn team_scores_only_refine_a_personal_opportunity() {
    let mut r = game();
    for t in 1300..=1324 {
        r.push(scored(
            t,
            10 + i32::from(t >= 1301),
            9 + i32::from(t >= 1308),
        ));
        if t < 1324 {
            assert!(r.take(t).is_none(), "{t}");
        }
    }
    assert!(local(r.take(1324).unwrap()).await.contains("双方都有击杀"));
    assert!(!r.push(scored(1325, 11, 11)));
    let mut hit = scored(1326, 11, 11);
    hit.hero.as_mut().unwrap().health_percent = Some(60);
    assert!(r.push(hit));

    let mut r = game();
    for t in 1330..=1375 {
        r.push(scored(t, 12 + i32::from(t >= 1332), 11));
        assert!(r.take(t).is_none(), "scoreboard alone at {t}");
    }
}

#[test]
fn changed_score_suppresses_a_queued_plan() {
    let mut r = game();
    for t in 1300..=1317 {
        r.push(scored(t, 10 + i32::from(t >= 1301), 9));
    }
    r.push(scored(1318, 11, 10));
    assert!(r.take(1318).is_none());
}

fn gear(t: i64, slot: &str, key: &str) -> GsiPayload {
    let mut f = point(t, 100, 5, 93);
    let m = f.map.as_mut().unwrap();
    m.radiant_score = Some(12);
    m.dire_score = Some(10);
    f.hero.as_mut().unwrap().items.insert(
        slot.into(),
        d2buddy_gsi::ItemSlot {
            name: Some(format!("item_{key}")),
            ..Default::default()
        },
    );
    f
}

fn acquire(r: &mut Replay, item: &str) -> Turn {
    // 被动装备稳定 6 秒，主动装备稳定 16 秒，两种场景都在 1007 秒首次允许开口。
    let start = match item {
        "bfury" | "desolator" => 1001,
        _ => 991,
    };
    r.push(point(start - 1, 100, 5, 95));
    for t in start..=1007 {
        r.push(gear(t, "slot1", item));
        if t < 1007 {
            assert!(r.take(t).is_none(), "{t}");
        }
    }
    r.take(1007).expect("装备持续在主栏中")
}

#[tokio::test]
async fn only_completed_gear_advice_follows_player_across_turns() {
    let mut r = game();
    let goal = local(acquire(&mut r, "bfury")).await;
    assert!(goal.contains("狂战斧") && goal.contains("安全线") && !goal.contains("推塔"));
    assert!(r.ctx.current_plan().is_none());
    r.finish(1013);
    assert_eq!(local(r.ask("教练，还按原计划吗？")).await, goal);
    assert!(r.ask("我现在该干嘛").prompt.user.contains("狂战斧"));
    let mut f = gear(1014, "slot1", "bfury");
    f.map.as_mut().unwrap().dire_score = Some(11);
    r.push(f);
    assert!(local(r.ask("还按原计划吗")).await.contains("比分"));
    r.push(gear(1015, "slot6", "bfury"));
    assert!(r.ctx.current_plan().is_none());
    assert!(!r.ask("我现在该干嘛").prompt.user.contains("上次已播报"));
}

#[tokio::test]
async fn gear_plan_accounts_for_role_cooldown_and_revocation() {
    let mut r = game();
    r.ask("我打五号位");
    let line = local(acquire(&mut r, "blink")).await;
    assert!(line.contains("核心"));
    r.finish(1012);
    assert_eq!(r.ctx.current_plan().unwrap(), line);
    let mut f = gear(1013, "slot1", "blink");
    f.hero
        .as_mut()
        .unwrap()
        .items
        .get_mut("slot1")
        .unwrap()
        .cooldown = Some(9);
    r.push(f);
    let changed = local(r.ask("还按刚才的计划吗")).await;
    assert!(changed.contains("跳刀") && changed.contains("用不了"));
    r.ask("取消大局计划");
    assert!(r.ctx.current_plan().is_none());
}

#[test]
fn cancelled_swapped_and_stale_gear_never_becomes_a_plan() {
    for reason in ["cancel", "dropped", "combat", "cooldown"] {
        let mut r = game();
        acquire(&mut r, "black_king_bar");
        if reason == "cancel" {
            r.queue.cancel();
        } else {
            let mut f = gear(1008, "slot1", "black_king_bar");
            let hero = f.hero.as_mut().unwrap();
            match reason {
                "dropped" => {
                    hero.items.remove("slot1");
                }
                "combat" => hero.health_percent = Some(44),
                _ => hero.items.get_mut("slot1").unwrap().cooldown = Some(50),
            }
            assert!(r.push(f), "{reason}");
        }
        r.finish(1013);
        assert!(r.ctx.current_plan().is_none(), "{reason}");
    }
    for reason in ["backpack", "stash", "gap", "starting", "unknown"] {
        let mut r = game();
        let old = match reason {
            "backpack" => gear(1000, "slot7", "blink"),
            "stash" => gear(1000, "stash0", "blink"),
            "starting" => gear(1000, "slot2", "blink"),
            "unknown" => {
                let mut old = point(1000, 100, 5, 93);
                old.hero.as_mut().unwrap().items.clear();
                old
            }
            _ => point(1000, 100, 5, 93),
        };
        r.push(old);
        let first = if reason == "gap" { 1010 } else { 1001 };
        for t in first..first + 20 {
            r.push(gear(
                t,
                if reason == "stash" { "stash1" } else { "slot0" },
                "blink",
            ));
            assert!(r.take(t).is_none(), "{t} {reason}");
        }
    }
}

#[test]
fn role_death_gap_clock_and_clearing_end_an_old_plan() {
    for reason in ["role", "death", "gap", "clear", "age", "match"] {
        let mut r = game();
        acquire(&mut r, "desolator");
        r.finish(1012);
        assert!(r.ctx.current_plan().is_some());
        match reason {
            "role" => {
                r.ask("我打四号位");
            }
            "clear" => {
                r.ask("清空对话");
            }
            "gap" => {
                r.push(gear(1020, "slot1", "desolator"));
            }
            "match" => {
                r.push(gear(5, "slot1", "desolator"));
            }
            "death" => {
                let mut f = gear(1013, "slot1", "desolator");
                f.hero.as_mut().unwrap().alive = Some(false);
                r.push(f);
            }
            _ => {
                for t in 1008..=1097 {
                    r.push(gear(t, "slot1", "desolator"));
                }
            }
        }
        assert!(r.ctx.current_plan().is_none(), "{reason}");
    }
}

#[tokio::test]
async fn shield_prevents_a_roshan_goal_and_expires_when_lost() {
    let mut r = game();
    for t in 1300..=1324 {
        let mut frame = gear(t, "slot1", "aegis");
        let player = frame.player.as_mut().unwrap();
        player.kills = Some(i32::from(t >= 1301));
        player.assists = Some(i32::from(t >= 1308));
        r.push(frame);
    }
    let mut turn = r.take(1324).unwrap();
    assert_eq!(turn.focus.take(), Some(Focus::Scene));
    let line = local(turn).await;
    assert!(line.contains("盾") && !line.contains("肉山"));
    assert!(r.push(point(1325, 100, 5, 90)));
    assert!(r.ctx.current_plan().is_none());
}

#[tokio::test]
async fn plan_cancel_also_drops_a_queued_reminder_and_objectives_expire() {
    let mut r = game();
    r.push(point(375, 10, 0, 91));
    r.ask("取消大局计划");
    assert!(r.take(375).is_none());
    let mut r = game();
    r.push(point(375, 10, 0, 91));
    assert!(local(r.take(375).unwrap()).await.contains("智慧之龛"));
    r.finish(381);
    assert!(local(r.ask("现在的计划是什么")).await.contains("7分钟"));
    for t in 376..=420 {
        r.push(point(t, 10, 0, 91));
    }
    assert!(r.ctx.current_plan().is_none());
}

#[test]
fn purchase_during_combat_is_not_replayed_after_cooldown() {
    let mut r = game();
    r.push(point(1000, 100, 5, 91));
    for t in 1001..=1050 {
        let mut f = gear(t, "slot2", "black_king_bar");
        f.hero
            .as_mut()
            .unwrap()
            .items
            .get_mut("slot2")
            .unwrap()
            .cooldown = Some(if t < 1035 { 73 } else { 0 });
        r.push(f);
        assert!(r.take(t).is_none(), "{t}");
    }
}

fn rotation_game() -> Replay {
    let mut r = game();
    let matches = (1..=10)
        .map(|id| {
            serde_json::json!({
                "id":id,"lane":"mid","home_seconds":183,"first_other_sec":360,"kills_assists":1,
                "departure":{"sec":345,"advanced":true,"ally_other":true,
                "controls":{"samples":4,"advanced":1,"ally_other":4}}
            })
        })
        .collect::<Vec<_>>();
    let book = serde_json::json!({"version":1, "patch":r.store.patch_version(),
        "source":"Valve .dem","groups":[{"hero":"npc_dota_hero_earth_spirit","role":"mid","matches":matches}]});
    r.store
        .set_rotations(&serde_json::to_vec(&book).unwrap())
        .unwrap();
    r
}

#[tokio::test]
async fn rotation_history_can_follow_a_role_answer_without_a_screen_or_model() {
    let mut r = rotation_game();
    assert_eq!(r.store.rotation_counts(), (1, 10));
    r.push(point(310, 22, 1, 95));
    let reply = r.ask("高水平玩家一般怎么转线？");
    let topic = reply.topic.clone();
    let question = local(reply).await;
    assert!(question.contains("几号位"));
    assert!(r
        .ctx
        .remember_question(topic, &question, Instant::now() + Duration::from_secs(18)));
    let history = local(r.ask("中单")).await;
    let reason = local(r.ask("职业选手转线前看什么？")).await;
    assert!(
        reason.contains("百分之25") && reason.contains("中线"),
        "{reason}"
    );
    assert!(
        history.contains("同位置10场") && history.contains("中线"),
        "{history}"
    );
    let live = r.ask("现在我该怎么转线？");
    assert!(live.prompt.user.contains("同英雄同位置录像") && live.prompt.user.contains("中线"));
    assert!(!r
        .ask("现在能反打吗")
        .prompt
        .user
        .contains("同英雄同位置录像"));
    r.ask("我改打五号位");
    assert!(local(r.ask("职业选手怎么转线")).await.contains("缺少"));
    assert!(!r
        .ask("现在我该怎么转线")
        .prompt
        .user
        .contains("同英雄同位置录像"));
}

#[tokio::test]
async fn rotations_respect_time_mode_and_exclude_the_match_itself() {
    for (time, turbo, match_id) in [
        (299, false, "99"),
        (600, false, "99"),
        (420, true, "99"),
        (345, false, "3"),
    ] {
        let mut r = rotation_game();
        let mut f = point(time, 25, 1, 94);
        let map = f.map.as_mut().unwrap();
        map.matchid = Some(match_id.to_owned());
        if turbo {
            map.game_mode = Some(serde_json::json!(23));
        }
        r.push(f);
        r.ask("我打中单");
        assert!(
            !r.ask("现在怎么转线")
                .prompt
                .user
                .contains("同英雄同位置录像"),
            "{time}"
        );
        if turbo || match_id == "3" {
            assert!(!local(r.ask("职业选手怎么转线"))
                .await
                .contains("同位置10场"));
        }
    }
}

#[test]
fn rotation_context_is_selected_per_question_and_never_copied_into_history() {
    let mut r = rotation_game();
    r.push(point(345, 24, 1, 96));
    r.ask("我打中单");
    let unrelated = r.ask("下一件怎么出装？").prompt;
    assert!(unrelated.history.is_empty());
    assert!(!unrelated.user.contains("同英雄同位置录像"));
    let question = "现在该怎么转线？";
    let selected = r.ask(question).prompt;
    assert_eq!(selected.user.matches("同英雄同位置录像").count(), 1);
    assert!(!selected.user.contains("first_other_sec"));
    assert!(selected.history.is_empty());
    let answer = "转边前先看中线会漏多少兵。";
    r.ctx
        .delivered(Some(question), answer, &r.store, Instant::now());
    let follow = r.ask("为什么？").prompt;
    assert_eq!(follow.history.len(), 1);
    assert_eq!(follow.history[0].user, question);
    assert_eq!(follow.history[0].assistant, answer);
    assert!(!follow.user.contains("同英雄同位置录像"));
}

#[tokio::test]
async fn compare_rotation_answers_with_workspace_book() {
    let store = local_store();
    for (hero, declared, role) in [
        (
            "npc_dota_hero_night_stalker",
            "我打三号位",
            d2buddy_meta::Lane::OffCore,
        ),
        (
            "npc_dota_hero_earth_spirit",
            "我打中单",
            d2buddy_meta::Lane::Mid,
        ),
    ] {
        let Some(profile) = store
            .lane_profile(hero, role)
            .filter(|p| p.rotations.is_some())
        else {
            continue;
        };
        let mut r = game();
        r.store = store.clone();
        let mut f = point(295, 9, 1, 94);
        f.hero.as_mut().unwrap().name = Some(hero.into());
        r.push(f.clone());
        r.ask(declared);
        let answer = local(r.ask("职业选手前期怎么转线？")).await;
        println!("{hero} {answer}");
        assert!(answer.contains(&format!("同位置{}场", profile.games)));
        f.map.as_mut().unwrap().clock_time = Some(301);
        r.push(f);
        let live = r.ask("我现在该怎么转线？");
        assert!(live.prompt.user.contains("同英雄同位置录像"));
        let alert = r.take(301).expect("五分钟补刀提醒");
        let line = local(alert).await;
        println!("{hero} {line}");
        assert!(line.contains("5分钟9刀") && line.contains("同位置样本"));
    }
}

#[tokio::test]
async fn outlook_uses_own_side_main_inventory_and_defense_first() {
    let mut r = game();
    let mut f = point(1200, 130, 3, 90);
    let map = f.map.as_mut().unwrap();
    map.radiant_score = Some(6);
    map.dire_score = Some(10);
    f.player.as_mut().unwrap().team = Some("dire".into());
    let hero = f.hero.as_mut().unwrap();
    hero.items.clear();
    let item = d2buddy_gsi::ItemSlot {
        name: Some("item_desolator".into()),
        ..Default::default()
    };
    hero.items.insert("slot6".into(), item.clone());
    r.push(f.clone());
    let line = local(r.ask("现在局势怎么样")).await;
    assert!(
        line.contains("多拿了4") && !line.contains("一起推"),
        "{line}"
    );
    f.hero.as_mut().unwrap().items.insert("slot0".into(), item);
    r.push(f.clone());
    let line = local(r.ask("这局该攻还是守")).await;
    assert!(line.contains("黯灭") && line.contains("一起推"), "{line}");
    f.extra.insert(
        "buildings".into(),
        serde_json::json!({"dire":{"dota_badguys_fort":{"health":4500,"max_health":4500}}}),
    );
    r.push(f.clone());
    f.extra.get_mut("buildings").unwrap()["dire"]["dota_badguys_fort"]["health"] = 4000.into();
    f.map.as_mut().unwrap().clock_time = Some(1201);
    r.push(f.clone());
    assert!(local(r.ask("局势如何")).await.contains("遗迹"));
    f.hero.as_mut().unwrap().health_percent = Some(20);
    r.push(f.clone());
    assert!(local(r.ask("局势如何")).await.contains("补状态"));
    f.extra.clear();
    f.hero.as_mut().unwrap().health_percent = Some(90);
    f.map.as_mut().unwrap().dire_score = None;
    r.push(f);
    assert!(local(r.ask("局势如何")).await.contains("看不到"));
    assert!(r
        .ctx
        .outlook(&r.store, r.at(1210))
        .unwrap()
        .contains("过期"));
}

#[tokio::test]
async fn outlook_compares_hits_only_at_known_core_checkpoints() {
    let mut r = game();
    r.push(point(295, 10, 1, 90));
    r.ask("我打中单");
    r.push(point(300, 12, 1, 90));
    let line = local(r.ask("分析局势")).await;
    assert!(
        line.contains("12个正补") && line.contains("参考值20"),
        "{line}"
    );
    r.ask("我改打五号位");
    assert!(!local(r.ask("分析局势")).await.contains("正补"));
    r.ask("我打中单");
    r.push(point(320, 12, 1, 90));
    assert!(!local(r.ask("分析局势")).await.contains("正补"));
}

#[tokio::test]
async fn outlook_distinguishes_missing_and_destroyed_buildings() {
    let mut r = game();
    let mut f = point(1300, 150, 1, 90);
    f.player.as_mut().unwrap().team = Some("radiant".into());
    let map = f.map.as_mut().unwrap();
    map.radiant_score = Some(22);
    map.dire_score = Some(12);
    f.extra.insert(
        "buildings".into(),
        serde_json::json!({"radiant":{
            "dota_goodguys_tower1_top":{"health":0,"max_health":1800},
            "dota_goodguys_tower1_mid":{"max_health":1800}
        }}),
    );
    r.push(f.clone());
    assert!(!local(r.ask("现在优势吗")).await.contains("已掉"));
    f.extra.get_mut("buildings").unwrap()["radiant"]["dota_goodguys_tower1_mid"]["health"] =
        0.into();
    r.push(f.clone());
    assert!(local(r.ask("现在优势吗")).await.contains("已掉2座外塔"));
    f.extra.get_mut("buildings").unwrap()["radiant"]["good_rax_melee_bot"] =
        serde_json::json!({"health":0,"max_health":2200});
    r.push(f.clone());
    f.extra.clear();
    r.push(f);
    assert!(local(r.ask("现在该攻还是守"))
        .await
        .contains("下路近战兵营已掉"));
}

#[tokio::test]
async fn trend_is_side_relative_and_needs_continuous_scores() {
    for case in [
        "radiant", "dire", "gap", "rollback", "missing", "new", "side",
    ] {
        let mut r = game();
        for dt in (0..=180).step_by(5) {
            if case == "gap" && dt == 90 {
                continue;
            }
            let mut f = point(900 + dt, 80, 1, 90);
            let m = f.map.as_mut().unwrap();
            m.radiant_score = Some(if dt == 180 { 10 } else { 6 });
            m.dire_score = Some(12);
            if dt == 90 && case == "missing" {
                m.dire_score = None;
            }
            if dt == 90 && case == "rollback" {
                m.dire_score = Some(11);
            }
            m.matchid = Some(
                if dt >= 90 && case == "new" {
                    "222"
                } else {
                    "111"
                }
                .into(),
            );
            f.player.as_mut().unwrap().team = Some(
                if case == "dire" || (case == "side" && dt >= 90) {
                    "dire"
                } else {
                    "radiant"
                }
                .into(),
            );
            r.push(f);
        }
        let line = local(r.ask("最近三分钟局势怎么样")).await;
        match case {
            "radiant" => assert!(
                line.contains("落后6个变成落后2个") && line.contains("缩小"),
                "{line}"
            ),
            "dire" => assert!(
                line.contains("领先6个变成领先2个") && line.contains("先缓"),
                "{line}"
            ),
            _ => assert!(line.contains("缺少连续"), "{case} {line}"),
        }
    }
}

#[tokio::test]
async fn trend_counts_only_observed_falls_and_revises_delivered_plan() {
    let mut r = game();
    acquire(&mut r, "desolator");
    r.finish(1012);
    for t in 1013..=1015 {
        let mut f = gear(t, "slot1", "desolator");
        f.player.as_mut().unwrap().team = Some("radiant".into());
        f.extra.insert(
            "buildings".into(),
            serde_json::json!({"radiant":{
                "dota_goodguys_tower1_top":{"health":0,"max_health":1800},
                "dota_goodguys_tower1_mid":{"health":if t<1014{500}else{0},"max_health":1800},
                "dota_goodguys_tower1_bot":{"health":if t<1015{500}else{0},"max_health":1800}
            }}),
        );
        r.push(f);
    }
    assert!(r.ctx.current_plan().unwrap().contains("暂停原计划"));
    let line = local(r.ask("最近连续掉塔了吗")).await;
    assert!(
        line.contains("确认己方掉了2座塔") && line.contains("缩回"),
        "{line}"
    );
    r.push(gear(1195, "slot1", "desolator"));
    assert!(!local(r.ask("最近连续掉塔了吗"))
        .await
        .contains("确认己方掉了"));
}

#[tokio::test]
async fn growth_compares_real_checkpoints_and_keeps_defense_first() {
    let mut r = game();
    r.push(point(290, 10, 0, 95));
    r.ask("我打中单");
    r.push(point(300, 12, 0, 95));
    r.push(point(305, 14, 0, 95));
    let line = local(r.ask("现在应该补经济还是参团")).await;
    assert!(
        line.contains("正补12个") && line.contains("安全线"),
        "{line}"
    );
    r.push(point(306, 15, 0, 20));
    assert!(local(r.ask("刷钱还是跟团")).await.contains("补状态"));
    r.push(point(600, 50, 1, 85));
    r.push(point(610, 59, 2, 85));
    let line = local(r.ask("我这局发育算快吗")).await;
    assert!(
        line.contains("正补12个") && line.contains("正补50个") && line.contains("缩小了11个"),
        "{line}"
    );
    r.ask("我改打五号位");
    let line = local(r.ask("发育曲线怎么样")).await;
    assert!(line.contains("辅助") && !line.contains("中位数"), "{line}");
}

#[tokio::test]
async fn growth_item_observation_is_not_a_purchase_or_a_later_repurchase() {
    let mut r = game();
    r.push(point(200, 12, 0, 95));
    r.ask("我打中单");
    r.push(gear(240, "slot0", "bottle"));
    r.push(point(245, 100, 1, 92));
    r.push(gear(280, "slot1", "bottle"));
    let line = local(r.ask("魔瓶出晚了吗")).await;
    assert!(
        line.contains("4分0秒") && line.contains("1分25秒") && line.contains("不代表购买时间"),
        "{line}"
    );
    assert!(local(r.ask("我的装备是不是出得太慢"))
        .await
        .contains("4分0秒"));
    r.push(point(20, 0, 0, 80));
    assert!(local(r.ask("魔瓶出晚了吗")).await.contains("还没看到"));
}

#[tokio::test]
async fn growth_no_backfill_and_current_minute() {
    let mut r = game();
    r.push(point(720, 90, 1, 85));
    r.ask("我打中单");
    for i in 0..=60 {
        r.push(point(721 + i, 90 + i as i32 / 10, 1, 85));
    }
    let line = local(r.ask("发育快不快")).await;
    assert!(
        line.contains("不能倒推") && line.contains("新增6个正补"),
        "{line}"
    );
}

#[tokio::test]
async fn endgame_report_survives_empty_hud_once_and_resets() {
    let mut r = game();
    r.push(point(110, 5, 1, 89));
    r.ask("我打中单");
    r.push(gear(120, "slot0", "bottle"));
    for t in (300..=600).step_by(5) {
        let mut f = point(t, if t == 300 { 12 } else { 46 }, 1, 89);
        let m = f.map.as_mut().unwrap();
        m.radiant_score = Some(4);
        m.dire_score = Some(if t >= 480 { 7 } else { 4 });
        r.push(f);
    }
    let mut post = point(0, 200, 1, 99);
    post.hero = None;
    post.map.as_mut().unwrap().game_state = Some(d2buddy_core::STATE_POST_GAME.into());
    let now = r.at(610);
    r.queue.update(&mut r.ctx, &post, &r.store, now);
    let line = local(r.take(610).unwrap()).await;
    for fact in [
        "5分钟正补12个",
        "10分钟正补46个",
        "魔瓶",
        "8分0秒",
        "少拿了3个",
        "前五分钟先稳正补",
    ] {
        assert!(line.contains(fact), "{line}");
    }
    assert_eq!(line.matches("下局练一件事").count(), 1);
    r.finish(610);
    let now = r.at(611);
    r.queue.update(&mut r.ctx, &post, &r.store, now);
    assert!(r.take(611).is_none());
    assert_eq!(local(r.ask("复盘这局")).await, line);
    r.push(point(1, 0, 0, 80));
    let mut end = point(5, 0, 0, 80);
    end.map.as_mut().unwrap().game_state = Some(d2buddy_core::STATE_POST_GAME.into());
    r.push(end);
    assert!(!r.take(5).unwrap().prompt.user.contains("本地赛后复盘"));
}

#[tokio::test]
async fn endgame_report_uses_only_observed_tower_losses() {
    let mut r = game();
    for t in 900..=902 {
        let mut f = point(t, 90, 0, 85);
        f.extra.insert(
            "buildings".into(),
            serde_json::json!({"radiant":{
                "dota_goodguys_tower1_top":{"health":0,"max_health":1800},
                "dota_goodguys_tower1_mid":{"health":if t<901{800}else{0},"max_health":1800},
                "dota_goodguys_tower1_bot":{"health":if t<902{800}else{0},"max_health":1800}
            }}),
        );
        r.push(f);
    }
    let mut end = point(910, 90, 0, 85);
    end.map.as_mut().unwrap().game_state = Some(d2buddy_core::STATE_POST_GAME.into());
    r.push(end);
    let line = local(r.take(910).unwrap()).await;
    assert!(
        line.contains("15分2秒") && line.contains("掉了两座塔") && !line.contains("正补"),
        "{line}"
    );
}

#[tokio::test]
async fn farm_choice_checks_slots_readiness_and_personal_pressure() {
    let mut r = game();
    let mut f = gear(1200, "slot1", "black_king_bar");
    r.push(f.clone());
    r.ask("我打一号位");
    let q = "刷还是跟团";
    assert!(!local(r.ask(q)).await.contains("黑皇杖"));
    let slot = f.hero.as_mut().unwrap().items.get_mut("slot1").unwrap();
    slot.cooldown = Some(0);
    slot.can_cast = Some(true);
    r.push(f.clone());
    assert!(local(r.ask(q)).await.contains("黑皇杖可用"));
    f.hero
        .as_mut()
        .unwrap()
        .items
        .get_mut("slot1")
        .unwrap()
        .cooldown = Some(15);
    r.push(f.clone());
    assert!(local(r.ask(q)).await.contains("黑皇杖当前不可用"));
    f.player.as_mut().unwrap().assists = Some(99);
    r.push(f.clone());
    assert!(local(r.ask(q)).await.contains("接应"));
    f.hero.as_mut().unwrap().health_percent = Some(20);
    r.push(f);
    assert!(local(r.ask(q)).await.contains("补状态"));
    assert!(r.ctx.farm_choice(&r.store, r.at(1209)).contains("过期"));
}

#[test]
fn farm_choice_distinguishes_role_and_backpack() {
    let mut r = game();
    r.ctx.watch_role("1");
    r.push(gear(1200, "slot6", "bfury"));
    assert!(!r.ctx.farm_choice(&r.store, r.at(1200)).contains("狂战斧"));
    r.push(gear(1201, "slot1", "bfury"));
    assert!(r.ctx.farm_choice(&r.store, r.at(1201)).contains("狂战斧"));
    r.ctx.watch_role("4");
    assert!(r.ctx.farm_choice(&r.store, r.at(1201)).contains("视野"));
    let mut f = gear(1202, "slot1", "blink");
    let slot = f.hero.as_mut().unwrap().items.get_mut("slot1").unwrap();
    slot.cooldown = Some(0);
    slot.can_cast = Some(true);
    r.push(f);
    assert!(r.ctx.farm_choice(&r.store, r.at(1202)).contains("跳刀可用"));
}

#[tokio::test]
async fn next_item_uses_confirmed_enemies_and_counts_only_loose_parts() {
    let mut r = game();
    let mut f = gear(1200, "slot1", "ogre_axe");
    f.hero.as_mut().unwrap().name = Some("npc_dota_hero_axe".into());
    f.player.as_mut().unwrap().gold = Some(2450);
    r.push(f.clone());
    assert!(r.ctx.next_purchase(&r.store, r.at(1200)).contains("几号位"));
    r.ctx.watch_role("3");
    let q = "下一件出什么？";
    assert!(local(r.ask(q)).await.contains("闪烁匕首"));
    f.draft =
        Some(serde_json::json!({"team3":{"picks":["npc_dota_hero_lion","npc_dota_hero_lina"]}}));
    r.push(f.clone());
    let line = local(r.ask(q)).await;
    assert!(
        line.contains("黑皇杖") && line.contains("还差600金") && line.contains("魔法伤害"),
        "{line}"
    );
    r.ctx.delivered(Some(q), &line, &r.store, r.at(1200));
    assert!(local(r.ask("还差多少？")).await.contains("还差600金"));
    assert_eq!(local(r.ask("黑皇杖还差多少，只报数字")).await, "600");
    r.ctx.watch_role("5");
    assert!(local(r.ask(q)).await.contains("微光披风"));
    r.ctx.watch_role("3");
    let items = &mut f.hero.as_mut().unwrap().items;
    items.get_mut("slot1").unwrap().name = Some("item_overwhelming_blink".into());
    items.insert(
        "stash0".into(),
        d2buddy_gsi::ItemSlot {
            name: Some("item_black_king_bar".into()),
            ..Default::default()
        },
    );
    r.push(f);
    assert!(local(r.ask(q)).await.contains("刃甲"));
    assert!(r.ctx.next_purchase(&r.store, r.at(1208)).contains("过期"));
}

#[test]
fn next_item_does_not_double_count_or_assume_gold() {
    let mut r = game();
    let mut f = gear(1200, "slot6", "broadsword");
    f.hero.as_mut().unwrap().name = Some("npc_dota_hero_antimage".into());
    f.player.as_mut().unwrap().gold = Some(0);
    r.ctx.watch_role("1");
    r.push(f.clone());
    let price = r.store.item("broadsword").unwrap().cost.unwrap();
    let item = r.ctx.next_purchase(&r.store, r.at(1200));
    assert!(
        item.contains("狂战斧") && item.contains(&format!("还差{}金", 3900 - price)),
        "{item}"
    );
    f.player.as_mut().unwrap().gold = None;
    r.push(f.clone());
    assert!(r.ctx.next_purchase(&r.store, r.at(1200)).contains("未知"));
    f.hero.as_mut().unwrap().items.clear();
    r.push(f);
    assert!(r.ctx.next_purchase(&r.store, r.at(1200)).contains("物品栏"));
}

#[tokio::test]
async fn physical_items_follow_role_and_do_not_rebuy_a_shield() {
    let mut r = game();
    let mut frame = gear(1200, "slot1", "boots");
    frame.hero.as_mut().unwrap().name = Some("npc_dota_hero_axe".into());
    frame.player.as_mut().unwrap().gold = Some(1000);
    frame.draft = Some(
        serde_json::json!({"team3":{"picks":["npc_dota_hero_drow_ranger","npc_dota_hero_slardar"]}}),
    );
    r.ctx.watch_role("3");
    r.push(frame.clone());
    let q = "下一件出什么？";
    let line = local(r.ask(q)).await;
    assert!(
        line.contains("刃甲") && line.contains("物理伤害技能"),
        "{line}"
    );
    r.ctx.watch_role("5");
    let line = local(r.ask(q)).await;
    assert!(
        line.contains("长盾") && line.contains("还差250金"),
        "{line}"
    );
    frame
        .hero
        .as_mut()
        .unwrap()
        .items
        .get_mut("slot1")
        .unwrap()
        .name = Some("item_pavise".into());
    r.push(frame.clone());
    let line = local(r.ask(q)).await;
    assert!(
        line.contains("炎阳纹章") && line.contains("还差325金"),
        "{line}"
    );
    frame
        .hero
        .as_mut()
        .unwrap()
        .items
        .get_mut("slot1")
        .unwrap()
        .name = Some("item_solar_crest".into());
    r.push(frame);
    let line = local(r.ask(q)).await;
    assert!(
        !line.contains("长盾") && !line.contains("炎阳纹章"),
        "{line}"
    );
}

#[test]
fn mixed_or_uncertain_drafts_keep_the_default_route() {
    let mut r = game();
    r.ctx.watch_role("3");
    let mut f = gear(1200, "slot1", "boots");
    f.hero.as_mut().unwrap().name = Some("npc_dota_hero_axe".into());
    let physical = "npc_dota_hero_drow_ranger";
    let other = "npc_dota_hero_slardar";
    for draft in [
        serde_json::json!({"team3":{"picks":[physical,physical]}}),
        serde_json::json!({"team2":{"picks":[physical]},"team3":{"picks":[physical,other]}}),
        serde_json::json!({"team3":{"picks":[physical,other,"npc_dota_hero_lion","npc_dota_hero_lina"]}}),
    ] {
        f.draft = Some(draft);
        r.push(f.clone());
        let line = r.ctx.next_purchase(&r.store, r.at(1200));
        assert!(
            line.contains("闪烁匕首") && !line.contains("伤害技能"),
            "{line}"
        );
    }
}

#[test]
fn armor_statistics_must_match_stage_and_game_mode() {
    let mut r = game();
    r.ctx.watch_role("2");
    let mut f = gear(1200, "slot1", "boots");
    f.draft = Some(
        serde_json::json!({"team3":{"picks":["npc_dota_hero_drow_ranger","npc_dota_hero_slardar"]}}),
    );
    r.push(f.clone());
    assert!(!r.ctx.next_purchase(&r.store, r.at(1200)).contains("希瓦"));
    f.map.as_mut().unwrap().clock_time = Some(1900);
    r.push(f.clone());
    let line = r.ctx.next_purchase(&r.store, r.at(1900));
    assert!(
        line.contains("希瓦") && line.contains("物理伤害技能"),
        "{line}"
    );
    f.map.as_mut().unwrap().game_mode = Some(serde_json::json!(23));
    r.push(f);
    assert!(!r.ctx.next_purchase(&r.store, r.at(1900)).contains("希瓦"));
}

fn draft_frame(names: &[&str], slot: &str, item: &str) -> GsiPayload {
    let mut f = gear(1200, slot, item);
    let picks = names
        .iter()
        .map(|n| format!("npc_dota_hero_{n}"))
        .collect::<Vec<_>>();
    f.draft = Some(serde_json::json!({"team3":{"picks":picks}}));
    f
}

#[tokio::test]
async fn detection_checks_known_opponents_slots_and_expiry() {
    let mut r = game();
    let q = "要带粉吗？";
    for (slot, item, expected) in [
        ("slot1", "boots", "参考价80金"),
        ("slot6", "dust", "背包"),
        ("stash0", "gem", "储藏处"),
        ("slot2", "dust", "主栏有显影之尘"),
        ("slot2", "gem", "主栏有真视宝石"),
    ] {
        r.push(draft_frame(&["riki", "riki"], slot, item));
        let line = local(r.ask(q)).await;
        assert!(
            line.contains("1名英雄") && line.contains(expected),
            "{line}"
        );
    }
    assert!(r.ctx.detection(&r.store, r.at(1208)).contains("过期"));
    let mut f = draft_frame(&["riki"], "slot1", "boots");
    f.player.as_mut().unwrap().team = Some("dire".into());
    r.push(f);
    let line = local(r.ask(q)).await;
    assert!(
        line.contains("信息不足") && !line.contains("80金"),
        "{line}"
    );
}

#[tokio::test]
async fn counter_build_distinguishes_control_from_recovery() {
    let mut r = game();
    r.ctx.watch_role("5");
    let q = "下一件出什么？";
    let heal = ["dazzle", "huskar"];
    r.push(draft_frame(&heal, "slot1", "boots"));
    let line = local(r.ask(q)).await;
    assert!(
        line.contains("魂之灵瓮") && line.contains("回复技能"),
        "{line}"
    );
    let both = ["lion", "shadow_shaman", "dazzle", "huskar"];
    r.push(draft_frame(&both, "slot1", "boots"));
    let line = local(r.ask(q)).await;
    assert!(
        line.contains("清莲宝珠") && line.contains("2名英雄") && line.contains("仍会生效"),
        "{line}"
    );
    r.ctx.watch_role("2");
    let line = local(r.ask(q)).await;
    assert!(
        line.contains("黑皇杖") && line.contains("指向性控制"),
        "{line}"
    );
    r.push(draft_frame(&both, "slot1", "urn_of_shadows"));
    let line = local(r.ask(q)).await;
    assert!(
        line.contains("魂之灵瓮") && line.contains("1850金"),
        "{line}"
    );
    r.push(draft_frame(&both, "slot1", "spirit_vessel"));
    assert!(local(r.ask(q)).await.contains("黑皇杖"));
    let mut f = draft_frame(&heal, "slot1", "bfury");
    f.hero.as_mut().unwrap().name = Some("npc_dota_hero_antimage".into());
    r.push(f);
    let line = local(r.ask(q)).await;
    assert!(
        line.contains("斯嘉蒂之眼") && line.contains("普攻"),
        "{line}"
    );
}

#[test]
fn one_or_ambiguous_controller_does_not_trigger_reflection() {
    let mut r = game();
    r.ctx.watch_role("4");
    for picks in [
        &["shadow_shaman", "shadow_shaman"][..],
        &["enigma", "axe"],
        &["dazzle", "dazzle"],
    ] {
        r.push(draft_frame(picks, "slot1", "boots"));
        let line = r.ctx.next_purchase(&r.store, r.at(1200));
        assert!(
            !line.contains("清莲宝珠") && !line.contains("2名英雄具备治疗"),
            "{line}"
        );
    }
}

#[tokio::test]
async fn review_reuses_the_panel_goal_and_keeps_only_this_games_measurements() {
    let mut r = game();
    r.push(point(90, 3, 0, 90));
    r.ctx.watch_role("2");
    r.push(point(300, 12, 1, 90));
    let mut at_ten = point(600, 50, 2, 90);
    at_ten.player.as_mut().unwrap().deaths = Some(3);
    r.push(at_ten);
    let mut post = point(1800, 200, 20, 90);
    post.map.as_mut().unwrap().game_state = Some(d2buddy_core::STATE_POST_GAME.into());
    post.hero = None;
    post.player.as_mut().unwrap().deaths = Some(15);
    r.push(post.clone());
    let line = local(r.take(1800).unwrap()).await;
    assert_eq!(line, r.ctx.local_review());
    assert!(
        line.contains("差距缩小了11个") && line.contains("前10分钟阵亡3次"),
        "{line}"
    );
    assert!(!line.contains("15次"));
    let panel = r.ctx.panel_state(&r.store, r.at(1800), "");
    assert_eq!(panel["clock"], "赛后复盘");
    assert_eq!(panel["goal"], "10 分钟阵亡不超过 2 次");
    assert!(
        line.contains(panel["goal"].as_str().unwrap()) && line.contains("退路"),
        "{line}"
    );
    r.finish(1800);
    r.push(post.clone());
    assert!(r.take(1800).is_none());
    assert_eq!(r.ctx.local_review(), line);
    r.push(point(10, 0, 0, 90));
    assert!(r.ctx.local_review().contains("还未收到"));
    r.ctx.watch_role("2");
    r.push(point(302, 25, 1, 90));
    r.push(post);
    assert!(!r.ctx.local_review().contains("前10分钟阵亡"));
    assert_eq!(r.ctx.panel_state(&r.store, r.at(1800), "")["goal"], "—");
}

#[test]
fn support_review_uses_deaths_without_core_benchmark() {
    let mut r = game();
    r.push(point(100, 3, 0, 80));
    r.ctx.watch_role("5");
    r.push(point(600, 12, 0, 80));
    let mut post = point(1800, 180, 0, 90);
    post.map.as_mut().unwrap().game_state = Some(d2buddy_core::STATE_POST_GAME.into());
    r.push(post);
    let line = r.ctx.local_review();
    assert!(
        line.contains("10 分钟阵亡不超过 0 次") && !line.contains("职业中位数"),
        "{line}"
    );
}

#[tokio::test]
async fn generic_rally_respects_completed_advice_and_exact_window() {
    for (first, elapsed, cancelled, expect) in [
        ("black_king_bar", 119, false, false),
        ("skadi", 119, false, false),
        ("skadi", 120, false, true),
        ("skadi", 60, true, true),
        ("bfury", 60, false, true),
    ] {
        let mut r = game();
        let frame = |t, key| {
            let mut f = gear(t, "slot1", key);
            f.hero.as_mut().unwrap().name = Some("npc_dota_hero_medusa".into());
            f
        };
        r.push(frame(1000, "boots"));
        let mut delivered = None;
        for t in 1001..=1020 {
            r.push(frame(t, first));
            if let Some(turn) = r.take(t) {
                assert!(!local(turn).await.is_empty());
                if cancelled {
                    r.queue.cancel();
                }
                r.finish(t);
                delivered = Some(t);
                break;
            }
        }
        let start = delivered.expect(first);
        for t in start + 1..start + elapsed {
            r.push(frame(t, first));
        }
        let end = start + elapsed;
        let mut f = frame(end, first);
        let extra = gear(end, "slot4", "butterfly");
        f.hero.as_mut().unwrap().items.insert(
            "slot4".into(),
            extra.hero.unwrap().items.remove("slot4").unwrap(),
        );
        r.push(f);
        let next = r.take(end);
        assert_eq!(next.is_some(), expect, "{first} {elapsed} {cancelled}");
        if let Some(turn) = next {
            assert!(local(turn).await.contains("关键装到手"));
        }
    }
}

#[test]
fn death_review_uses_only_recent_living_samples() {
    for (start, hp, gap, expected) in [
        (700, Some(80), 0, true),
        (699, Some(80), 0, false),
        (700, None, 0, false),
        (700, Some(79), 0, false),
        (700, Some(80), 5, false),
    ] {
        let mut r = game();
        let mut first = point(start, 20, 0, 80);
        first.hero.as_mut().unwrap().health_percent = hp;
        r.push(first);
        r.push(point(702, 20, 0, 60));
        let mut dead = point(703, 20, 0, 0);
        dead.hero.as_mut().unwrap().alive = Some(false);
        dead.player.as_mut().unwrap().deaths = Some(1);
        let now = r.at(703 + gap);
        r.queue.update(&mut r.ctx, &dead, &r.store, now);
        let mut post = point(710, 20, 0, 0);
        post.map.as_mut().unwrap().game_state = Some(d2buddy_core::STATE_POST_GAME.into());
        r.push(post);
        let line = r.ctx.local_review();
        assert_eq!(line.contains("80%降到60%"), expected, "{line}");
        if expected {
            assert!(line.contains("11分43秒观察到阵亡") && line.contains("无法确认死因"));
        }
    }
}

#[test]
fn death_review_reads_only_the_last_recent_living_inventory() {
    for (at, cast, charges, cd, bkb_cd, expected) in [
        (702, Some(true), Some(6), 0, 0, "魔杖有6点充能，显示可用"),
        (702, Some(false), Some(0), 0, 33, "魔杖没有充能"),
        (702, None, None, 4, 0, "魔杖冷却还剩4秒"),
        (702, Some(true), None, 0, 33, ""),
        (702, Some(false), Some(6), 0, 0, ""),
        (701, Some(true), Some(6), 0, 0, ""),
    ] {
        let mut r = game();
        r.push(point(700, 20, 0, 90));
        let mut last = point(at, 20, 0, 40);
        let slots = &mut last.hero.as_mut().unwrap().items;
        for (slot, name, cooldown) in [
            ("slot1", "black_king_bar", bkb_cd),
            ("slot2", "magic_wand", cd),
            ("slot6", "magic_stick", 9),
        ] {
            slots.insert(
                slot.into(),
                d2buddy_gsi::ItemSlot {
                    name: Some(format!("item_{name}")),
                    cooldown: Some(cooldown),
                    can_cast: cast,
                    charges,
                    ..Default::default()
                },
            );
        }
        r.push(last);
        let mut dead = gear(703, "slot1", "black_king_bar");
        let hero = dead.hero.as_mut().unwrap();
        hero.alive = Some(false);
        hero.health_percent = Some(0);
        hero.items.get_mut("slot1").unwrap().cooldown = Some(88);
        r.push(dead);
        let mut post = point(710, 20, 0, 0);
        post.map.as_mut().unwrap().game_state = Some(d2buddy_core::STATE_POST_GAME.into());
        r.push(post);
        let line = r.ctx.local_review();
        assert!(line.contains("90%降到40%"), "{line}");
        assert_eq!(
            line.contains("黑皇杖冷却还剩33秒"),
            at == 702 && bkb_cd == 33,
            "{line}"
        );
        assert_eq!(
            line.contains("黑皇杖显示可用"),
            at == 702 && bkb_cd == 0 && cast == Some(true),
            "{line}"
        );
        assert!(!line.contains("88秒") && !line.contains("魔棒"), "{line}");
        assert_eq!(line.contains("魔杖"), !expected.is_empty(), "{line}");
        assert!(line.contains(expected), "{line}");
    }
}

#[tokio::test]
async fn local_only_skips_routine_but_keeps_measurable_calls() {
    let mut r = game();
    r.ctx.local_only = true;
    for t in [1, 175, 180, 195, 299] {
        r.push(point(t, 9, 0, 90));
        assert!(r.take(t).is_none(), "unexpected reminder at {t}");
    }
    r.ask("我打中单");
    r.push(point(300, 9, 0, 90));
    let farm = local(r.take(300).unwrap()).await;
    assert!(
        farm.contains("5分钟9刀") && farm.contains("少11刀"),
        "{farm}"
    );
    r.finish(301);
    r.push(point(375, 20, 0, 90));
    let objective = local(r.take(375).unwrap()).await;
    assert!(objective.contains("智慧之龛"), "{objective}");
    r.finish(376);
    r.push(point(380, 20, 0, 90));
    assert!(r.take(380).is_none());
    let answer = local(r.ask("请详细解释这套阵容的优缺点")).await;
    assert!(answer.contains("需要 AI 模型"), "{answer}");
}

#[test]
fn desktop_buttons_request_model_with_match_context() {
    let mut r = game();
    assert!(r.ctx.panel_question("i", &r.store, r.at(120)).is_none());
    r.push(point(120, 17, 0, 90));
    for (key, question) in [("i", "下一件装备"), ("f", "发育还是跟团")] {
        let turn = r.ctx.panel_question(key, &r.store, r.at(120)).unwrap();
        assert!(turn.needs_model());
        assert!(turn.prompt.user.contains(question) && turn.prompt.user.contains("补刀17"));
    }
    assert!(r.ctx.panel_question("r", &r.store, r.at(120)).is_none());
}

#[tokio::test]
#[ignore = "sends synthetic desktop tactical and equipment prompts to the configured HTTP model"]
async fn desktop_tactics_with_text_model() -> Result<()> {
    let (store, model) = review_model()?;
    let mut r = game();
    r.store = store;
    r.push(point(370, 22, 2, 84));
    r.ask("我打五号位");
    r.push(point(375, 23, 2, 84));
    let pending = r.take(375).expect("objective reminder");
    let tactical = r.ctx.for_model(pending, &r.store);
    let item = r.ctx.panel_question("i", &r.store, r.at(375)).unwrap();
    for turn in [tactical, item] {
        assert!(turn.needs_model());
        let line = model.complete_chat(&turn.prompt).await?;
        assert!(!line.trim().is_empty() && !line.contains("Mock教练"));
        println!("[check] {line}");
    }
    Ok(())
}

#[test]
fn reject_retired_items_and_contradictory_skill_claims() {
    let mut r = game();
    r.push(frame(READY));
    let now = r.at(400);
    let store = local_store();
    let fallback = r.ctx.next_purchase(&store, now);
    assert_eq!(r.ctx.checked_line("先买圆盾。", &store, now), fallback);
    assert_eq!(
        r.ctx.purchase_answer("not_an_item|提升输出", &store, now),
        fallback
    );
    assert_eq!(
        r.ctx.purchase_answer("blink|方便先手", &store, now),
        "下一件优先闪烁匕首。方便先手"
    );
    assert!(!r
        .ctx
        .checked_line("你还没学技能", &store, now)
        .contains("没学技能"));
    let p = r.ctx.panel_question("i", &store, now).unwrap();
    assert!(p.prompt.user.contains("earth_spirit_rolling_boulder 2级"));
}
