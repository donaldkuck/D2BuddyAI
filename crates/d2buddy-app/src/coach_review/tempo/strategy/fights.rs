//! 合成分阶段案例。不使用网络、模型或外部录像。
use super::*;
use serde_json::json;

fn encounters() -> (MetaStore, serde_json::Value) {
    let mut store = local_store();
    let ids: Vec<_> = (1..=26).collect();
    let lanes = json!({"patch":store.patch_version(),"source":"OpenDota Explorer","profiles":{
        "npc_dota_hero_earth_spirit":{"mid":{"games":26,"matches":ids,"items":[]}}
    }});
    store
        .set_lane_profiles(&serde_json::to_vec(&lanes).unwrap())
        .unwrap();
    let matches: Vec<_> = ids.iter().map(|id|json!({
        "id":id,"start":100,"duration":2200,"cases":[
            {"at":1000,"score":[5,2],"burst":[3,1],"towers_lost":[0,0],"roshan":[0,0],"wards":[1,0]},
            {"at":1199,"score":[10,10],"burst":[1,1],"towers_lost":[0,1],"roshan":[0,0],"wards":[1,1]},
            {"at":1300,"score":[11,13],"burst":[1,3],"towers_lost":[1,0],"roshan":[0,1],"wards":[0,1]},
            {"at":1400,"score":[13,15],"burst":[2,2],"towers_lost":[0,0],"roshan":[0,0],"wards":[1,0]}
        ]
    })).collect();
    let book = json!({"version":1,"patch":store.patch_version(),"source":"OpenDota Explorer",
        "from":1,"cutoff":2400,"matches":matches});
    store
        .set_fights(&serde_json::to_vec(&book).unwrap())
        .unwrap();
    (store, book)
}

#[test]
fn samples_are_per_match_per_stage_and_not_from_the_current_game() {
    let (mut store, book) = encounters();
    assert_eq!(store.fight_counts(), (26, 52, 52));
    for t in [599, 2100] {
        assert!(store.fight_stats(t, None).is_none());
        assert!(store.trade_stats(t, None).is_none());
    }
    for t in [1200, 2099] {
        let f = store.fight_stats(t, Some("2")).unwrap();
        assert_eq!((f.games, f.enemy_tower, f.roshan, f.ward), (25, 25, 25, 25));
        assert_eq!((f.own_tower, f.enemy_roshan, f.both_sides), (0, 0, 0));
        let l = store.loser_fight_stats(t, Some("2")).unwrap();
        assert_eq!(
            (l.games, l.own_tower, l.enemy_tower, l.enemy_roshan, l.ward),
            (25, 25, 0, 25, 0)
        );
        let tr = store.trade_stats(t, Some("2")).unwrap();
        assert_eq!(
            (
                tr.games,
                tr.sides,
                tr.own_tower,
                tr.roshan,
                tr.ward,
                tr.both_sides
            ),
            (25, 50, 0, 0, 25, 0)
        );
    }
    let tr = store.trade_stats(1199, Some("2")).unwrap();
    assert_eq!(
        (
            tr.games,
            tr.sides,
            tr.own_tower,
            tr.roshan,
            tr.ward,
            tr.both_sides
        ),
        (25, 50, 25, 0, 50, 0)
    );
    let f = store.fight_stats(1000, Some("2")).unwrap();
    assert_eq!((f.games, f.enemy_tower, f.ward), (25, 0, 25));
    let l = store.loser_fight_stats(1000, Some("2")).unwrap();
    assert_eq!((l.games, l.own_tower, l.ward), (25, 0, 0));
    for (path, value) in [
        ("/patch", json!("old")),
        ("/source", json!("other")),
        ("/cutoff", json!(2299)),
        ("/matches/1/id", json!(1)),
        ("/matches/1/id", json!(99)),
        ("/matches/1/cases/2/at", json!(1201)),
        ("/matches/1/cases/1/roshan", json!([1, 1])),
    ] {
        let mut invalid = book.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(
            store
                .set_fights(&serde_json::to_vec(&invalid).unwrap())
                .is_err(),
            "{path}"
        );
    }
    let mut small = book;
    small["matches"].as_array_mut().unwrap().pop();
    store
        .set_fights(&serde_json::to_vec(&small).unwrap())
        .unwrap();
    assert!(store.fight_stats(1200, Some("2")).is_none());
    assert!(store.loser_fight_stats(1200, Some("2")).is_none());
    assert!(store.trade_stats(1400, Some("2")).is_none());
}

fn after_fight() -> Replay {
    let mut r = game();
    r.store = encounters().0;
    r
}

