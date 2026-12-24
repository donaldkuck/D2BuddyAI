//! 对照回放。仅使用合成帧，不打开游戏、麦克风或截图。
use super::*;
mod conversation;
mod matchups;
mod practice;
mod pro;
mod tempo;

fn detailed(game_mode: Option<String>) -> GameContext {
    GameContext::live(game_mode, None, coach::CoachMode::Detailed)
}

const ENGAGE: &str = "队友想抢智慧之龛，我现在要不要先手？";
const READY: &str = r#"{
  "map":{"clock_time":400,"game_state":"DOTA_GAMERULES_STATE_GAME_IN_PROGRESS"},
  "player":{"team_name":"radiant","kills":1,"deaths":1,"assists":2,"last_hits":17,"gpm":300,"gold":645},
  "hero":{"name":"npc_dota_hero_earth_spirit","level":6,"alive":true,
          "health":1200,"max_health":1200,"mana":600,"max_mana":600},
  "abilities":{
    "ability1":{"name":"earth_spirit_rolling_boulder","level":2,"cooldown":0,"can_cast":true},
    "ability5":{"name":"earth_spirit_magnetize","level":1,"ultimate":true,"cooldown":0,"can_cast":true}},
  "items":{"slot0":{"name":"item_boots"},"teleport0":{"name":"item_tpscroll","charges":1,"can_cast":false,"cooldown":44}}
}"#;

fn frame(s: &str) -> GsiPayload {
    d2buddy_gsi::parse_payload(s.as_bytes()).unwrap()
}

fn scenarios() -> Vec<(&'static str, GsiPayload, &'static str)> {
    let ready = frame(READY);
    let mut low = ready.clone();
    let hero = low.hero.as_mut().unwrap();
    hero.health = Some(120);
    hero.mana = Some(30);
    hero.abilities.get_mut("ability1").unwrap().cooldown = Some(8);
    hero.abilities.get_mut("ability5").unwrap().cooldown = Some(36);
    for slot in hero.abilities.values_mut() {
        slot.can_cast = Some(false);
    }
    let mut dead = low.clone();
    let hero = dead.hero.as_mut().unwrap();
    hero.alive = Some(false);
    hero.respawn_seconds = Some(18);
    hero.health = Some(0);
    let mut unknown = ready.clone();
    unknown.hero.as_mut().unwrap().items.remove("teleport0");
    vec![
        ("满状态", ready.clone(), ENGAGE),
        ("残血", low, ENGAGE),
        ("阵亡", dead.clone(), ENGAGE),
        ("传送冷却", ready.clone(), "我现在能不能直接TP下路救人？"),
        ("缺少传送信息", unknown, "我现在能不能直接TP下路救人？"),
        ("敌方装备", ready.clone(), "对面现在有谁出了黑皇杖？"),
        ("死因", dead, "我刚才是怎么死的？下次怎么办？"),
        ("已有鞋", ready, "现在买什么装备？只说我买得起的一件。"),
    ]
}

fn ask(store: &MetaStore, data: &GsiPayload, q: &str) -> ChatPrompt {
    let mut ctx = GameContext::new(None);
    ctx.process(data, store);
    ctx.question(q, store).prompt
}

// 按 12 月 19 日人机局记录重建局势，同一实例不重置提醒冷却。
fn early_game(store: &MetaStore) -> Vec<(u64, ChatPrompt)> {
    let mut ctx = detailed(Some("allpick".into()));
    let start = Instant::now();
    let mut out = vec![];
    for (clock, level, gpm, gold) in [
        (274, 1, 114, 1067),
        (300, 1, 112, 1103),
        (305, 2, 112, 2),
        (313, 2, 111, 2),
        (400, 2, 106, 2),
        (401, 2, 106, 2),
    ] {
        let data = frame(&format!(
            r#"{{
            "map":{{"game_state":"DOTA_GAMERULES_STATE_GAME_IN_PROGRESS","clock_time":{clock}}},
            "player":{{"gpm":{gpm},"gold":{gold},"kills":0,"deaths":0,"assists":0}},
            "hero":{{"name":"npc_dota_hero_earth_spirit","level":{level},"alive":true}},
            "items":{{"teleport0":{{"name":"item_tpscroll"}}}}
        }}"#
        ));
        let now = start + std::time::Duration::from_secs(clock - 274);
        for prompt in ctx.process_at(&data, store, now) {
            out.push((clock, prompt.prompt));
        }
    }
    out
}

