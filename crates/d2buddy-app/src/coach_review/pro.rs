//! 固定小样本测试，更新赛事库时不依赖某英雄是否仍满足样本下限。
use super::*;
use std::time::Duration;

const BOOK: &str = r#"{
  "patch":"TEST_PATCH","source":"OpenDota Explorer",
  "profiles":{
    "npc_dota_hero_earth_spirit":{
      "mid":{
        "games":10,"matches":[1,2,3,4,5,6,7,8,9,10],
        "first":{"name":"earth_spirit_boulder_smash","games":9},
        "twice_by_third":{"name":"earth_spirit_boulder_smash","games":8},
        "items":[{"name":"bottle","games":8,"median_sec":85},
                 {"name":"non_shop","games":10,"median_sec":45}],
        "lh5":{"lower":20,"median":25},"lh10":{"lower":45,"median":52}
      },
      "safe_support":{
        "games":10,"matches":[11,12,13,14,15,16,17,18,19,20],
        "first":{"name":"nonexistent","games":10},"items":[],
        "lh5":{"lower":20,"median":25}
      }
    }
  }
}"#;

pub(super) fn store() -> MetaStore {
    let mut store = local_store();
    let data = BOOK.replace("TEST_PATCH", store.patch_version());
    store.set_lane_profiles(data.as_bytes()).unwrap();
    store
}

#[test]
fn mismatched_patches_duplicates_and_unknown_entries_never_reach_the_coach() {
    use d2buddy_meta::Lane::*;
    let mut store = store();
    let hero = "npc_dota_hero_earth_spirit";
    let mid = store.lane_profile(hero, Mid).unwrap();
    assert_eq!(mid.items.len(), 1);
    let support = store.lane_profile(hero, SafeSupport).unwrap();
    assert!(support.lh5.is_none() && support.first.is_none());
    assert!(store.set_lane_profiles(BOOK.as_bytes()).is_err());
    for invalid in [
        BOOK.replace("9,10]", "9,9]"),
        BOOK.replace("9,10]", "9]")
            .replace("\"games\":10", "\"games\":9"),
    ] {
        let data = invalid.replace("TEST_PATCH", store.patch_version());
        store.set_lane_profiles(data.as_bytes()).unwrap();
        assert!(store.lane_profile(hero, Mid).is_none());
    }
}

#[test]
fn support_role_survives_following_questions_outside_the_lane_guide() {
    let store = store();
    let mut ctx = GameContext::new(None);
    ctx.process(&pro_frame(10, 0, 100), &store);
    ctx.question("我这局打五号位辅助。", &store);
    for (q, role) in [
        ("我现在应该出什么装备？", "优势路辅助"),
        ("我现在该干什么？", "五号位"),
    ] {
        let turn = ctx.question(q, &store);
        assert!(turn.prompt.user.contains(&format!("玩家自报分工为{role}")));
        assert!(turn.prompt.user.contains("不能仅因正补少"));
    }
    ctx.question("我打4号位辅助。", &store);
    ctx.question("队友打五号位辅助。", &store);
    assert!(ctx
        .question("为什么要做视野？", &store)
        .prompt
        .user
        .contains("玩家自报分工为劣势路辅助"));
}

