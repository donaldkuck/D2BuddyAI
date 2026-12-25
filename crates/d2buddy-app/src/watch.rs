//! Dota 生命周期内只接收本机 GSI。退出游戏时释放监听器并销毁对局上下文。
use super::{
    coach, diagnostics, gsi_check, mode_override, AppConfig, Args, GameContext, MetaStore,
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
    let desktop = std::env::var_os("D2BUDDY_DESKTOP").is_some();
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
) -> Result<()> {
    let (tx, mut rx) = mpsc::channel(256);
    let server = d2buddy_gsi::serve_bound(listener, tx);
    tokio::pin!(server);
    let mut last: Option<Instant> = None;
    let panel = overlay();
    let mut displayed: Option<(coach::Ticket, String)> = None;
    let mut alerts = coach::AlertQueue::default();
    let mut alert_started_at: Option<Instant> = None;
    let mut post_recorded = false;
    loop {
        tokio::select! {
            result=&mut server=>return result,
            _=poll.tick()=>if running()==Some(false){return Ok(())},
            Some(line)=commands.recv()=>{
                match line.trim(){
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
                    n=>{ctx.watch_role(n);displayed=None;},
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
                if displayed.is_some() && ctx.invalidates_alert(&frame){displayed=None;}
                let stopped = alerts.update(ctx,&frame,store,now);
                if stopped && alert_started_at.take().is_some() { quality.alert_cancelled(); }
                if displayed.as_ref().is_some_and(|(ticket,_)|!ticket.valid(ctx,now)){displayed=None;}
                if let Some(turn)=alerts.start(ctx,now){
                    quality.alert_started();
                    alert_started_at=Some(now);
                    // 仅本地回复。需要模型或视觉的回合不播放，也不登记为已送达。
                    let (out,_rx)=mpsc::channel(2);
                    match turn.stream(&UnconfiguredLlm,out).await {
                        Ok(line) if !line.is_empty()=>{println!("教练  {line}");
                        displayed=Some((coach::Ticket::new(ctx,&turn,now),line));
                        alerts.complete(ctx,now);
                        if let Some(at)=alert_started_at.take(){quality.alert_completed(at.elapsed());}}
                        Ok(_)=>{alerts.cancel();if alert_started_at.take().is_some(){quality.alert_cancelled();}}
                        Err(_)=>{quality.llm_error();alerts.cancel();if alert_started_at.take().is_some(){quality.alert_cancelled();}}
                    }
                }
                if let Some(tx)=&panel{
                    let line=displayed.as_ref().map_or("",|(_,line)|line.as_str());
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
        let server = session(&mut commands, listener, &mut ctx, &store, &mut poll, || {
            running.get()
        }, &mut quality);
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
fn overlay() -> Option<mpsc::Sender<String>> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let path = std::env::var_os("D2BUDDY_OVERLAY")?;
    let mut child = tokio::process::Command::new(path)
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
