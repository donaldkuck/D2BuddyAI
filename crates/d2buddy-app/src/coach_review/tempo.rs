//! 连续帧回放。游戏时间和到达时间分开控制，不启动网络、模型或音频设备。
use super::*;
use coach::{AlertQueue, Turn};
use std::time::Duration;
mod strategy;

struct Replay {
    ctx: GameContext,
    queue: AlertQueue,
    store: MetaStore,
    start: Instant,
}

fn point(t: i64, hits: i32, denies: i32, hp: i32) -> GsiPayload {
    let mut data = pro_frame(t, hits, hp);
    data.player.as_mut().unwrap().denies = Some(denies);
    data
}

impl Replay {
    fn new() -> Self {
        Self::with_context(detailed(None))
    }

    fn with_context(ctx: GameContext) -> Self {
        Self {
            ctx,
            queue: AlertQueue::default(),
            store: pro::store(),
            start: Instant::now(),
        }
    }

    fn at(&self, t: i64) -> Instant {
        self.start + Duration::from_secs(t as u64)
    }

    fn push(&mut self, data: GsiPayload) -> bool {
        let now = self.at(data.map.as_ref().unwrap().clock_time.unwrap());
        self.queue.update(&mut self.ctx, &data, &self.store, now)
    }

    fn take(&mut self, t: i64) -> Option<Turn> {
        self.queue.start(&self.ctx, self.at(t))
    }

    fn finish(&mut self, t: i64) {
        let now = self.at(t);
        self.queue.complete(&mut self.ctx, now);
    }

    fn ask(&mut self, text: &str) -> Turn {
        self.ctx.question(text, &self.store)
    }

    fn open(&mut self, role: &str, added: i32) {
        self.push(point(119, 10, 2, 90));
        self.ask(role);
        for t in 120..=180 {
            self.push(point(t, 10 + (t as i32 - 120) * added / 60, 2, 90));
        }
    }
}

async fn local(turn: Turn) -> String {
    assert!(turn.focus.is_none());
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let line = turn.stream(&UnconfiguredLlm, tx).await.unwrap();
    assert_eq!(rx.recv().await, Some(line.clone()));
    assert_eq!(rx.recv().await, None);
    line
}

#[tokio::test]
async fn a_full_minute_after_delivery_drives_feedback_and_review() {
    let mut r = Replay::new();
    r.open("我打中单", 2);
    let exercise = local(r.take(180).unwrap()).await;
    assert!(exercise.contains("正补2个") && exercise.contains("安全侧"));
    let facts = local(r.ask("我最近一分钟补刀怎么样？")).await;
    assert!(facts.contains("正补2个") && facts.contains("反补0个"));
    // 播放期间补到的一个不算入练习。
    r.push(point(183, 13, 2, 90));
    r.finish(183);
    for t in 184..243 {
        r.push(point(t, 13 + (t as i32 - 183) / 10, 2, 90));
        assert!(r.take(t).is_none());
    }
    assert!(local(r.ask("刚才练得怎么样？")).await.contains("还没满"));
    r.push(point(243, 19, 2, 90));
    let line = local(r.take(243).unwrap()).await;
    assert!(
        line.contains("正补6个") && line.contains("多了4个"),
        "{line}"
    );
    r.finish(244);
    r.push(point(245, 19, 3, 90));
    assert!(r.take(245).is_none());
    let report = local(r.ask("练习效果怎么样")).await;
    assert!(report.contains("前一分钟2个") && report.contains("后一分钟6个"));
    let mut post = point(1800, 150, 33, 99);
    post.map.as_mut().unwrap().game_state = Some(d2buddy_core::STATE_POST_GAME.into());
    r.push(post);
    let recap = r.take(1800).unwrap().prompt.user;
    assert!(recap.contains("3:03练习正补") && recap.contains("后一分钟6个"));
    let trend = local(r.ask("我最近有进步吗")).await;
    assert!(
        trend.contains("1次正补对比") && trend.contains("1次练习后一分钟更多"),
        "{trend}"
    );
    r.push(point(15, 0, 0, 90));
    assert!(local(r.ask("练习效果")).await.contains("还没有"));
}