#[test]
fn only_the_player_can_declare_their_lane_and_change_it_for_this_game() {
    let store = store();
    let mut ctx = GameContext::new(None);
    ctx.process(&pro_frame(5, 0, 100), &store);
    for q in [
        "去帮中单吗？",
        "对面四号位在哪？",
        "我想去中路抓人",
        "我不是中单",
        "中单怎么加点？",
    ] {
        assert!(!ctx
            .question(q, &store)
            .prompt
            .user
            .contains("OpenDota 赛事参考"));
    }
    let declaration = ctx.question("我这把打中单，一级学什么？", &store);
    assert!(declaration.focus.is_none());
    assert!(declaration
        .prompt
        .user
        .contains("earth_spirit_boulder_smash 9/10场"));
    assert!(!declaration.prompt.user.contains("bottle"));
    ctx.question("队友四号位在游走", &store);
    let items = ctx.question("接下来怎么出装？", &store);
    assert!(items.prompt.user.contains("bottle") && items.prompt.user.contains("仅有2金"));
    assert!(!items.prompt.user.contains("non_shop"));
    assert!(items.prompt.user.contains("Regenerate"));
    let no_data = ctx.question("我打四号位，职业选手怎么加点？", &store);
    assert!(no_data.prompt.system.contains("缺少同位置样本"));
    assert!(no_data.prompt.user.contains("只讲加点取舍"));
    assert!(!no_data.prompt.user.contains("等队友能接应"));
    assert!(!no_data.prompt.user.contains("9/10场"));
    ctx.question("我打中单", &store);
    assert!(!ctx
        .question("现在买什么？", &store)
        .prompt
        .user
        .contains("赛事参考"));
    assert!(ctx
        .question("现在买什么？", &store)
        .prompt
        .system
        .contains("先攒钱"));
    assert!(ctx
        .question("截图看兵线，怎么对线？", &store)
        .focus
        .is_some());
    assert!(ctx
        .question("我改打四号位，怎么加点？", &store)
        .prompt
        .user
        .contains("无可匹配"));
    assert!(!ctx
        .question("补刀参考", &store)
        .prompt
        .user
        .contains("中位数"));
    ctx.question("我打二号位", &store);
    assert!(ctx
        .question("补刀参考", &store)
        .prompt
        .user
        .contains("补刀中位数25"));
    ctx.process(&frame(FRAME_POSTGAME), &store);
    ctx.process(&pro_frame(5, 0, 100), &store);
    assert!(!ctx
        .question("补刀参考", &store)
        .prompt
        .user
        .contains("中位数"));
}

#[test]
fn lane_drill_runs_only_at_matching_minutes_and_respects_safety_and_cooldowns() {
    let store = store();
    for (mode, role, hits, hp, should_coach) in [
        ("allpick", "我打中", 19, 90, true),
        ("allpick", "我打中", 20, 90, false),
        ("allpick", "我打中", 19, 25, false),
        ("turbo", "我打中", 19, 90, false),
        ("allpick", "我打五号位", 1, 90, false),
        ("allpick", "我打四号位", 1, 90, false),
        ("allpick", "帮我看中路", 1, 90, false),
    ] {
        let mut ctx = detailed(Some(mode.into()));
        let now = Instant::now();
        ctx.process_at(&pro_frame(295, hits, hp), &store, now);
        ctx.question(role, &store);
        let alerts = ctx.process_at(
            &pro_frame(300, hits, hp),
            &store,
            now + Duration::from_secs(5),
        );
        assert_eq!(
            !alerts.is_empty(),
            should_coach,
            "{mode} {role} {hits} {hp}"
        );
        if should_coach {
            assert!(alerts[0].focus.is_none() && alerts[0].prompt.user.contains("下四分位为20"));
            assert!(ctx
                .process_at(
                    &pro_frame(310, hits, hp),
                    &store,
                    now + Duration::from_secs(15)
                )
                .is_empty());
            let ten = ctx.process_at(
                &pro_frame(600, 40, hp),
                &store,
                now + Duration::from_secs(305),
            );
            assert!(ten[0].prompt.user.contains("下四分位为45"));
        }
    }
}

#[test]
fn opening_can_take_a_spoken_role_then_select_a_sample_without_capture() {
    let store = store();
    let mut ctx = detailed(None);
    let mut pre = pro_frame(-5, 0, 100);
    pre.map.as_mut().unwrap().game_state = Some("DOTA_GAMERULES_STATE_PRE_GAME".into());
    ctx.process(&pre, &store);
    let opening = ctx.process(&pro_frame(0, 0, 100), &store).unwrap();
    assert!(opening.focus.is_none());
    assert!(ctx.remember_question(
        opening.topic,
        "你这局打几号位？",
        Instant::now() + Duration::from_secs(8)
    ));
    let answer = ctx.question("二号位", &store);
    assert!(answer.focus.is_none() && answer.topic.is_none());
    assert!(answer
        .prompt
        .user
        .contains("earth_spirit_boulder_smash 9/10场"));
    assert!(answer.prompt.system.contains("不再追问"));
}
