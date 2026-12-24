//! 只向回环地址发送合成问答。所有历史均通过和监听循环相同的送达入口建立。
use super::*;
use coach::{AlertQueue, Turn};
use std::time::Duration;

const ASK: &str = "现在应该出什么装备？";
const ADVICE: &str = "先出黑皇杖。开团前留意对方的控制。";

fn snapshot(t: i64, gold: i32) -> GsiPayload {
    let mut data = frame(READY);
    data.map.as_mut().unwrap().clock_time = Some(t);
    data.player.as_mut().unwrap().gold = Some(gold);
    data
}

fn setup() -> (GameContext, MetaStore) {
    let store = local_store();
    let mut ctx = GameContext::new(None);
    ctx.process(&snapshot(100, 2500), &store);
    (ctx, store)
}

async fn local(turn: Turn) -> String {
    assert!(turn.focus.is_none(), "{:?}", turn.focus);
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let text = turn
        .stream(&UnconfiguredLlm, tx)
        .await
        .unwrap_or_else(|e| panic!("{e} {:?}", turn.topic));
    assert_eq!(rx.recv().await.as_deref(), Some(text.as_str()));
    text
}

#[tokio::test]
async fn stream_carries_only_related_completed_speech_and_the_latest_game_state() {
    use axum::{routing::post, Json, Router};
    let (mut ctx, store) = setup();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    let model =
        HttpLlm::new(d2buddy_llm::HttpLlmConfig::from_env(&base, "fake", None).unwrap()).unwrap();
    let router = Router::new().route(
        "/chat/completions",
        post(|Json(body): Json<serde_json::Value>| async move {
            let m = body["messages"].as_array().unwrap();
            let roles: Vec<_> = m.iter().map(|v| v["role"].as_str().unwrap()).collect();
            assert_eq!(
                roles,
                ["system", "user", "assistant", "user", "assistant", "user"]
            );
            assert_eq!(m[1]["content"], ASK);
            assert_eq!(m[2]["content"], ADVICE);
            assert_eq!(m[3]["content"], "为什么？");
            assert!(m[5]["content"].as_str().unwrap().contains("当前金币 123"));
            assert!(!body.to_string().contains("无关口述"));
            assert!(!body.to_string().contains("当前金币 2500"));
            assert!(body["stream"].as_bool().unwrap());
            "data: {\"choices\":[{\"delta\":{\"content\":\"再考虑跳刀。\"}}]}\n\ndata: [DONE]\n\n"
        }),
    );
    let task = tokio::spawn(async move { axum::serve(server, router).await.unwrap() });
    let now = Instant::now();
    ctx.delivered(Some("无关口述"), "先看兵线。", &store, now);
    assert!(ctx.question(ASK, &store).prompt.history.is_empty());
    ctx.delivered(Some(ASK), ADVICE, &store, now);
    let why = ctx.question("为什么？", &store);
    assert!(why.focus.is_none());
    assert!(why.prompt.system.contains("最新局势"));
    assert_eq!(why.prompt.history.len(), 1);
    ctx.delivered(Some("为什么？"), "防被连续控制。", &store, now);
    ctx.process(&snapshot(105, 123), &store);
    let next = ctx.question("那第二件呢？", &store);
    assert!(next.prompt.system.contains("白名单"));
    let (tx, _rx) = tokio::sync::mpsc::channel(4);
    assert_eq!(next.stream(&model, tx).await.unwrap(), "再考虑跳刀。");
    task.abort();
}

#[tokio::test]
async fn reference_prices_are_local_and_an_ambiguous_item_needs_a_name() {
    let (mut ctx, store) = setup();
    let now = Instant::now();
    ctx.delivered(Some(ASK), ADVICE, &store, now);
    ctx.delivered(Some("为什么"), "为了防控制。", &store, now);
    let price = local(ctx.question("刚才你说的那个多少钱？", &store)).await;
    assert!(price.contains("黑皇杖全价4050金"), "{price}");
    ctx.delivered(Some("那个多少钱"), &price, &store, now);
    ctx.process(&snapshot(105, 3950), &store);
    let need = local(ctx.question("我还差多少？", &store)).await;
    assert!(need.contains("还差100金") && need.contains("不算已有配件"));
    let mut no_gold = snapshot(106, 0);
    no_gold.player.as_mut().unwrap().gold = None;
    ctx.process(&no_gold, &store);
    assert!(local(ctx.question("BKB买得起吗？", &store))
        .await
        .contains("金币未知"));
    ctx.delivered(Some(ASK), "跳刀和黑皇杖都可以考虑。", &store, now);
    let turn = ctx.question("那件多少钱", &store);
    let topic = turn.topic.clone();
    let clarify = local(turn).await;
    assert!(clarify.contains("哪件装备"));
    assert!(ctx.remember_question(topic, &clarify, now + Duration::from_secs(18)));
    ctx.delivered(Some("那件多少钱"), &clarify, &store, now);
    assert!(local(ctx.question("跳刀。", &store)).await.contains("2250"));
    assert!(local(ctx.question("大魔棒多少钱", &store))
        .await
        .contains("460"));
    assert_eq!(
        local(ctx.question("黑皇杖多少钱，只报数字", &store)).await,
        "4050"
    );
}