#[tokio::test]
async fn teaches_denies_only_to_a_core_and_only_with_two_known_counts() {
    let mut r = Replay::new();
    r.open("我打一号位", 5);
    assert!(local(r.take(180).unwrap()).await.contains("先保正补"));
    r.finish(180);
    for t in (185..=240).step_by(5) {
        r.push(point(t, 15, 3, 90));
    }
    assert!(local(r.take(240).unwrap()).await.contains("反补1个"));
    for role in ["我打五号位", "我打四号位", "队友打中单"] {
        let mut r = Replay::new();
        r.open(role, 0);
        if let Some(turn) = r.take(180) {
            assert!(turn.prompt.user.contains("搭档"));
            r.finish(180);
        }
        for t in (185..=270).step_by(5) {
            r.push(point(t, 10, 2, 90));
            assert!(r.take(t).is_none());
        }
        assert!(local(r.ask("刚才练的怎么样？"))
            .await
            .contains("还没有完整的练习对比"));
    }
    let mut r = Replay::new();
    r.ask("我打中单");
    for t in (120..=180).step_by(5) {
        let mut frame = point(t, (t / 10) as i32, 0, 90);
        frame.player.as_mut().unwrap().denies = None;
        r.push(frame);
    }
    assert!(!r.take(180).unwrap().prompt.user.contains("0次反补"));
    assert!(!local(r.ask("最近一分钟补刀怎么样")).await.contains("反补0"));
    assert!(local(r.ask("我最近一分钟反补几个"))
        .await
        .contains("反补读数不全"));
}

#[tokio::test]
async fn rolling_drill_does_not_require_pro_coverage_or_a_minute_boundary() {
    let mut r = Replay::new();
    r.store = local_store();
    let mut pre = pro_frame(-5, 0, 100);
    pre.map.as_mut().unwrap().game_state = Some("DOTA_GAMERULES_STATE_PRE_GAME".into());
    r.queue.update(&mut r.ctx, &pre, &r.store, r.start);
    r.push(pro_frame(0, 0, 100));
    let mut turn = r.take(0).unwrap();
    turn.allow_clarification();
    assert!(turn.prompt.user.contains("你这局打几号位"));
    r.finish(2);
    r.ask("我打中单");
    for t in 207..=267 {
        r.push(point(t, 11, 3, 99));
    }
    let drill = local(r.take(267).unwrap()).await;
    assert!(drill.contains("正补0个"));
    r.finish(267);
    for t in 268..=327 {
        r.push(point(t, 11, 3, 99));
    }
    assert!(local(r.take(327).unwrap())
        .await
        .contains("和练习前一分钟一样"));
}

#[test]
fn queued_training_waits_for_safety_and_never_survives_a_role_change() {
    let mut r = Replay::new();
    r.open("我打中单", 2);
    r.ask("我改打五号位");
    assert!(r.take(183).is_none());
    let mut r = Replay::new();
    r.open("我打中单", 2);
    r.take(180).unwrap();
    // 还未到紧急撤退线，但短时间明显掉血时不再讲教学内容。
    assert!(r.push(point(181, 12, 2, 73)));
    assert!(r.take(181).is_none() && r.queue.deadline().is_none());
}

#[test]
fn missing_postgame_hud_does_not_stop_review_but_a_new_match_does() {
    let mut r = Replay::new();
    r.push(point(720, 66, 3, 98));
    let mut post = point(820, 74, 4, 98);
    post.map.as_mut().unwrap().game_state = Some(d2buddy_core::STATE_POST_GAME.into());
    r.push(post.clone());
    r.take(820).unwrap();
    assert!(r.queue.deadline().is_none());
    post.hero = None;
    assert!(!r.push(post));
    let now = r.at(901);
    assert!(r
        .queue
        .update(&mut r.ctx, &point(0, 0, 0, 95), &r.store, now));
}

