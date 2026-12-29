//! Dota 生命周期内只接收本机 GSI。退出游戏时释放监听器并销毁对局上下文。
use super::{
    coach, diagnostics, gsi_check, mode_override, AppConfig, Args, GameContext, MetaStore, TextLlm,
    UnconfiguredLlm,
};
use anyhow::Result;
use std::time::{Duration, Instant};
use tokio::{net::TcpListener, sync::mpsc, time};

pub(super) async fn run(args: &Args, cfg: &AppConfig, store: &MetaStore) -> Result<()> {
    let port = args.port.unwrap_or(cfg.gsi_port);
    anyhow::ensure!(port > 0, "联动需要固定的 GSI 端口");
    let mut quality = diagnostics::Quality::open();
    quality.begin_session();
    diagnostics::log(&format!("watch: start on port {port}"));
    let desktop = super::profile::desktop_active();
    let llm: Box<dyn TextLlm> = if desktop {
        super::desktop_coach(&cfg.llm)?
    } else {
        Box::new(UnconfiguredLlm)
    };
    if desktop {
        println!("等待 Dota 2。关闭窗口即可停止教练。");
    } else {
        println!("[联动] 等待 Dota 2。仅本地文字，Ctrl+C 停止。");
    }
    let mut poll = time::interval(Duration::from_secs(3));
    poll.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let (input, mut commands) = mpsc::channel(8);
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(std::result::Result::ok) {
            if input.blocking_send(line).is_err() {
                break;
            }
        }
    });
    let mut busy = false;
    loop {
        poll.tick().await;
        if gsi_check::dota_running() != Some(true) {
            busy = false;
            continue;
        }
        let listener = match TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await {
            Ok(l) => l,
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                if !busy {
                    println!("[联动] 端口 {port} 已占用，等待释放。")
                }
                busy = true;
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        busy = false;
        println!("[联动] 游戏已启动，正在监听 127.0.0.1:{port}，等待实际推送。");
        let mut ctx = GameContext::live(
            mode_override(args, cfg),
            cfg.practice_path.as_deref(),
            cfg.coach_mode,
        );
        ctx.local_only = !llm.available();
        ctx.enable_dashboard(cfg.auto_dashboard);
        while commands.try_recv().is_ok() {}
        if !desktop {
            println!(
            "[联动] 输入 1 至 5 并回车设置本局位置，输入 0 清除，输入 s 查看推送状态，f 查询发育还是跟团，i 推荐下一件装备，d 检查反隐，r 重看赛后复盘，t 查看个人训练，h 显隐，p 换边，c 紧凑，o 调透明度。"
        );
        }
        session(
            &mut commands,
            listener,
            &mut ctx,
            store,
            &mut poll,
            gsi_check::dota_running,
            &mut quality,
            llm.as_ref(),
            cfg,
        )
        .await?;
        diagnostics::log("watch: game exited, port released");
        println!("[联动] 游戏已退出，端口已释放，等待下次启动。");
    }
}

