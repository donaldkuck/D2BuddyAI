//! Local-only JSONL capture. Preserve unknown fields for schema inspection.
use super::{parse_payload, GsiPayload};
use anyhow::{ensure, Context, Result};
use axum::{body::Bytes, http::StatusCode, routing::post, Router};
use serde_json::{json, Value};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn redact(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.retain(|key, _| {
                !matches!(
                    key.to_ascii_lowercase().as_str(),
                    "auth" | "token" | "steamid" | "steam_id" | "accountid" | "account_id"
                )
            });
            map.values_mut().for_each(redact);
        }
        Value::Array(items) => items.iter_mut().for_each(redact),
        _ => {}
    }
}

pub async fn capture(addr: SocketAddr, dir: &Path) -> Result<()> {
    ensure!(addr.ip().is_loopback(), "仅支持本机录制");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!(
        "{}.gsi.jsonl",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = Arc::new(Mutex::new(options.open(&path)?));
    let start = Instant::now();
    let router = Router::new().route(
        "/",
        post(move |body: Bytes| {
            let file = file.clone();
            async move {
                let Ok(mut payload @ Value::Object(_)) = serde_json::from_slice(&body) else {
                    return StatusCode::BAD_REQUEST;
                };
                redact(&mut payload);
                let Ok(mut file) = file.lock() else {
                    return StatusCode::INTERNAL_SERVER_ERROR;
                };
                let record = json!({"ms":start.elapsed().as_millis() as u64,"payload":payload});
                if let Err(e) = file.write_all(format!("{record}\n").as_bytes()) {
                    eprintln!("GSI 录制失败 {e}");
                    return StatusCode::INTERNAL_SERVER_ERROR;
                }
                StatusCode::OK
            }
        }),
    );
    println!("[gsi] {addr} 仅录制到 {}，Ctrl+C 停止", path.display());
    axum::serve(listener, router).await?;
    Ok(())
}

pub fn replay(
    path: &Path,
    mut visit: impl FnMut(Duration, GsiPayload) -> Result<()>,
) -> Result<usize> {
    let mut count = 0;
    let mut last = 0;
    for (i, line) in BufReader::new(File::open(path)?).lines().enumerate() {
        let read = || -> Result<(u64, GsiPayload)> {
            let frame: Value = serde_json::from_str(&line?)?;
            let ms = frame["ms"].as_u64().context("缺少 ms")?;
            ensure!(ms >= last, "时间倒退");
            ensure!(frame["payload"].is_object(), "缺少 payload");
            Ok((ms, parse_payload(&serde_json::to_vec(&frame["payload"])?)?))
        };
        let (ms, payload) =
            read().with_context(|| format!("{} 第 {} 行", path.display(), i + 1))?;
        visit(Duration::from_millis(ms), payload)?;
        last = ms;
        count += 1;
    }
    ensure!(count > 0, "录制文件为空");
    Ok(count)
}

#[test]
fn retains_unknown_fields_without_auth() {
    let mut value = json!({"auth":{"token":"x"},"previously":{"player":{"steamid":"42"}},"buildings":[{"hp":345}]});
    redact(&mut value);
    assert_eq!(
        value,
        json!({"previously":{"player":{}},"buildings":[{"hp":345}]})
    );
}