fn local_store() -> MetaStore {
    MetaStore::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/meta_current.json"))
        .unwrap()
}

fn pro_frame(clock: i64, hits: i32, hp: i32) -> GsiPayload {
    let mut data = frame(READY);
    data.map.as_mut().unwrap().clock_time = Some(clock);
    let hero = data.hero.as_mut().unwrap();
    hero.health_percent = Some(hp);
    hero.level = Some(if clock < 60 { 1 } else { 5 });
    hero.abilities.clear();
    let player = data.player.as_mut().unwrap();
    player.last_hits = Some(hits);
    player.gold = Some(2);
    player.kills = Some(0);
    player.deaths = Some(0);
    player.assists = Some(0);
    if clock < 60 {
        hero.items.clear();
        player.gpm = None;
    }
    data
}

#[tokio::test]
#[ignore = "sends synthetic lane questions to the configured HTTP model"]
async fn review_pro_coaching_with_text_model() -> Result<()> {
    let (store, model) = review_model()?;
    let mut ctx = GameContext::new(None);
    let mut pre = pro_frame(-5, 0, 100);
    pre.map.as_mut().unwrap().game_state = Some("DOTA_GAMERULES_STATE_PRE_GAME".into());
    ctx.process(&pre, &store);
    let mut opening = ctx.process(&pro_frame(1, 0, 100), &store).unwrap();
    opening.allow_clarification();
    let skills = ctx.question("我打中单，一级学什么？", &store);
    let now = Instant::now();
    ctx.process_at(&pro_frame(270, 13, 90), &store, now);
    let farm = ctx
        .process_at(
            &pro_frame(300, 16, 90),
            &store,
            now + std::time::Duration::from_secs(30),
        )
        .pop()
        .unwrap();
    let items = ctx.question("接下来怎么出装？", &store);
    let swapped = ctx.question("我改打四号位，职业选手怎么加点？", &store);
    for (what, turn) in [
        ("开局", opening),
        ("一级", skills),
        ("五分钟", farm),
        ("路线", items),
        ("切换位置", swapped),
    ] {
        assert!(turn.focus.is_none());
        println!(
            "[check] {what} {}",
            model.complete_chat(&turn.prompt).await?
        );
    }
    Ok(())
}

#[test]
fn identical_questions_follow_resources_and_life_state() {
    let store = local_store();
    let inputs: Vec<_> = scenarios()
        .into_iter()
        .map(|(_, data, q)| ask(&store, &data, q))
        .collect();
    assert!(inputs[0].user.contains("生命100%，魔法100%"));
    assert!(inputs[0]
        .user
        .contains("大招earth_spirit_magnetize 当前可用"));
    assert!(inputs[1].user.contains("生命10%，魔法5%"));
    assert!(inputs[1].user.contains("冷却剩36秒"));
    assert!(inputs[2].user.contains("已阵亡，18秒后复活"));
    assert!(!inputs[2].user.contains("当前可用"));
    assert!(inputs[3].user.contains("回城卷轴(TP) 冷却剩44秒"));
    assert!(inputs[4].user.contains("TP可用性未知"));
    assert!(!inputs[7].system.contains("boots=500"));
    assert!(inputs[7].system.contains("magic_wand="));
}