#[tokio::test]
async fn canceled_interrupted_or_incomplete_data_never_generates_a_comparison() {
    for reason in [
        "canceled", "dropped", "role", "gap", "death", "fight", "missing", "reset",
    ] {
        let mut r = Replay::new();
        r.open("我打中单", 2);
        if reason == "dropped" {
            assert!(r.take(193).is_none());
        } else {
            assert!(r.take(180).is_some());
            if reason == "canceled" {
                r.queue.cancel();
            } else {
                r.finish(180);
            }
        }
        for t in (185..=255).step_by(5) {
            if t == 210 && reason == "gap" {
                continue;
            }
            if t == 210 && reason == "role" {
                r.ask("我改打四号位");
            }
            let mut frame = point(t, 12, 2, 90);
            let player = frame.player.as_mut().unwrap();
            if t == 210 && reason == "death" {
                frame.hero.as_mut().unwrap().alive = Some(false);
            }
            if t >= 210 && reason == "fight" {
                player.assists = Some(1);
            }
            if t == 240 && reason == "missing" {
                player.last_hits = None;
            }
            if t >= 210 && reason == "reset" {
                player.last_hits = Some(0);
            }
            r.push(frame);
            if let Some(turn) = r.take(t) {
                assert!(!turn.prompt.user.contains("练习这一分钟"), "{reason}");
                r.finish(t);
            }
        }
        assert!(
            local(r.ask("练习效果怎么样")).await.contains("还没有"),
            "{reason}"
        );
    }
}

#[tokio::test]
async fn sustained_damage_warns_before_critical_and_does_not_interrupt_itself() {
    // 玛西下路实测，保留一秒内的多帧。
    let mut r = Replay::new();
    for (t, hp) in [
        (61, 75),
        (62, 73),
        (63, 69),
        (63, 67),
        (64, 65),
        (65, 65),
        (65, 55),
        (66, 53),
        (66, 47),
        (67, 45),
        (68, 42),
    ] {
        r.push(point(t, 0, 0, hp));
        assert!(r.take(t).is_none());
    }
    r.push(point(68, 0, 0, 39));
    assert_eq!(local(r.take(68).unwrap()).await, "掉血快，先躲伤害！");
    for (t, hp) in [(69, 33), (70, 28), (70, 21), (71, 14), (71, 8), (72, 4)] {
        assert!(!r.push(point(t, 0, 0, hp)));
        assert!(r.take(t).is_none());
        assert!(r.queue.deadline().is_some());
    }
    let mut dead = point(73, 0, 0, 0);
    dead.hero.as_mut().unwrap().alive = Some(false);
    assert!(r.push(dead));
}

#[test]
fn low_health_questions_look_at_the_fight_and_reuse_only_recent_samples() {
    let mut r = Replay::new();
    for (t, hp) in [(120, 14), (121, 15), (122, 18)] {
        r.push(point(t, 0, 0, hp));
        assert!(r.take(t).is_none());
    }
    for q in [
        "我这个血量能反打吗？",
        "这波要不要跑？",
        "能推塔吗？",
        "能先手吗？",
    ] {
        let turn = r.ask(q);
        assert_eq!(turn.focus, Some(d2buddy_vision::Focus::Scene), "{q}");
        assert!(turn.prompt.user.contains("14%、15%、18%"), "{q}");
        assert!(turn.prompt.system.contains("留在后排接应"), "{q}");
    }
    assert!(r.ask("我还有多少血量？").focus.is_none());
    assert!(r.ask("血量低就一定要跑吗？").focus.is_none());
    r.push(point(129, 0, 0, 18));
    assert!(!r.ask("我该撤吗？").prompt.user.contains("最近两秒"));
    r.push(point(130, 0, 0, 10));
    assert_eq!(
        r.ask("我能先手吗？").focus,
        Some(d2buddy_vision::Focus::Scene)
    );
}

#[tokio::test]
async fn stable_low_health_asks_about_cover_only_when_missing() {
    use d2buddy_vision::{FightScene, Focus};
    let mut r = Replay::new();
    for t in 120..=122 {
        r.push(point(t, 0, 0, 18));
    }
    let q = "我这个血量能反打吗？";
    let mut turn = r.ask(q);
    assert!(turn.live_decision);
    assert_eq!(turn.focus.take(), Some(Focus::Scene));
    turn.observe_fight(FightScene::Unknown, false);
    let topic = turn.topic.clone();
    let line = local(turn).await;
    assert!(line.ends_with("有队友能接应吗？"));
    assert!(r
        .ctx
        .remember_question(topic, &line, Instant::now() + Duration::from_secs(18)));
    let next = r.ask("队友控住了对面，我不用往前走");
    assert!(next.focus.is_none());
    assert!(next.live_decision);
    assert!(next.prompt.user.contains("玩家口头补充"));
    assert!(next.prompt.user.contains("队友控住了对面"));

    let mut seen = r.ask(q);
    seen.observe_fight(FightScene::AllyNearby, false);
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    assert!(seen.stream(&UnconfiguredLlm, tx).await.is_err());
    assert!(!r.ask("我还有多少血量？").live_decision);
}