#[tokio::test]
async fn team_direction_guides_but_does_not_trigger_alone() {
    for (ours, theirs, expected) in [(3, 1, "敌塔"), (1, 3, "清塔下的兵"), (2, 0, "")] {
        let mut r = after_fight();
        for t in 1260..=1317 {
            let delta = i32::from(t >= 1301);
            let mut f = scored(t, 10 + ours * delta, 9 + theirs * delta);
            if expected.is_empty() {
                f.player.as_mut().unwrap().kills = Some(0);
            }
            r.push(f);
            if t < 1317 || expected.is_empty() {
                assert!(r.take(t).is_none());
            }
        }
        if !expected.is_empty() {
            let mut turn = r.take(1317).unwrap();
            turn.focus.take();
            let advice = local(turn).await;
            assert!(
                advice.contains(expected) && !advice.contains("肉山"),
                "{advice}"
            );
        }
    }
}

#[tokio::test]
async fn historical_answer_is_local_and_live_context_expires() {
    let mut r = after_fight();
    for t in 1260..=1316 {
        r.push(scored(t, 10 + 2 * i32::from(t >= 1301), 9));
    }
    let text = "这波打完团怎么换资源？";
    assert!(!r.ask(text).prompt.user.contains("全图比分最近"));
    r.push(scored(1317, 12, 9));
    let reply = local(r.ask("职业选手打赢团后推塔还是打盾？")).await;
    assert!(reply.contains("26场") && reply.contains("肉山"), "{reply}");
    let prompt = r.ask(text).prompt;
    assert!(prompt.user.contains("己方净多拿") && prompt.system.contains("不能断言团战胜负"));
    assert!(!prompt.user.contains("towers_lost"));
    assert!(!r
        .ask("下一件装备怎么出")
        .prompt
        .user
        .contains("全图比分最近"));
    for t in 1318..=1332 {
        r.push(scored(t, 12, 9));
    }
    assert!(!r.ask(text).prompt.user.contains("全图比分最近"));
}

#[test]
fn gaps_and_resets_discard_past_scores() {
    for case in [
        "gap",
        "rollback",
        "turbo",
        "unknown",
        "miss",
        "opposite",
        "new_match",
        "low",
    ] {
        let mut r = after_fight();
        for t in 1260..=1317 {
            if case == "gap" && (1280..1292).contains(&t) {
                continue;
            }
            let mut f = scored(t, 10 + 2 * i32::from(t >= 1301), 9);
            let m = f.map.as_mut().unwrap();
            match case {
                "rollback" if t == 1292 => m.dire_score = Some(8),
                "turbo" => m.game_mode = Some(json!(23)),
                "unknown" => f.player.as_mut().unwrap().team = None,
                "miss" if t == 1292 => m.radiant_score = None,
                "opposite" => f.player.as_mut().unwrap().team = Some("dire".into()),
                "new_match" => m.matchid = Some(if t >= 1295 { "222" } else { "111" }.to_owned()),
                "low" => f.hero.as_mut().unwrap().health_percent = Some(39),
                _ => {}
            }
            r.push(f);
        }
        let prompt = r.ask("刚打完团该去哪").prompt;
        assert_eq!(
            prompt.user.contains("全图比分最近"),
            case == "opposite",
            "{case}"
        );
        if case == "opposite" {
            assert!(prompt.user.contains("对方净多拿"));
        }
    }
}

#[tokio::test]
async fn actual_book_matches_team_questions_without_hero_assumptions() {
    let mut r = game();
    r.store = local_store();
    r.push(point(1420, 50, 3, 90));
    let Some(f) = r.store.fight_stats(1420, None) else {
        return;
    };
    let Some(loser) = r.store.loser_fight_stats(1420, None) else {
        return;
    };
    let Some(trade) = r.store.trade_stats(1420, None) else {
        return;
    };
    for (q, expected) in [
        (
            "职业选手打赢团后一般推塔还是打盾？",
            format!("{}场对面掉塔", f.enemy_tower),
        ),
        (
            "高手打输团怎么止损？",
            format!("{}场对面拿到肉山", loser.enemy_roshan),
        ),
        (
            "职业比赛团战后怎么换资源？",
            format!("只有{}场", trade.both_sides),
        ),
        (
            "职业选手打赢团后怎么换资源？",
            format!("{}场自己也掉塔", f.own_tower),
        ),
        (
            "高水平玩家打赢团后怎么做视野？",
            format!("{}场插了侦查眼", f.ward),
        ),
    ] {
        let answer = local(r.ask(q)).await;
        println!("{q} {answer}");
        assert!(answer.contains(&expected), "{answer}");
    }
}