#[tokio::test]
async fn next_item_price_ignores_an_explicitly_deferred_alternative() {
    let (mut ctx, store) = setup();
    let now = Instant::now();
    let q = "那第二件呢？";
    ctx.delivered(
        Some(q),
        "第二件出奥术鞋。先攒钱买鞋，别急着买魔杖。",
        &store,
        now,
    );
    let quote = local(ctx.question("刚才说的那个多少钱？", &store)).await;
    assert!(quote.contains("奥术鞋全价1500金"), "{quote}");
    ctx.delivered(Some("刚才说的那个多少钱？"), &quote, &store, now);
    ctx.process(&snapshot(105, 704), &store);
    assert!(local(ctx.question("我还差多少金币？", &store))
        .await
        .contains("还差296金")); // 1500 - 已携带的速度之靴 500 - 704
    assert!(local(ctx.question("按全价我还差多少金币？", &store))
        .await
        .contains("还差796金"));
    ctx.delivered(Some(q), "第二件出奥术鞋。也可以出跳刀。", &store, now);
    assert!(local(ctx.question("那个多少钱？", &store))
        .await
        .contains("哪件装备"));
}

#[tokio::test]
async fn price_survives_a_lane_alert_but_not_a_new_player_topic() {
    let (mut ctx, store) = setup();
    let mut data = snapshot(101, 540);
    data.hero.as_mut().unwrap().items.clear();
    ctx.process(&data, &store);
    let now = Instant::now();
    let q = "刚才说的那个多少钱？";
    ctx.delivered(
        Some("那第二件呢？"),
        "第二件出速度之靴。辅助需要机动性来插眼和支援，鞋子能让你更快跟上节奏。",
        &store,
        now,
    );
    let alert = "先学二技能，等队友靠近再一起压线。";
    ctx.delivered(None, alert, &store, now);
    assert!(local(ctx.question("再说一遍", &store))
        .await
        .contains(alert));
    let quote = local(ctx.question(q, &store)).await;
    assert_eq!(quote, "速度之靴全价500金。");
    ctx.delivered(Some(q), &quote, &store, now);
    data.map.as_mut().unwrap().clock_time = Some(105);
    data.player.as_mut().unwrap().gold = Some(390);
    ctx.process(&data, &store);
    assert!(local(ctx.question("我还差多少金币？", &store))
        .await
        .contains("还差110金"));
    ctx.delivered(Some("什么时候拉野？"), "先确认搭档安全。", &store, now);
    ctx.delivered(None, alert, &store, now);
    assert_eq!(local(ctx.question(q, &store)).await, "你想查哪件装备？");
    ctx.delivered(None, "跳刀的全价已经够了。", &store, now);
    assert_eq!(local(ctx.question(q, &store)).await, "闪烁匕首全价2250金。");
}

#[tokio::test]
async fn next_item_never_falls_back_to_the_previous_item_when_unrecognized() {
    let (mut ctx, store) = setup();
    let now = Instant::now();
    let q = "刚才说的那个多少钱？";
    ctx.delivered(Some(ASK), "先买魔法芒果。回城卷轴冷却剩79秒。", &store, now);
    ctx.delivered(Some("那第二件呢。"), "下一件买侦查守卫。", &store, now);
    ctx.delivered(None, "先跟搭档站在安全侧。", &store, now);
    let quote = local(ctx.question(q, &store)).await;
    assert_eq!(quote, "侦察守卫免费，先看商店有没有库存。");
    ctx.delivered(Some(q), &quote, &store, now);
    assert_eq!(local(ctx.question("我还差多少金币？", &store)).await, quote);
    assert_eq!(
        local(ctx.question("假眼多少钱，只报数字", &store)).await,
        "0"
    );
    ctx.delivered(Some(ASK), "先买芒果。", &store, now);
    ctx.delivered(Some("那第二件呢？"), "等队友决定后再选。", &store, now);
    assert_eq!(local(ctx.question(q, &store)).await, "你想查哪件装备？");
}