#[tokio::test]
#[ignore = "uses synthetic combat text with the configured HTTP model, without images or recordings"]
async fn compare_low_health_decisions_with_text_model() -> Result<()> {
    use d2buddy_vision::FightScene;
    let (store, model) = review_model()?;
    for (label, hp, q, fight, scene) in [
        (
            "受到攻击",
            [58, 35, 18],
            "我这个血量能反打吗？",
            FightScene::UnderAttack,
            "本人近处可见敌方英雄，附近未见友方英雄。画面中疑似有敌方英雄正在攻击本人。",
        ),
        (
            "有人接应",
            [16, 17, 18],
            "队友刚控住对面，他的爆发刚交了，不用往前走就能接上穿刺。我这个血量能反打吗？",
            FightScene::AllyNearby,
            "本人近处有友方英雄，未看清直接打向本人的攻击，不能保证安全或队友能及时接应。",
        ),
        (
            "看不清",
            [18, 18, 18],
            "我这个血量能反打吗？",
            FightScene::Unknown,
            "",
        ),
    ] {
        let mut ctx = GameContext::new(None);
        for (t, hp) in hp.into_iter().enumerate() {
            let mut payload = point(120 + t as i64, 4, 1, hp);
            let hero = payload.hero.as_mut().unwrap();
            hero.name = Some("npc_dota_hero_lion".into());
            hero.abilities.insert(
                "ability0".into(),
                d2buddy_gsi::AbilitySlot {
                    name: Some("lion_impale".into()),
                    level: Some(2),
                    can_cast: Some(true),
                    cooldown: Some(0),
                    ..Default::default()
                },
            );
            ctx.process(&payload, &store);
        }
        let mut turn = ctx.question(q, &store);
        assert_eq!(turn.focus, Some(d2buddy_vision::Focus::Scene));
        turn.allow_clarification();
        turn.observe_fight(fight, false);
        if !scene.is_empty() {
            vision::add_observation(&mut turn.prompt, d2buddy_vision::Focus::Scene, scene);
        }
        let (tx, _rx) = tokio::sync::mpsc::channel(256);
        let line = turn.stream(&model, tx).await?;
        if fight == FightScene::Unknown {
            assert!(line.contains("有队友能接应吗"));
        }
        println!("[check] {label} {line}");
    }
    Ok(())
}

#[tokio::test]
async fn emergency_checks_the_actual_skill_or_charged_active_item() {
    for (slot, charges, ready, cast, expected) in [
        ("slot0", 7, true, true, "魔杖可用"),
        ("slot0", 0, true, true, "先躲伤害"),
        ("slot0", 7, false, true, "先躲伤害"),
        ("slot0", 7, true, false, "先躲伤害"),
        ("slot6", 7, true, true, "先躲伤害"),
    ] {
        let mut r = Replay::new();
        r.push(point(100, 1, 0, 60));
        let mut next = point(101, 1, 0, 18);
        next.hero.as_mut().unwrap().items.insert(
            slot.into(),
            d2buddy_gsi::ItemSlot {
                name: Some("item_magic_wand".into()),
                charges: Some(charges),
                cooldown: Some(if ready { 0 } else { 4 }),
                can_cast: Some(cast),
                ..Default::default()
            },
        );
        r.push(next);
        assert!(local(r.take(101).unwrap()).await.contains(expected));
        let summary = r.ask("我现在能反打吗？").prompt.user;
        assert_eq!(summary.contains("应急手段有魔杖"), expected == "魔杖可用");
        assert_eq!(
            summary.contains("7层充能，当前可用"),
            expected == "魔杖可用"
        );
        if charges == 0 {
            assert!(summary.contains("magic_wand 没有充能"));
        }
    }
    let mut r = Replay::new();
    let mut data = point(120, 0, 0, 80);
    data.hero.as_mut().unwrap().name = Some("npc_dota_hero_dazzle".into());
    data.hero.as_mut().unwrap().abilities.insert(
        "ability1".into(),
        d2buddy_gsi::AbilitySlot {
            name: Some("dazzle_shallow_grave".into()),
            level: Some(1),
            can_cast: Some(true),
            cooldown: Some(0),
            ..Default::default()
        },
    );
    r.push(data.clone());
    data.map.as_mut().unwrap().clock_time = Some(121);
    data.hero.as_mut().unwrap().health_percent = Some(18);
    r.push(data.clone());
    assert_eq!(local(r.take(121).unwrap()).await, "掉血快，薄葬可用！");
    let prompt = r.ask("这波能反打吗？").prompt.user;
    assert!(prompt.contains("应急手段有薄葬") && prompt.contains("已学技能机制"));
    data.hero
        .as_mut()
        .unwrap()
        .abilities
        .get_mut("ability1")
        .unwrap()
        .can_cast = Some(false);
    assert!(r.push(data));
    assert!(r.queue.deadline().is_none());
    assert!(!r
        .ask("这波能反打吗？")
        .prompt
        .user
        .contains("应急手段有薄葬"));
}