async fn session(
    commands: &mut mpsc::Receiver<String>,
    listener: TcpListener,
    ctx: &mut GameContext,
    store: &MetaStore,
    poll: &mut time::Interval,
    mut running: impl FnMut() -> Option<bool>,
    quality: &mut diagnostics::Quality,
    llm: &dyn TextLlm,
    cfg: &AppConfig,
) -> Result<()> {
    let (tx, mut rx) = mpsc::channel(256);
    let server = d2buddy_gsi::serve_bound(listener, tx);
    tokio::pin!(server);
    let mut last: Option<Instant> = None;
    let panel = overlay(&cfg.panel);
    let desktop = super::profile::desktop_active();
    let mut narration = super::narration::Narration::default();
    narration.muted = cfg.panel.read_aloud != 0;
    let mut tick = time::interval(Duration::from_millis(150));
    let mut displayed: Option<(coach::Ticket, String)> = None;
    let mut alerts = coach::AlertQueue::default();
    let mut alert_started_at: Option<Instant> = None;
    let mut post_recorded = false;
    let mut response: Option<
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send + '_>>,
    > = None;
    let mut active = None;
    let mut buying = false;
    loop {
        if response.is_none() {
            let now = Instant::now();
            if let Some(turn) = alerts.start(ctx, now) {
                active = Some(coach::Ticket::new(ctx, &turn, now));
                buying = turn.is_purchase();
                let team = ctx.player_team();
                let mut turn = if ctx.local_only {
                    turn
                } else {
                    ctx.for_model(turn, store)
                };
                quality.alert_started();
                alert_started_at = Some(now);
                response = Some(Box::pin(async move {
                    if turn.needs_model() {
                        if desktop && cfg.panel.local_vision == 1 {
                            super::vision::observe(cfg, &mut turn, false, team.as_deref()).await;
                        }
                        llm.complete_chat(&turn.prompt).await
                    } else {
                        let (tx, _rx) = mpsc::channel(2);
                        turn.stream(llm, tx).await
                    }
                }));
            }
        }
        let deadline = alerts.deadline();
        tokio::select! {
            result=&mut server=>return result,
            _=tick.tick(), if narration.busy()=>{
                if narration.tick(cfg.panel.hold()).await {
                    if let Some(tx)=&panel {
                        let _=tx.try_send(ctx.panel_state(store,Instant::now(),narration.current()).to_string());
                    }
                }
            }
            _=super::alert_timeout(deadline)=>{
                response=None;
                active=None;
                alerts.cancel();
                alert_started_at=None;
                quality.alert_cancelled();
            }
            result=async { response.as_mut().expect("guarded").await }, if response.is_some()=>{
                response=None;
                let now=Instant::now();
                let ticket=active.take().expect("active request");
                let began=alert_started_at.take().expect("active start");
                match result {
                    Ok(line) if !line.trim().is_empty() && ticket.valid(ctx,now)=>{
                        let line=if buying {ctx.purchase_answer(line.trim(),store,now)} else {ctx.checked_line(line.trim(),store,now)};
                        if desktop {
                            narration.begin(&line);
                            narration.tick(cfg.panel.hold()).await;
                        }
                        println!("教练  {line}");
                        alerts.complete(ctx,now);
                        quality.alert_completed(began.elapsed());
                        if let Some(tx)=&panel {
                            let _=tx.try_send(ctx.panel_state(store,now,if desktop {narration.current()} else {&line}).to_string());
                        }
                        displayed=Some((ticket,line));
                    }
                    other=>{
                        if other.is_err() {
                            eprintln!("AI 分析失败，请检查网络或在「设置 → AI 模型」重新测试。");
                            quality.llm_error();
                        }
                        alerts.cancel();
                        quality.alert_cancelled();
                    }
                }
            }
            _=poll.tick()=>if running()==Some(false){return Ok(())},
            Some(line)=commands.recv()=>{
                match line.trim(){
                    key @ ("i" | "f" | "r") if !ctx.local_only => {
                        let now=Instant::now();
                        if let Some(turn)=ctx.panel_question(key,store,now) {
                            if alerts.request(ctx,turn,now) {
                                println!("AI 正在分析…");
                            } else {
                                println!("还有一条建议正在处理，请稍后再试。");
                            }
                        } else if key=="r" {
                            println!("教练  {}",ctx.local_review());
                        } else {
                            println!("请先进入对局并选择英雄。");
                        }
                    }
                    "t"=>println!("教练  {}",ctx.training_line(store)),
                    "r"=>println!("教练  {}",ctx.local_review()),
                    "d"=>println!("教练  {}",ctx.detection(store,Instant::now())),
                    "i"=>println!("教练  {}",ctx.next_purchase(store,Instant::now())),
                    "f"=>println!("教练  {}",ctx.farm_choice(store,Instant::now())),
                    "s"=>match last{
                        None=>println!("[联动] 尚未收到 GSI 推送。"),
                        Some(at)=>println!("[联动] 上一帧距今 {} 秒。",at.elapsed().as_secs()),
                    },
                    key @ ("h" | "p" | "c" | "o") => {
                        let command = match key {
                            "h" => "toggle",
                            "p" => "side",
                            "c" => "compact",
                            _ => "opacity",
                        };
                        match &panel {
                            Some(tx) if tx.try_send(command.into()).is_ok() => println!("[联动] 已发送面板指令 {key}"),
                            Some(_) => eprintln!("[联动] 面板忙或已退出，指令未发送。"),
                            None => eprintln!("[联动] 当前未启用面板。"),
                        }
                    },
                    n=>{ctx.watch_role(n);displayed=None;narration.clear();},
                }
            }
            frame=rx.recv()=>{
                let Some(frame)=frame else{return Ok(())};
                if last.is_none(){println!("[联动] 已收到游戏推送。");}
                last=Some(Instant::now());
                let now=Instant::now();
                let post = frame.map.as_ref().and_then(|m| m.game_state.as_deref()) == Some("DOTA_GAMERULES_STATE_POST_GAME");
                if post && !post_recorded { quality.game_finished(); post_recorded = true; }
                else if !post { post_recorded = false; }
                if displayed.is_some() && ctx.invalidates_alert(&frame){displayed=None;narration.clear();}
                let stopped = alerts.update(ctx,&frame,store,now);
                if stopped && alert_started_at.take().is_some() {
                    response=None;
                    active=None;
                    quality.alert_cancelled();
                }
                if displayed.as_ref().is_some_and(|(ticket,_)|!ticket.valid(ctx,now)){displayed=None;}
                if let Some(tx)=&panel{
                    let line=if desktop {narration.current()} else {displayed.as_ref().map_or("",|(_,line)|line.as_str())};
                    let _=tx.try_send(ctx.panel_state(store,now,line).to_string());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    #[tokio::test]
    async fn tactical_request_uses_live_state_and_drops_stale_response() {
        for stale in [false, true] {
            let api = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", api.local_addr().unwrap());
            let llm = super::super::HttpLlm::new(
                super::super::HttpLlmConfig::from_env(base, "test-model", None).unwrap(),
            )
            .unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let store =
                MetaStore::load_from_str(r#"{"patch_version":"test","valid_items":[]}"#).unwrap();
            let mut ctx = GameContext::live(None, None, coach::CoachMode::Macro);
            let mut poll = time::interval(Duration::from_millis(10));
            let (_sender, mut commands) = mpsc::channel(2);
            let running = std::cell::Cell::new(true);
            let mut quality = diagnostics::Quality::default();
            let cfg = AppConfig::default();
            let server = session(
                &mut commands,
                listener,
                &mut ctx,
                &store,
                &mut poll,
                || Some(running.get()),
                &mut quality,
                &llm,
                &cfg,
            );
            let client = async {
                let send = |hp| async move {
                    let body = serde_json::json!({
                        "map":{"clock_time":0,"game_state":"DOTA_GAMERULES_STATE_GAME_IN_PROGRESS"},
                        "player":{"team_name":"radiant","gold":321,"last_hits":0},
                        "hero":{"name":"npc_dota_hero_earth_spirit","level":1,"alive":hp>0,
                            "health":hp,"max_health":100,"health_percent":hp}
                    })
                    .to_string();
                    let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
                    socket.write_all(format!("POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
                    let mut reply = String::new();
                    socket.read_to_string(&mut reply).await.unwrap();
                    assert!(reply.contains("200 OK"));
                };
                send(100).await;
                let (mut socket, _) = api.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let n = socket.read_buf(&mut request).await.unwrap();
                    assert!(n > 0);
                    let Some(i) = request.windows(4).position(|s| s == b"\r\n\r\n") else {
                        continue;
                    };
                    if serde_json::from_slice::<serde_json::Value>(&request[i + 4..]).is_ok() {
                        break;
                    }
                }
                let text = String::from_utf8(request).unwrap();
                assert!(text.contains("POST /chat/completions") && text.contains("test-model"));
                assert!(
                    text.contains("局势摘要") && text.contains("321") && text.contains("独立判断"),
                    "{text}"
                );
                if stale {
                    send(0).await;
                    time::sleep(Duration::from_millis(30)).await;
                }
                let body = r#"{"choices":[{"message":{"content":"测试战术"}}]}"#;
                let sent=socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await;
                if !stale {
                    sent.unwrap();
                }
                time::sleep(Duration::from_millis(80)).await;
                running.set(false);
            };
            time::timeout(Duration::from_secs(4), async {
                let (result, ()) = tokio::join!(server, client);
                result.unwrap();
            })
            .await
            .unwrap();
            assert_eq!(quality.alerts_completed, u64::from(!stale));
            assert_eq!(quality.alerts_cancelled, u64::from(stale));
        }
    }

    #[tokio::test]
    async fn serves_only_during_game_and_releases_port() {
        let store =
            MetaStore::load_from_str(r#"{"patch_version":"test","valid_items":[]}"#).unwrap();
        let mut ctx = GameContext::new(None);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut poll = time::interval(Duration::from_millis(15));
        let (tx, mut commands) = mpsc::channel(2);
        let running = std::cell::Cell::new(None);
        let mut quality = diagnostics::Quality::default();
        let cfg = AppConfig::default();
        let server = session(
            &mut commands,
            listener,
            &mut ctx,
            &store,
            &mut poll,
            || running.get(),
            &mut quality,
            &UnconfiguredLlm,
            &cfg,
        );
        let client = async {
            tx.send("2".into()).await.unwrap();
            let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
            let body = r#"{"player":{"team_name":"radiant"}}"#;
            socket.write_all(format!("POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            let mut reply = String::new();
            socket.read_to_string(&mut reply).await.unwrap();
            assert!(reply.contains("200 OK"));
            time::sleep(Duration::from_millis(40)).await;
            assert!(TcpListener::bind(addr).await.is_err());
            running.set(Some(false));
        };
        time::timeout(Duration::from_secs(3), async {
            let (result, ()) = tokio::join!(server, client);
            result.unwrap();
        })
        .await
        .unwrap();
        assert_eq!(ctx.player_team().as_deref(), Some("radiant"));
        assert!(TcpListener::bind(addr).await.is_ok());
    }
}

// 通过匿名管道单向传递摘要。窗口退出或卡顿不影响 GSI 主循环。
pub(super) fn overlay(cfg: &super::settings::Panel) -> Option<mpsc::Sender<String>> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let path = std::env::var_os("D2BUDDY_OVERLAY")?;
    let mut child = tokio::process::Command::new(path)
        .env("D2_PANEL_SIDE", cfg.panel_side.to_string())
        .env("D2_PANEL_ALPHA", cfg.panel_alpha.to_string())
        .env("D2_PANEL_FONT", cfg.panel_font.to_string())
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| eprintln!("[联动] 面板启动失败 {e}"))
        .ok()?;
    let mut pipe = child.stdin.take()?;
    let (tx, mut rx) = mpsc::channel::<String>(2);
    tokio::spawn(async move {
        while let Some(mut line) = rx.recv().await {
            line.push('\n');
            if !matches!(
                time::timeout(Duration::from_secs(2), pipe.write_all(line.as_bytes())).await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
        drop(pipe);
        let _ = time::timeout(Duration::from_secs(2), child.wait()).await;
    });
    Some(tx)
}