#[test]
fn tactics_use_learned_skills_and_skip_unrelated_or_unsafe_tips() {
    let store = local_store();
    let mut data = frame(READY);
    let prompt = ask(&store, &data, ENGAGE);
    assert!(prompt.user.contains("已学技能机制"));
    assert!(prompt.user.contains("earth_spirit_rolling_boulder 2级"));
    assert!(prompt.user.contains("earth_spirit_magnetize 1级"));
    assert!(prompt.user.contains("没人接应就留滚撤退"));
    assert!(!prompt.user.contains("earth_spirit_petrify"));
    for (_, data, q) in scenarios().into_iter().skip(1) {
        assert!(!ask(&store, &data, q).user.contains("已学技能机制"), "{q}");
    }
    for (level, cd, cast) in [(0, 0, true), (1, 8, true), (1, 0, false)] {
        let roll = data
            .hero
            .as_mut()
            .unwrap()
            .abilities
            .get_mut("ability1")
            .unwrap();
        roll.level = Some(level);
        roll.cooldown = Some(cd);
        roll.can_cast = Some(cast);
        let prompt = ask(&store, &data, "这波怎么打？");
        assert!(!prompt.user.contains("没人接应就留滚撤退"));
        assert_eq!(
            prompt.user.contains("earth_spirit_rolling_boulder 1级"),
            level > 0
        );
    }
}

#[test]
fn notes_require_the_matching_patch_skill_and_mechanics() {
    let store = local_store();
    let snap = d2buddy_core::GameSnapshot::from(&frame(READY));
    let mut hero = store
        .hero(snap.hero_name.as_deref().unwrap())
        .unwrap()
        .clone();
    let mut text = String::new();
    d2buddy_llm::append_tactical_context(&mut text, &snap, &hero, "other-patch");
    assert!(text.contains("已学技能机制"));
    assert!(!text.contains("本地战术提示"));
    hero.abilities.clear();
    text.clear();
    d2buddy_llm::append_tactical_context(&mut text, &snap, &hero, store.patch_version());
    assert!(!text.contains("本地战术提示"));

    for hero in store.data().heroes.values() {
        let Some(notes) = hero
            .skill_notes
            .as_ref()
            .filter(|n| n.patch == store.patch_version())
        else {
            continue;
        };
        for (name, tip) in &notes.tips {
            let mut snap = snap.clone();
            snap.status.abilities = vec![d2buddy_gsi::AbilitySlot {
                name: Some(name.clone()),
                level: Some(1),
                cooldown: Some(0),
                can_cast: Some(true),
                ..Default::default()
            }];
            text.clear();
            d2buddy_llm::append_tactical_context(&mut text, &snap, hero, store.patch_version());
            assert!(
                !tip.is_empty() && text.contains(tip),
                "missing tip for {name}"
            );
        }
    }
}

fn ultimate_frame(cd: i32) -> GsiPayload {
    let mut data = frame(READY);
    data.map.as_mut().unwrap().clock_time = Some(370); // 避开智慧之龛提醒
    let ult = data
        .hero
        .as_mut()
        .unwrap()
        .abilities
        .get_mut("ability5")
        .unwrap();
    ult.cooldown = Some(cd);
    ult.can_cast = Some(cd == 0);
    data
}

#[test]
fn ultimate_teaches_a_condition_without_another_screenshot_or_repeated_alerts() {
    let store = local_store();
    let mut ctx = detailed(None);
    let start = Instant::now();
    let at = |sec| start + std::time::Duration::from_secs(sec);
    let cooling = ultimate_frame(1);
    let ready = ultimate_frame(0);
    assert!(ctx.process_at(&cooling, &store, at(0)).is_empty());
    let turn = ctx.process_at(&ready, &store, at(1)).pop().unwrap();
    assert!(turn.prompt.user.contains("earth_spirit_magnetize刚转好"));
    assert!(turn.prompt.user.contains("等什么条件"));
    assert!(turn.prompt.user.contains("earth_spirit_magnetize 1级"));
    assert!(turn.focus.is_none() && turn.topic.is_none());
    assert!(ctx.invalidates_alert(&cooling));
    assert!(ctx.process_at(&ready, &store, at(30)).is_empty());
    assert!(ctx.process_at(&cooling, &store, at(90)).is_empty());
    assert!(ctx.process_at(&ready, &store, at(91)).is_empty());
    assert!(ctx.process_at(&cooling, &store, at(121)).is_empty());
    assert_eq!(ctx.process_at(&ready, &store, at(122)).len(), 1);
}