#[test]
fn new_danger_supersedes_live_advice_and_recovery_cancels_it_even_in_the_same_second() {
    let mut r = Replay::new();
    r.push(point(400, 1, 0, 50));
    assert!(!r.queue.supersedes_live_decision(&r.ctx));
    r.push(point(401, 1, 0, 20));
    assert!(r.queue.supersedes_live_decision(&r.ctx));
    r.push(point(401, 1, 0, 6));
    r.push(point(401, 1, 0, 13));
    assert!(r.take(401).is_none());
    assert!(!r.queue.supersedes_live_decision(&r.ctx));
    let mut dead = point(402, 1, 0, 0);
    dead.hero.as_mut().unwrap().alive = Some(false);
    r.push(dead);
    assert!(r.queue.supersedes_live_decision(&r.ctx));
}

#[test]
fn losing_health_while_checking_the_scene_cancels_the_old_fight_call() {
    let mut r = Replay::new();
    r.push(point(100, 0, 0, 18));
    let mut kill = point(101, 0, 0, 18);
    kill.player.as_mut().unwrap().kills = Some(1);
    r.push(kill);
    assert_eq!(
        r.take(101).unwrap().focus,
        Some(d2buddy_vision::Focus::Scene)
    );
    assert!(r.push(point(102, 0, 0, 8)));
    assert!(r.queue.deadline().is_none());
}

#[test]
fn recovering_below_critical_cancels_delayed_warning() {
    for started in [true, false] {
        let mut r = Replay::new();
        r.push(point(100, 1, 0, 52));
        r.push(point(101, 1, 0, 11));
        if started {
            assert!(r.take(101).is_some());
        }
        assert_eq!(r.push(point(102, 1, 0, 18)), started);
        assert!(r.take(102).is_none());
        assert!(r.queue.deadline().is_none());
    }
}

#[test]
fn early_retreat_needs_continued_loss_and_expires_on_recovery() {
    for (peak, last, hp) in [(90, 90, 35), (60, 46, 36), (75, 31, 36), (90, 55, 41)] {
        let mut r = Replay::new();
        for (t, pct) in [(100, peak), (101, last), (102, hp)] {
            r.push(point(t, 0, 0, pct));
            assert!(r.take(t).is_none());
        }
    }
    let mut r = Replay::new();
    for (t, hp) in [(100, 69), (101, 50), (102, 40)] {
        r.push(point(t, 0, 0, hp));
    }
    assert!(r.take(102).is_some());
    assert!(r.push(point(103, 0, 0, 45)));
}

#[tokio::test]
async fn sudden_drop_preempts_tower_and_is_independent_of_normal_cooldown() {
    let mut r = Replay::new();
    r.push(point(700, 55, 3, 90));
    let mut kill = point(701, 55, 3, 89);
    kill.player.as_mut().unwrap().kills = Some(1);
    r.push(kill.clone());
    let mut attack = r.take(701).unwrap();
    attack.observe_fight(d2buddy_vision::FightScene::Unknown, true);
    assert_eq!(r.queue.deadline(), Some(r.at(708)));
    kill.map.as_mut().unwrap().clock_time = Some(702);
    kill.hero.as_mut().unwrap().health_percent = Some(15);
    assert!(r.push(kill));
    let warning = r.take(702).unwrap();
    assert_eq!(r.queue.deadline(), Some(r.at(707)));
    assert!(local(warning).await.contains("掉血快"));
    r.finish(703);
    for (t, hp) in [(704, 60), (706, 12), (707, 11), (711, 50)] {
        r.push(point(t, 55, 3, hp));
        assert!(r.take(t).is_none());
    }
    r.push(point(750, 55, 3, 75));
    r.push(point(751, 55, 3, 20));
    assert!(local(r.take(751).unwrap()).await.contains("掉血快"));
    assert!(r.push(point(752, 55, 3, 70)));
    assert!(r.queue.deadline().is_none());
}