#[tokio::test]
async fn proactive_advice_can_be_explained_but_not_reused_as_current_facts() {
    let (mut ctx, store) = setup();
    ctx.delivered(Some(ASK), ADVICE, &store, Instant::now());
    let mut low = snapshot(101, 100);
    low.hero.as_mut().unwrap().health = Some(180);
    ctx.process(&low, &store);
    ctx.delivered(None, "血量低，先退到安全位置恢复。", &store, Instant::now());
    ctx.process(&snapshot(108, 200), &store);
    let turn = ctx.question("刚才为什么让我撤？", &store);
    assert_eq!(turn.prompt.history.len(), 1);
    let prev = &turn.prompt.history[0];
    assert!(prev.user.contains("主动提醒") && prev.user.contains("15%"));
    assert!(turn.prompt.user.contains("生命100%") && !turn.prompt.user.contains("15%"));
    assert!(!turn.prompt.user.contains("黑皇杖"));
    assert!(local(ctx.question("再说一遍", &store))
        .await
        .contains("先退到"));
}

#[tokio::test]
async fn lifetime_exactly_bounds_context_and_rewinds_matches_and_commands_forget() {
    let (mut ctx, store) = setup();
    let now = Instant::now();
    assert!(local(ctx.question("为什么？", &store))
        .await
        .contains("哪条"));
    ctx.delivered(Some(ASK), "", &store, now);
    assert!(ctx.question("为什么", &store).prompt.history.is_empty());
    for i in 0..12 {
        ctx.delivered(
            Some("为什么"),
            &format!("第{i}次{}", "啊".repeat(400)),
            &store,
            now,
        );
    }
    let h = ctx.question("然后呢", &store).prompt.history;
    assert_eq!(h.len(), 8);
    assert!(h[0].assistant.starts_with("第4次"));
    assert!(h.iter().all(|e| e.assistant.chars().count() <= 256));
    ctx.process_at(&snapshot(101, 10), &store, now + Duration::from_secs(180));
    assert!(ctx.question("为什么", &store).prompt.history.is_empty());
    ctx.delivered(Some(ASK), ADVICE, &store, now);
    ctx.process(&snapshot(281, 1), &store);
    assert!(ctx.question("为什么", &store).prompt.history.is_empty());
    ctx.delivered(Some(ASK), ADVICE, &store, now);
    ctx.process(&snapshot(280, 2), &store);
    assert!(local(ctx.question("出装计划是什么", &store))
        .await
        .contains("没有可核对"));
    let mut f = snapshot(281, 1);
    for id in ["1", "2"] {
        f.map.as_mut().unwrap().matchid = Some(id.into());
        ctx.process(&f, &store);
        assert!(ctx.question("为什么", &store).prompt.history.is_empty());
        ctx.delivered(Some(ASK), ADVICE, &store, now);
    }
    ctx.question("我对线毒龙", &store);
    ctx.question("清空对话", &store);
    assert!(local(ctx.question("对线怎么打", &store))
        .await
        .contains("谁对线"));
    assert!(local(ctx.question("刚才说了什么", &store))
        .await
        .contains("没有能复述"));
    assert!(local(ctx.question("出装计划是什么", &store))
        .await
        .contains("没有可核对"));
}

#[tokio::test]
async fn named_subject_supports_pronouns_without_reassigning_a_declared_lane() {
    let (mut ctx, store) = setup();
    let now = Instant::now();
    ctx.question("我对线影魔", &store);
    let question = "毒龙怎么打？";
    let answer = local(ctx.question(question, &store)).await;
    ctx.delivered(Some(question), &answer, &store, now);
    assert!(local(ctx.question("他的大招怎么防", &store))
        .await
        .contains("蝮蛇突袭"));
    assert!(local(ctx.question("对线怎么打", &store))
        .await
        .contains("影压"));
    ctx.question("换个话题", &store);
    assert!(!local(ctx.question("他的大招怎么防", &store))
        .await
        .contains("蝮蛇突袭"));
    assert!(ctx.question("为什么", &store).prompt.history.is_empty());
}