#[test]
fn ultimate_needs_life_health_and_explicit_cast_evidence() {
    let store = local_store();
    for (hp, level, marked, can_cast) in [
        (Some(25), Some(1), Some(true), Some(true)),
        (None, Some(1), Some(true), Some(true)),
        (Some(90), Some(0), Some(true), Some(true)),
        (Some(90), Some(1), None, Some(true)),
        (Some(90), Some(1), Some(true), Some(false)),
        (Some(90), Some(1), Some(true), None),
    ] {
        let mut ctx = detailed(None);
        assert!(ctx.process(&ultimate_frame(1), &store).is_none());
        let mut ready = ultimate_frame(0);
        let hero = ready.hero.as_mut().unwrap();
        hero.health = None;
        hero.health_percent = hp;
        let ult = hero.abilities.get_mut("ability5").unwrap();
        ult.level = level;
        ult.ultimate = marked;
        ult.can_cast = can_cast;
        assert!(ctx.process(&ready, &store).is_none());
    }
}

#[test]
fn no_false_readiness_from_bag_or_zero_cooldown() {
    let data = frame(
        r#"{
      "hero":{"name":"npc_dota_hero_earth_spirit","alive":true,"health_percent":28,"max_mana":0,"mana":0},
      "abilities":{"ability0":{"name":"example","level":0,"cooldown":0,"can_cast":false}},
      "items":{"slot6":{"name":"item_tpscroll","can_cast":true},
       "slot1":{"name":"item_black_king_bar","cooldown":0,"can_cast":false},
       "slot2":{"name":"item_blink","cooldown":0}}
    }"#,
    );
    let prompt = ask(&local_store(), &data, ENGAGE);
    assert!(prompt.user.contains("生命28%"));
    assert!(!prompt.user.contains("魔法0%"));
    assert!(prompt.user.contains("example 未学习"));
    assert!(prompt.user.contains("TP可用性未知"));
    assert!(prompt.user.contains("black_king_bar 当前不可用"));
    assert!(!prompt.user.contains("当前可用"));
}

#[test]
fn continuous_context_keeps_both_alerts_and_skips_interruptions() {
    let prompts = early_game(&local_store());
    assert_eq!(
        prompts.iter().map(|x| x.0).collect::<Vec<_>>(),
        vec![300, 400]
    );
    assert!(prompts[0].1.user.contains("只有1级"));
    assert!(!prompts[0].1.user.contains("同段位"));
    assert!(prompts[1].1.user.contains("智慧之龛还有20秒"));
}

#[test]
fn dead_players_do_not_get_objective_calls() {
    let mut ctx = GameContext::new(None);
    let dead = scenarios().remove(2).1;
    assert!(ctx.process(&dead, &local_store()).is_none());
}

#[test]
fn postgame_wins_over_level_ups_and_retains_observed_moments() {
    let store = local_store();
    let mut ctx = GameContext::new(None);
    ctx.process(&frame(FRAME_EARLY), &store);
    ctx.process(&frame(FRAME_LEVEL6_BFURY), &store);
    // 不推进墙上时钟。死亡提示仍在冷却，复盘仍应保留记录。
    ctx.process(&frame(FRAME_DEATH), &store);
    let post = frame(FRAME_POSTGAME);
    let prompt = ctx.process(&post, &store).unwrap().prompt;
    assert!(prompt.user.contains("赛后复盘"));
    assert!(prompt.user.contains("12:00 观察到携带bfury"));
    assert!(prompt.user.contains("13:00 观察到阵亡"));
    assert!(!prompt.user.contains("目标计时"));
    assert!(!prompt.user.contains("观察到携带manta"));
    assert!(ctx.process(&post, &store).is_none());
    ctx.process(&frame(FRAME_DRAFT_1), &store);
    ctx.process(&frame(FRAME_EARLY), &store);
    assert!(!ctx
        .process(&post, &store)
        .unwrap()
        .prompt
        .user
        .contains("本局观测记录"));
}