#[test]
fn no_emergency_from_gaps_rewinds_death_or_low_initial_health() {
    for (t, hp, alive) in [
        (700, 15, true),
        (699, 15, true),
        (710, 15, true),
        (701, 0, false),
        (701, 26, true),
    ] {
        let mut r = Replay::new();
        r.push(point(700, 45, 0, 90));
        let mut next = point(t, 45, 0, hp);
        next.hero.as_mut().unwrap().alive = Some(alive);
        let now = r.at(701);
        r.queue.update(&mut r.ctx, &next, &r.store, now);
        if let Some(tip) = r.take(701) {
            assert!(!alive && tip.focus == Some(d2buddy_vision::Focus::Death));
        }
    }
    let mut r = Replay::new();
    r.push(point(720, 45, 0, 11));
    assert!(r.take(720).is_none());
}

#[test]
fn new_match_and_elapsed_game_time_cancel_an_active_alert() {
    for changed in [true, false] {
        let mut r = Replay::new();
        let mut data = point(700, 55, 3, 90);
        data.map.as_mut().unwrap().matchid = Some("137".into());
        r.push(data.clone());
        data.map.as_mut().unwrap().clock_time = Some(701);
        data.player.as_mut().unwrap().kills = Some(1);
        r.push(data.clone());
        assert!(r.take(701).is_some());
        data.map.as_mut().unwrap().clock_time = Some(if changed { 702 } else { 708 });
        if changed {
            data.map.as_mut().unwrap().matchid = Some("138".into());
        }
        let now = r.at(702);
        assert!(r.queue.update(&mut r.ctx, &data, &r.store, now));
        assert!(r.queue.deadline().is_none() && r.take(702).is_none());
    }
}

#[test]
fn kill_does_not_replace_or_follow_a_valid_danger_warning() {
    for started in [true, false] {
        let mut r = Replay::new();
        r.push(point(100, 1, 0, 52));
        r.push(point(101, 1, 0, 11));
        if started {
            assert!(r.take(101).unwrap().focus.is_none());
        }
        let mut kill = point(102, 1, 0, 11);
        kill.player.as_mut().unwrap().kills = Some(1);
        assert!(!r.push(kill));
        if !started {
            assert!(r.take(102).unwrap().focus.is_none());
        }
        r.finish(103);
        assert!(r.take(103).is_none());
    }
}

#[test]
fn combat_cancels_pending_and_active_level_advice_above_half_health() {
    for started in [true, false] {
        let mut r = Replay::new();
        r.push(point(100, 1, 0, 100));
        let mut level = point(101, 1, 0, 100);
        level.hero.as_mut().unwrap().level = Some(6);
        r.push(level.clone());
        if started {
            assert_eq!(r.take(101).unwrap().focus, Some(d2buddy_vision::Focus::Hud));
        }
        level.map.as_mut().unwrap().clock_time = Some(102);
        level.hero.as_mut().unwrap().health_percent = Some(78);
        assert_eq!(r.push(level), started);
        assert!(r.take(102).is_none());
    }
}

#[test]
fn assist_cancels_new_item_advice_even_at_full_health() {
    let mut r = Replay::new();
    r.push(point(100, 1, 0, 100));
    let mut item = point(101, 1, 0, 100);
    item.hero.as_mut().unwrap().items.insert(
        "slot4".into(),
        d2buddy_gsi::ItemSlot {
            name: Some("item_black_king_bar".into()),
            ..Default::default()
        },
    );
    r.push(item.clone());
    assert!(r.take(101).is_some());
    item.map.as_mut().unwrap().clock_time = Some(102);
    item.player.as_mut().unwrap().assists = Some(1);
    assert!(r.push(item));
    assert!(r.take(102).is_none());
}