#[tokio::test]
async fn future_order_does_not_replace_the_active_plan_and_retractions_cancel_it() {
    let (mut ctx, store) = setup();
    let now = Instant::now();
    ctx.delivered(Some(ASK), ADVICE, &store, now);
    ctx.delivered(Some("那第二件呢"), "下一件出跳刀。", &store, now);
    assert!(local(ctx.question("那个多少钱", &store))
        .await
        .contains("2250"));
    let plan = local(ctx.question("出装计划是什么", &store)).await;
    assert!(plan.contains("黑皇杖") && !plan.contains("跳刀"));
    ctx.delivered(Some("还适合吗"), "现在先别出黑皇杖。", &store, now);
    assert!(local(ctx.question("出装计划是什么", &store))
        .await
        .contains("没有可核对"));
    ctx.delivered(Some(ASK), ADVICE, &store, now);
    ctx.process(&snapshot(401, 4000), &store);
    assert!(local(ctx.question("出装计划是什么", &store))
        .await
        .contains("没有可核对"));
}

#[tokio::test]
async fn only_a_positive_recommendation_triggers_one_revocable_budget_notification() {
    let (mut ctx, store) = setup();
    let now = Instant::now();
    for msg in [
        "先别出黑皇杖。",
        "如果控制多，可以出黑皇杖。",
        "对面建议先出黑皇杖。",
        "推荐跳刀或黑皇杖。",
    ] {
        ctx.delivered(Some(ASK), msg, &store, now);
        assert!(
            local(ctx.question("出装计划是什么", &store))
                .await
                .contains("没有可核对"),
            "{msg}"
        );
    }
    ctx.delivered(Some(ASK), ADVICE, &store, now);
    let mut alerts = AlertQueue::default();
    let at = |n| now + Duration::from_secs(n);
    alerts.update(&mut ctx, &snapshot(130, 4049), &store, at(30));
    assert!(alerts.start(&ctx, at(30)).is_none());
    alerts.update(&mut ctx, &snapshot(131, 4050), &store, at(31));
    let line = local(alerts.start(&ctx, at(31)).unwrap()).await;
    assert!(line.contains("黑皇杖") && line.contains("全价"));
    assert!(alerts.update(&mut ctx, &snapshot(132, 4000), &store, at(32)));
    alerts.update(&mut ctx, &snapshot(162, 4000), &store, at(62));
    alerts.update(&mut ctx, &snapshot(163, 4050), &store, at(63));
    assert!(alerts.start(&ctx, at(63)).is_none());
    let mut acquired = snapshot(164, 1);
    acquired
        .hero
        .as_mut()
        .unwrap()
        .items
        .get_mut("slot0")
        .unwrap()
        .name = Some("item_black_king_bar".into());
    ctx.process(&acquired, &store);
    assert!(local(ctx.question("我买到了吗", &store))
        .await
        .contains("身上能看到"));
    ctx.process(&snapshot(165, 200), &store);
    assert!(local(ctx.question("我买到了吗", &store))
        .await
        .contains("之前观察到"));
    ctx.question("取消出装计划", &store);
    assert!(local(ctx.question("出装计划是什么", &store))
        .await
        .contains("没有可核对"));
}

#[tokio::test]
async fn explicit_preferences_survive_opt_in_restart_without_conversation_text() {
    let path = std::env::temp_dir().join(format!("d2buddy-style-{}.toml", std::process::id()));
    assert!(!path.exists());
    std::fs::write(&path, "version = 1\ngames = []\n").unwrap();
    let store = local_store();
    let mut ctx = GameContext::live(None, Some(&path), coach::CoachMode::Detailed);
    ctx.delivered(Some("保密原文"), ADVICE, &store, Instant::now());
    local(ctx.question("以后说短点", &store)).await;
    let file = std::fs::read_to_string(&path).unwrap();
    assert!(!file.contains("保密") && !file.contains("黑皇杖") && file.contains("Brief"));
    let mut ctx = GameContext::live(None, Some(&path), coach::CoachMode::Detailed);
    assert!(ctx
        .question("我该干嘛", &store)
        .prompt
        .system
        .contains("偏好简短"));
    assert!(ctx.question("为什么", &store).prompt.history.is_empty());
    local(ctx.question("多讲点原因", &store)).await;
    assert!(ctx
        .question("我该干嘛", &store)
        .prompt
        .system
        .contains("多讲原因"));
    local(ctx.question("恢复默认讲法", &store)).await;
    assert!(!ctx
        .question("我该干嘛", &store)
        .prompt
        .system
        .contains("多讲原因"));
    std::fs::remove_file(path).unwrap();
}