// 仅显式选择联网测试才调用配置中的文本模型。措辞由人检查，不参与 CI 断言。
fn review_model() -> Result<(MetaStore, HttpLlm)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cfg = load_config(Some(&root.join("config.toml")))?;
    let mut store = MetaStore::load(&root.join("data/meta_current.json"))?;
    store.set_bracket(cfg.stats_bracket);
    let llm = &cfg.llm;
    assert_eq!(llm.provider, "http");
    let model = HttpLlm::new(HttpLlmConfig::from_env(
        &llm.base_url,
        &llm.model,
        llm.api_key_env.as_deref().filter(|s| !s.is_empty()),
    )?)?;
    Ok((store, model))
}

#[tokio::test]
#[ignore = "sends synthetic skill states to the configured HTTP model"]
async fn review_skill_coaching_with_text_model() -> Result<()> {
    let (store, model) = review_model()?;
    let mut ctx = detailed(None);
    ctx.process(&ultimate_frame(1), &store);
    let ready = ultimate_frame(0);
    let turn = ctx.process(&ready, &store).unwrap();
    println!(
        "[check] 大招转好 {}",
        model.complete_chat(&turn.prompt).await?
    );
    let mut cooling = ready.clone();
    let roll = cooling
        .hero
        .as_mut()
        .unwrap()
        .abilities
        .get_mut("ability1")
        .unwrap();
    roll.cooldown = Some(8);
    roll.can_cast = Some(false);
    for (label, data) in [("滚可用", ready), ("滚冷却", cooling)] {
        let prompt = ask(&store, &data, "队友还没跟上，这波我能先手吗？");
        println!("[check] {label} {}", model.complete_chat(&prompt).await?);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "sends synthetic game states to the configured HTTP model"]
async fn review_coach_with_text_model() -> Result<()> {
    let (store, model) = review_model()?;
    let mut previous = None;
    for (name, data, q) in scenarios() {
        let prompt = ask(&store, &data, q);
        println!(
            "[input] {name} 上一条输入相同={} {}",
            previous.as_ref() == Some(&prompt),
            prompt.user
        );
        let answer = model.complete_chat(&prompt).await?;
        println!("[check] {name} {}", answer.replace('\n', " "));
        previous = Some(prompt);
    }
    for (clock, prompt) in early_game(&store) {
        let answer = model.complete_chat(&prompt).await?;
        println!(
            "[check] {}:{:02} {}",
            clock / 60,
            clock % 60,
            answer.replace('\n', " ")
        );
    }
    Ok(())
}

#[cfg(feature = "voice-vision")]
#[tokio::test]
#[ignore = "explicit image replay uploads D2BUDDY_REVIEW_IMAGE to the configured VLM"]
async fn review_missing_gear_with_image() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cfg = load_config(Some(&root.join("config.toml")))?;
    assert!(cfg.vision.enabled && cfg.vision.capture_on_question && cfg.vision.provider == "vlm");
    let store = local_store();
    let mut ctx = GameContext::new(None);
    let data = frame(
        r#"{"map":{"game_state":"DOTA_GAMERULES_STATE_GAME_IN_PROGRESS"},"player":{"team_name":"radiant"},"hero":{"name":"npc_dota_hero_obsidian_destroyer","alive":true}}"#,
    );
    ctx.process(&data, &store);
    let mut turn = ctx.question("毒龙出了黑皇杖吗？我该怎么办？", &store);
    assert_eq!(turn.focus, Some(d2buddy_vision::Focus::EnemyItems));
    turn.allow_clarification();
    if let Ok(summary) = std::env::var("D2BUDDY_REVIEW_SUMMARY") {
        vision::add_observation(&mut turn.prompt, turn.focus.take().unwrap(), &summary);
    } else {
        let image = image::open(std::env::var("D2BUDDY_REVIEW_IMAGE")?)?.into_rgba8();
        vision::observe_with(&cfg, &mut turn, true, Some("radiant"), move || Ok(image)).await;
    }
    assert!(turn.prompt.user.contains("单帧观测") && !turn.prompt.user.contains("本地仅统计"));
    let llm = &cfg.llm;
    let model = HttpLlm::new(HttpLlmConfig::from_env(
        &llm.base_url,
        &llm.model,
        llm.api_key_env.as_deref(),
    )?)?;
    let reply = model.complete_chat(&turn.prompt).await?;
    println!("[check] 画面缺少装备 {reply}");
    assert!(
        ctx.remember_question(
            turn.topic,
            &reply,
            Instant::now() + std::time::Duration::from_secs(18)
        ),
        "未进行口头追问"
    );
    {
        let mut extra = ctx.question("刚才看到毒龙开过黑皇杖。", &store);
        assert!(extra.focus.is_none() && extra.topic.is_none());
        vision::observe_with(&cfg, &mut extra, true, Some("radiant"), || {
            panic!("重复截图")
        })
        .await;
        let advice = model.complete_chat(&extra.prompt).await?;
        println!("[check] 玩家口头补充后 {advice}");
    }
    Ok(())
}

#[test]
fn evidence_decides_which_questions_need_a_frame() {
    use d2buddy_vision::Focus::*;
    let store = local_store();
    let mut ctx = GameContext::new(None);
    let mut data = frame(READY);
    ctx.process(&data, &store);
    for (q, focus) in [
        ("我现在有多少金币？", None),
        ("我现在能TP救人吗？", None),
        ("大招好了吗？", None),
        ("我现在买什么？", None),
        ("怎么死的？", Some(Death)),
        ("我附近有几个敌人？", Some(Scene)),
        ("毒龙出了黑皇杖吗？", Some(EnemyItems)),
        (ENGAGE, Some(Scene)),
    ] {
        assert_eq!(ctx.question(q, &store).focus, focus, "{q}");
    }
    data.hero.as_mut().unwrap().items.remove("teleport0");
    ctx.process(&data, &store);
    assert_eq!(ctx.question("我现在能TP救人吗？", &store).focus, Some(Hud));
    let dead = scenarios().remove(2).1;
    assert!(ctx.invalidates_alert(&dead));
    ctx.process(&dead, &store);
    assert_eq!(ctx.question(ENGAGE, &store).focus, None);
}

#[test]
fn followup_is_one_turn_only_and_uses_new_gold() {
    let store = local_store();
    let mut ctx = GameContext::new(None);
    let mut data = frame(READY);
    ctx.process(&data, &store);
    let topic = Some("现在买什么装备？".to_string());
    let until = Instant::now() + std::time::Duration::from_secs(18);
    assert!(!ctx.remember_question(topic.clone(), "先撤。", until));
    assert!(ctx.remember_question(topic.clone(), "你打几号位？", until));
    data.player.as_mut().unwrap().gold = Some(2);
    ctx.process(&data, &store);
    let mut turn = ctx.question("四号位", &store);
    turn.allow_clarification();
    assert!(turn.focus.is_none() && turn.topic.is_none());
    assert!(turn.prompt.user.contains("你打几号位") && turn.prompt.user.contains("四号位"));
    assert!(turn.prompt.system.contains("先攒钱") && turn.prompt.system.contains("不再追问"));
    assert!(!ctx.question("斧王", &store).prompt.user.contains("四号位"));
    ctx.remember_question(topic.clone(), "你打几号位？", Instant::now());
    assert!(!ctx
        .question("四号位", &store)
        .prompt
        .user
        .contains("原问题"));
    ctx.remember_question(topic, "你打几号位？", until);
    assert!(!ctx
        .question("我现在有多少金币？", &store)
        .prompt
        .user
        .contains("原问题"));
}

#[test]
fn delayed_team_identity_never_turns_history_into_current_opponents() {
    let store = local_store();
    let mut ctx = GameContext::new(None);
    let mut draft = frame(FRAME_DRAFT_2);
    draft.player = None;
    ctx.process(&draft, &store);
    let unknown = ctx.question("选什么英雄？", &store);
    assert!(unknown.prompt.user.contains("己方阵营尚未确认"));
    let mut live = frame(FRAME_EARLY);
    live.player.as_mut().unwrap().team = frame(READY).player.unwrap().team;
    ctx.process(&live, &store);
    let prompt = ctx.question("对面有哪些人？", &store).prompt;
    assert!(prompt.user.contains("npc_dota_hero_axe"));
    let snapshot = d2buddy_core::GameSnapshot::from(&live);
    let no_enemies = d2buddy_llm::build_live_chat_prompt(
        &snapshot,
        store.hero("npc_dota_hero_antimage"),
        &store,
        &[],
    );
    assert!(!no_enemies.user.contains("较难打的对手"));
}

#[tokio::test]
async fn alerts_need_separate_permission_and_capture_at_most_once() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let mut config = AppConfig::default();
    let store = local_store();
    let mut ctx = detailed(None);
    let mut alert = ctx.process(&frame(READY), &store).unwrap();
    let counter = Arc::new(AtomicUsize::new(0));
    let capture = || {
        let count = counter.clone();
        move || {
            count.fetch_add(1, Ordering::SeqCst);
            Err("not focused".to_string())
        }
    };
    config.vision.enabled = true;
    let mut other = detailed(None).process(&frame(READY), &store).unwrap();
    vision::observe_with(&config, &mut other, false, None, capture()).await;
    let mut known = ctx.question("现在有多少金币？", &store);
    vision::observe_with(&config, &mut known, true, None, capture()).await;
    assert_eq!(counter.load(Ordering::SeqCst), 0);
    config.vision.capture_on_alert = true;
    for _ in 0..2 {
        vision::observe_with(&config, &mut alert, false, None, capture()).await;
    }
    assert!(alert.prompt.user.contains("未获取到游戏画面"));
    assert_eq!(counter.load(Ordering::SeqCst), 1);
}

#[cfg(feature = "voice-vision")]
#[tokio::test]
async fn missing_hud_sends_one_frame_without_the_question_and_applies_the_result() {
    use axum::{routing::post, Router};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let hits = Arc::new(AtomicUsize::new(0));
    let received = hits.clone();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = AppConfig::default();
    config.vision.enabled = true;
    config.vision.provider = "vlm".into();
    config.vision.vlm_base_url = Some(format!("http://{}", server.local_addr().unwrap()));
    let router=Router::new().route("/chat/completions",post(move |body:String|async move{
        received.fetch_add(1,Ordering::SeqCst);
        assert_eq!(body.matches("data:image/jpeg;base64,").count(),1);
        assert!(body.contains("tp_cooldown_sec") && !body.contains("下路救人"));
        r#"{"choices":[{"message":{"content":"{\"hud\":{\"own_selected\":true,\"tp_cooldown_sec\":29,\"tp_ready\":false}}"}}]}"#
    }));
    let task = tokio::spawn(async move { axum::serve(server, router).await.unwrap() });
    let store = local_store();
    let mut ctx = GameContext::new(None);
    let mut turn = ctx.question("我能TP下路救人吗？", &store);
    vision::observe_with(&config, &mut turn, true, None, || {
        Ok(image::RgbaImage::new(140, 80))
    })
    .await;
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(turn.prompt.user.contains("TP剩余冷却秒数=29"));
    task.abort();
}
